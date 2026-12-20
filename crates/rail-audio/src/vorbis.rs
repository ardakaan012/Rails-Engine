//! Ogg Vorbis decoding (Vorbis I specification): headers, Huffman
//! codebooks with vector lookup, floor type 1, residue types 0/1/2,
//! channel coupling, inverse MDCT (via an FFT) and windowed overlap-add.
//! Floor type 0 (unused by encoders since 2002) is not supported.

use crate::ogg::PacketReader;
use crate::sound::{Sound, Stream};
use std::f32::consts::PI;
use std::sync::Arc;

type R<T> = Result<T, String>;

// ------------------------------------------------------------ bit reader

/// Reads bits least-significant first. Reading past the end gives zeros
/// and sets `eop` (end of packet).
struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
    eop: bool,
}

impl<'a> Bits<'a> {
    fn new(b: &'a [u8]) -> Self {
        Bits { b, pos: 0, eop: false }
    }

    #[inline]
    fn bit(&mut self) -> u32 {
        let byte = self.pos >> 3;
        if byte >= self.b.len() {
            self.eop = true;
            return 0;
        }
        let v = (self.b[byte] >> (self.pos & 7)) & 1;
        self.pos += 1;
        v as u32
    }

    fn read(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        let mut i = 0;
        // Whole bytes when aligned would be faster; headers are small and
        // audio data goes through `peek`/`skip` for the Huffman codes.
        while i < n {
            let byte = self.pos >> 3;
            if byte >= self.b.len() {
                self.eop = true;
                return v;
            }
            let off = (self.pos & 7) as u32;
            let take = (8 - off).min(n - i);
            let bits = (self.b[byte] as u32 >> off) & ((1u32 << take) - 1);
            v |= bits << i;
            i += take;
            self.pos += take as usize;
        }
        v
    }

    fn flag(&mut self) -> bool {
        self.bit() == 1
    }

    /// The next `n` (≤ 24) bits without moving (zeros past the end).
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        let byte = self.pos >> 3;
        let mut w = 0u32;
        for k in 0..4 {
            if let Some(v) = self.b.get(byte + k) {
                w |= (*v as u32) << (8 * k);
            }
        }
        (w >> (self.pos & 7)) & ((1u32 << n) - 1)
    }

    /// Bits left in the packet.
    fn left(&self) -> usize {
        (self.b.len() * 8).saturating_sub(self.pos)
    }

    fn skip(&mut self, n: u32) {
        self.pos += n as usize;
        if self.pos > self.b.len() * 8 {
            self.eop = true;
        }
    }
}

fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}

fn float32_unpack(x: u32) -> f32 {
    let mantissa = (x & 0x1f_ffff) as f32;
    let exponent = ((x & 0x7fe0_0000) >> 21) as i32;
    let v = mantissa * 2f32.powi(exponent - 788);
    if x & 0x8000_0000 != 0 {
        -v
    } else {
        v
    }
}

/// Largest r with r^dims ≤ entries.
fn lookup1_values(entries: u32, dims: u32) -> u32 {
    let mut r = (entries as f64).powf(1.0 / dims as f64).floor() as u32;
    while (r as u64 + 1).checked_pow(dims).is_some_and(|p| p <= entries as u64) {
        r += 1;
    }
    while r > 0 && (r as u64).checked_pow(dims).is_none_or(|p| p > entries as u64) {
        r -= 1;
    }
    r
}

// ------------------------------------------------------------- codebooks

const FAST: u32 = 10;

struct Codebook {
    dims: usize,
    /// Huffman tree: node = [child for bit 0, child for bit 1]; a child
    /// ≥ 0 is a node, < 0 is entry -(e + 1). i32::MIN: no code.
    tree: Vec<[i32; 2]>,
    /// First FAST bits → (entry or -(node + 1), bits used).
    fast: Vec<(i32, u8)>,
    /// Entry vectors (entries × dims), when the book has a lookup.
    vq: Vec<f32>,
}

const NONE: i32 = i32::MIN;

impl Codebook {
    fn read(r: &mut Bits) -> R<Codebook> {
        if r.read(24) != 0x564342 {
            return Err("bad codebook sync".into());
        }
        let dims = r.read(16) as usize;
        let entries = r.read(24) as usize;
        if entries > 1 << 20 {
            return Err("codebook too big".into());
        }
        let mut lens = vec![0u8; entries]; // 0: unused
        if !r.flag() {
            let sparse = r.flag();
            for l in lens.iter_mut() {
                if !sparse || r.flag() {
                    *l = r.read(5) as u8 + 1;
                }
            }
        } else {
            let mut cur = 0usize;
            let mut len = r.read(5) as u8 + 1;
            while cur < entries {
                let n = r.read(ilog((entries - cur) as u32)) as usize;
                if cur + n > entries || len > 32 {
                    return Err("bad ordered codebook".into());
                }
                lens[cur..cur + n].iter_mut().for_each(|l| *l = len);
                cur += n;
                len += 1;
            }
        }
        let lookup = r.read(4);
        let mut vq = Vec::new();
        if lookup == 1 || lookup == 2 {
            if dims == 0 || entries * dims > 1 << 22 {
                return Err("bad codebook size".into());
            }
            let min = float32_unpack(r.read(32));
            let delta = float32_unpack(r.read(32));
            let value_bits = r.read(4) + 1;
            let seq = r.flag();
            let nvals = if lookup == 1 { lookup1_values(entries as u32, dims as u32) as usize } else { entries * dims };
            let mult: Vec<u32> = (0..nvals).map(|_| r.read(value_bits)).collect();
            if r.eop {
                return Err("codebook cut short".into());
            }
            vq = vec![0.0; entries * dims];
            for e in 0..entries {
                let mut last = 0.0;
                let mut div = 1usize;
                for d in 0..dims {
                    let off = if lookup == 1 { (e / div) % nvals.max(1) } else { e * dims + d };
                    let v = mult[off] as f32 * delta + min + last;
                    vq[e * dims + d] = v;
                    if seq {
                        last = v;
                    }
                    if lookup == 1 {
                        div *= nvals.max(1);
                    }
                }
            }
        } else if lookup != 0 {
            return Err(format!("bad codebook lookup type {lookup}"));
        }
        if r.eop {
            return Err("codebook cut short".into());
        }
        let (tree, fast) = build_tree(&lens)?;
        Ok(Codebook { dims, tree, fast, vq })
    }

    /// Decode one entry (None at the end of the packet or on a bad code).
    #[inline]
    fn decode(&self, r: &mut Bits) -> Option<usize> {
        if self.tree.is_empty() {
            return None;
        }
        let (mut v, used) = self.fast[r.peek(FAST) as usize];
        if r.left() < used as usize {
            // Near the end: walk bit by bit.
            let mut node = 0usize;
            loop {
                let c = self.tree[node][r.bit() as usize];
                if r.eop || c == NONE {
                    r.eop = true;
                    return None;
                }
                if c < 0 {
                    return Some((-(c + 1)) as usize);
                }
                node = c as usize;
            }
        }
        r.skip(used as u32);
        if v == NONE {
            r.eop = true;
            return None;
        }
        while v < 0 {
            // Continue in the tree from node -(v + 1).
            let node = (-(v + 1)) as usize;
            let c = self.tree[node][r.bit() as usize];
            if r.eop || c == NONE {
                r.eop = true;
                return None;
            }
            if c < 0 {
                return Some((-(c + 1)) as usize);
            }
            v = -(c + 1);
        }
        Some(v as usize)
    }

    #[inline]
    fn vector(&self, e: usize) -> &[f32] {
        &self.vq[e * self.dims..(e + 1) * self.dims]
    }
}

/// A Huffman tree and its fast lookup table.
type TreeAndTable = (Vec<[i32; 2]>, Vec<(i32, u8)>);

/// Assign codewords as the spec does (each entry takes the lowest free
/// codeword of its length, in order) and build a tree and a fast table.
fn build_tree(lens: &[u8]) -> R<TreeAndTable> {
    let used: Vec<usize> = (0..lens.len()).filter(|i| lens[*i] > 0).collect();
    let mut tree: Vec<[i32; 2]> = vec![[NONE, NONE]];
    if used.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if used.len() == 1 {
        // One entry: any one bit decodes it.
        let e = -(used[0] as i32 + 1);
        tree[0] = [e, e];
    } else {
        // Insert each code at the leftmost free spot of its depth.
        for &e in &used {
            let len = lens[e] as usize;
            if !insert(&mut tree, 0, len, -(e as i32 + 1)) {
                return Err("bad codebook (overfull)".into());
            }
        }
    }
    // Fast table: walk FAST bits (first bit = bit 0 of the index).
    let mut fast = vec![(NONE, 0u8); 1 << FAST];
    for (p, slot) in fast.iter_mut().enumerate() {
        let mut node = 0usize;
        for b in 0..FAST {
            let c = tree[node][(p >> b) & 1];
            if c == NONE {
                *slot = (NONE, b as u8 + 1);
                break;
            }
            if c < 0 {
                *slot = (-(c + 1), b as u8 + 1);
                break;
            }
            node = c as usize;
            if b == FAST - 1 {
                *slot = (-(node as i32 + 1), FAST as u8);
            }
        }
    }
    Ok((tree, fast))
}

/// Put `leaf` at depth `len` below `node`, as far left as possible.
/// A full subtree is marked by a leaf or by both children being full.
fn insert(tree: &mut Vec<[i32; 2]>, node: usize, len: usize, leaf: i32) -> bool {
    for side in 0..2 {
        let c = tree[node][side];
        if len == 1 {
            if c == NONE {
                tree[node][side] = leaf;
                return true;
            }
            continue;
        }
        if c == NONE {
            tree.push([NONE, NONE]);
            let n = (tree.len() - 1) as i32;
            tree[node][side] = n;
            if insert(tree, n as usize, len - 1, leaf) {
                return true;
            }
        } else if c >= 0 && !full(tree, c as usize) && insert(tree, c as usize, len - 1, leaf) {
            return true;
        }
    }
    false
}

fn full(tree: &[[i32; 2]], node: usize) -> bool {
    tree[node].iter().all(|c| *c != NONE && (*c < 0 || full(tree, *c as usize)))
}

// --------------------------------------------------------------- setup

struct Floor1 {
    partition_class: Vec<u8>,
    class_dims: Vec<u8>,
    class_subclasses: Vec<u8>,
    class_master: Vec<u8>,
    subclass_books: Vec<[i16; 8]>,
    multiplier: u8,
    x: Vec<u32>,
    /// Per point (from 2): low and high neighbour indices.
    neighbours: Vec<(usize, usize)>,
    /// Point indices sorted by x.
    sorted: Vec<usize>,
}

struct Residue {
    kind: u16,
    begin: usize,
    end: usize,
    part_size: usize,
    classifications: usize,
    classbook: usize,
    books: Vec<[i16; 8]>,
}

struct Mapping {
    coupling: Vec<(usize, usize)>,
    mux: Vec<usize>,
    /// (floor, residue) per submap.
    submaps: Vec<(usize, usize)>,
}

struct Mode {
    long: bool,
    mapping: usize,
}

struct Setup {
    books: Vec<Codebook>,
    floors: Vec<Floor1>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    modes: Vec<Mode>,
}

fn read_setup(r: &mut Bits, channels: usize) -> R<Setup> {
    let n = r.read(8) as usize + 1;
    let books = (0..n).map(|_| Codebook::read(r)).collect::<R<Vec<_>>>()?;
    let book = |i: usize| if i < books.len() { Ok(i) } else { Err(format!("bad codebook number {i}")) };
    for _ in 0..r.read(6) + 1 {
        if r.read(16) != 0 {
            return Err("bad time domain transform".into());
        }
    }
    let mut floors = Vec::new();
    for _ in 0..r.read(6) + 1 {
        let kind = r.read(16);
        if kind != 1 {
            return Err(format!("floor type {kind} is not supported"));
        }
        let parts = r.read(5) as usize;
        let partition_class: Vec<u8> = (0..parts).map(|_| r.read(4) as u8).collect();
        let classes = partition_class.iter().map(|c| *c as usize + 1).max().unwrap_or(0);
        let (mut class_dims, mut class_subclasses, mut class_master, mut subclass_books) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for _ in 0..classes {
            class_dims.push(r.read(3) as u8 + 1);
            let sub = r.read(2) as u8;
            class_subclasses.push(sub);
            class_master.push(if sub > 0 { book(r.read(8) as usize)? as u8 } else { 0 });
            let mut sb = [-1i16; 8];
            for s in sb.iter_mut().take(1 << sub) {
                *s = r.read(8) as i16 - 1;
                if *s >= 0 {
                    book(*s as usize)?;
                }
            }
            subclass_books.push(sb);
        }
        let multiplier = r.read(2) as u8 + 1;
        let range_bits = r.read(4);
        let mut x = vec![0u32, 1 << range_bits];
        for c in &partition_class {
            for _ in 0..class_dims[*c as usize] {
                x.push(r.read(range_bits));
            }
        }
        if x.len() > 65 {
            return Err("too many floor points".into());
        }
        let neighbours = (0..x.len())
            .map(|i| {
                let (mut lo, mut hi) = (0usize, 1usize);
                for j in 0..i.max(2) {
                    if j >= i {
                        break;
                    }
                    if x[j] < x[i] && x[j] >= x[lo] {
                        lo = j;
                    }
                    if x[j] > x[i] && x[j] <= x[hi] {
                        hi = j;
                    }
                }
                (lo, hi)
            })
            .collect();
        let mut sorted: Vec<usize> = (0..x.len()).collect();
        sorted.sort_by_key(|i| x[*i]);
        floors.push(Floor1 { partition_class, class_dims, class_subclasses, class_master, subclass_books, multiplier, x, neighbours, sorted });
    }
    let mut residues = Vec::new();
    for _ in 0..r.read(6) + 1 {
        let kind = r.read(16) as u16;
        if kind > 2 {
            return Err(format!("bad residue type {kind}"));
        }
        let begin = r.read(24) as usize;
        let end = r.read(24) as usize;
        let part_size = r.read(24) as usize + 1;
        let classifications = r.read(6) as usize + 1;
        let classbook = book(r.read(8) as usize)?;
        let cascade: Vec<u32> = (0..classifications)
            .map(|_| {
                let low = r.read(3);
                let high = if r.flag() { r.read(5) } else { 0 };
                high * 8 + low
            })
            .collect();
        let mut rbooks = Vec::new();
        for c in cascade {
            let mut b = [-1i16; 8];
            for (j, slot) in b.iter_mut().enumerate() {
                if c & (1 << j) != 0 {
                    *slot = book(r.read(8) as usize)? as i16;
                }
            }
            rbooks.push(b);
        }
        residues.push(Residue { kind, begin, end, part_size, classifications, classbook, books: rbooks });
    }
    let mut mappings = Vec::new();
    for _ in 0..r.read(6) + 1 {
        if r.read(16) != 0 {
            return Err("bad mapping type".into());
        }
        let submaps = if r.flag() { r.read(4) as usize + 1 } else { 1 };
        let mut coupling = Vec::new();
        if r.flag() {
            let bits = ilog(channels as u32 - 1);
            for _ in 0..r.read(8) + 1 {
                let m = r.read(bits) as usize;
                let a = r.read(bits) as usize;
                if m == a || m >= channels || a >= channels {
                    return Err("bad channel coupling".into());
                }
                coupling.push((m, a));
            }
        }
        if r.read(2) != 0 {
            return Err("bad mapping".into());
        }
        let mux: Vec<usize> = if submaps > 1 { (0..channels).map(|_| r.read(4) as usize).collect() } else { vec![0; channels] };
        let mut sm = Vec::new();
        for _ in 0..submaps {
            r.read(8);
            let f = r.read(8) as usize;
            let res = r.read(8) as usize;
            if f >= floors.len() || res >= residues.len() {
                return Err("bad submap".into());
            }
            sm.push((f, res));
        }
        if mux.iter().any(|m| *m >= submaps) {
            return Err("bad channel mux".into());
        }
        mappings.push(Mapping { coupling, mux, submaps: sm });
    }
    let mut modes = Vec::new();
    for _ in 0..r.read(6) + 1 {
        let long = r.flag();
        r.read(16);
        r.read(16);
        let mapping = r.read(8) as usize;
        if mapping >= mappings.len() {
            return Err("bad mode".into());
        }
        modes.push(Mode { long, mapping });
    }
    if !r.flag() || r.eop {
        return Err("bad setup header".into());
    }
    Ok(Setup { books, floors, residues, mappings, modes })
}

// ---------------------------------------------------------------- IMDCT

/// Inverse MDCT of size n (n/2 coefficients → n samples), using a DCT-IV
/// computed with an n/8-point complex FFT.
struct Imdct {
    n: usize,
    /// DCT-IV pre/post twiddles and FFT twiddles.
    pre: Vec<(f32, f32)>,
    post: Vec<(f32, f32)>,
    fft_w: Vec<(f32, f32)>,
    rev: Vec<usize>,
    buf: Vec<(f32, f32)>,
    u: Vec<f32>,
}

impl Imdct {
    fn new(n: usize) -> Imdct {
        let m = n / 2; // DCT-IV size
        let l = m / 2; // FFT size
        let pre = (0..l).map(|k| {
            let a = -PI * (k as f32 + 0.25) / m as f32;
            (a.cos(), a.sin())
        });
        let post = (0..l).map(|k| {
            let a = -PI * k as f32 / m as f32;
            (a.cos(), a.sin())
        });
        let fft_w = (0..l / 2).map(|k| {
            let a = -2.0 * PI * k as f32 / l as f32;
            (a.cos(), a.sin())
        });
        let bits = l.trailing_zeros();
        let rev = (0..l).map(|i| if bits == 0 { 0 } else { i.reverse_bits() >> (usize::BITS - bits) }).collect();
        Imdct { n, pre: pre.collect(), post: post.collect(), fft_w: fft_w.collect(), rev, buf: vec![(0.0, 0.0); l], u: vec![0.0; m] }
    }

    fn fft(&mut self) {
        let l = self.buf.len();
        for i in 0..l {
            let j = self.rev[i];
            if i < j {
                self.buf.swap(i, j);
            }
        }
        let mut size = 2;
        while size <= l {
            let half = size / 2;
            let step = l / size;
            for start in (0..l).step_by(size) {
                for k in 0..half {
                    let w = self.fft_w[k * step];
                    let a = self.buf[start + k];
                    let b = self.buf[start + k + half];
                    let t = (b.0 * w.0 - b.1 * w.1, b.0 * w.1 + b.1 * w.0);
                    self.buf[start + k] = (a.0 + t.0, a.1 + t.1);
                    self.buf[start + k + half] = (a.0 - t.0, a.1 - t.1);
                }
            }
            size *= 2;
        }
    }

    /// `x`: n/2 coefficients; `out`: n samples.
    fn run(&mut self, x: &[f32], out: &mut [f32]) {
        let m = self.n / 2;
        let l = m / 2;
        for k in 0..l {
            let (re, im) = (x[2 * k], x[m - 1 - 2 * k]);
            let w = self.pre[k];
            self.buf[k] = (re * w.0 - im * w.1, re * w.1 + im * w.0);
        }
        self.fft();
        for k in 0..l {
            let (a, b) = self.buf[k];
            let w = self.post[k];
            let (re, im) = (a * w.0 - b * w.1, a * w.1 + b * w.0);
            self.u[2 * k] = re;
            self.u[m - 1 - 2 * k] = -im;
        }
        // y[i] = U(i + n/4), U extended with DCT-IV symmetries.
        let q = self.n / 4;
        for (i, o) in out.iter_mut().enumerate().take(self.n) {
            let k = i + q;
            *o = if k < m {
                self.u[k]
            } else if k < 2 * m {
                -self.u[2 * m - 1 - k]
            } else {
                -self.u[k - 2 * m]
            };
        }
    }
}

// --------------------------------------------------------------- decoder

/// floor1_inverse_dB_table: 1.0649863e-07 · e^(i·c), ending at 1.0.
fn inverse_db_table() -> [f32; 256] {
    let first = 1.064_986_3e-7f64;
    let c = -first.ln() / 255.0;
    std::array::from_fn(|i| (first * (c * i as f64).exp()) as f32)
}

fn render_point(x0: i32, y0: i32, x1: i32, y1: i32, x: i32) -> i32 {
    let dy = y1 - y0;
    let adx = x1 - x0;
    if adx <= 0 {
        return y0;
    }
    let err = dy.abs() * (x - x0);
    let off = err / adx;
    if dy < 0 {
        y0 - off
    } else {
        y0 + off
    }
}

fn render_line(x0: i32, y0: i32, x1: i32, y1: i32, v: &mut [f32], table: &[f32; 256]) {
    let dy = y1 - y0;
    let adx = x1 - x0;
    let base = dy / adx;
    let sy = if dy < 0 { base - 1 } else { base + 1 };
    let ady = dy.abs() - base.abs() * adx;
    let (mut y, mut err) = (y0, 0);
    let n = v.len() as i32;
    if x0 < n {
        v[x0 as usize] *= table[y.clamp(0, 255) as usize];
    }
    for x in x0 + 1..x1.min(n) {
        err += ady;
        if err >= adx {
            err -= adx;
            y += sy;
        } else {
            y += base;
        }
        v[x as usize] *= table[y.clamp(0, 255) as usize];
    }
}

/// Decodes a Vorbis stream packet by packet.
pub struct Decoder {
    pub channels: usize,
    pub rate: u32,
    bs: [usize; 2],
    setup: Setup,
    imdct: [Imdct; 2],
    /// Windows' rising halves for short and long slopes (length bs/2).
    slopes: [Vec<f32>; 2],
    db: [f32; 256],
    /// Previous block (windowed), per channel, and its size.
    prev: Vec<Vec<f32>>,
    prev_n: usize,
    // Scratch.
    spectra: Vec<Vec<f32>>,
    block: Vec<f32>,
    floor_y: Vec<Vec<i32>>,
}

fn slope(n: usize) -> Vec<f32> {
    // Rising half of a window of n: sin(π/2 · sin²((x + ½)/n · π/2·2/2)).
    (0..n / 2)
        .map(|x| {
            let s = ((x as f32 + 0.5) / (n / 2) as f32 * PI / 2.0).sin();
            (PI / 2.0 * s * s).sin()
        })
        .collect()
}

impl Decoder {
    /// Read the three header packets.
    pub fn new(packets: &mut PacketReader) -> R<Decoder> {
        let id = packets.next_packet().ok_or("not an Ogg file")?;
        if id.len() < 30 || id[0] != 1 || &id[1..7] != b"vorbis" {
            return Err("not an Ogg Vorbis file".into());
        }
        let mut r = Bits::new(&id[7..]);
        if r.read(32) != 0 {
            return Err("unknown Vorbis version".into());
        }
        let channels = r.read(8) as usize;
        let rate = r.read(32);
        r.read(32);
        r.read(32);
        r.read(32);
        let b0 = r.read(4);
        let b1 = r.read(4);
        if channels == 0 || rate == 0 || !(6..=13).contains(&b0) || !(6..=13).contains(&b1) || b0 > b1 {
            return Err("bad Vorbis header".into());
        }
        let comment = packets.next_packet().ok_or("the Vorbis file has no comment header")?;
        if comment.first() != Some(&3) {
            return Err("bad Vorbis comment header".into());
        }
        let setup = packets.next_packet().ok_or("the Vorbis file has no setup header")?;
        if setup.len() < 7 || setup[0] != 5 || &setup[1..7] != b"vorbis" {
            return Err("bad Vorbis setup header".into());
        }
        let setup = read_setup(&mut Bits::new(&setup[7..]), channels)?;
        let bs = [1usize << b0, 1usize << b1];
        Ok(Decoder {
            channels,
            rate,
            bs,
            setup,
            imdct: [Imdct::new(bs[0]), Imdct::new(bs[1])],
            slopes: [slope(bs[0]), slope(bs[1])],
            db: inverse_db_table(),
            prev: vec![Vec::new(); channels],
            prev_n: 0,
            spectra: vec![vec![0.0; bs[1] / 2]; channels],
            block: vec![0.0; bs[1]],
            floor_y: vec![Vec::new(); channels],
        })
    }

    /// Forget the previous block (after seeking).
    pub fn reset(&mut self) {
        self.prev_n = 0;
    }

    /// Decode one audio packet, appending interleaved samples to `out`.
    /// Returns the number of frames added (0 for the first packet).
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> usize {
        let mut r = Bits::new(packet);
        if r.bit() != 0 || r.eop {
            return 0;
        }
        let nmodes = self.setup.modes.len() as u32;
        let mode_i = r.read(ilog(nmodes - 1)) as usize;
        let Some(mode) = self.setup.modes.get(mode_i) else { return 0 };
        let long = mode.long;
        let n = self.bs[long as usize];
        let (prev_long, next_long) = if long { (r.flag(), r.flag()) } else { (false, false) };
        if r.eop {
            return 0;
        }
        let mapping = &self.setup.mappings[mode.mapping];
        let half = n / 2;
        let ch = self.channels;
        // Floors.
        let mut used = vec![false; ch];
        for c in 0..ch {
            let floor = &self.setup.floors[mapping.submaps[mapping.mux[c]].0];
            used[c] = Self::decode_floor(floor, &self.setup.books, &mut r, &mut self.floor_y[c]);
        }
        // Coupled channels decode together.
        let mut nonzero = used.clone();
        for &(m, a) in &mapping.coupling {
            if nonzero[m] || nonzero[a] {
                nonzero[m] = true;
                nonzero[a] = true;
            }
        }
        // Residues.
        for s in self.spectra.iter_mut() {
            s[..half].iter_mut().for_each(|v| *v = 0.0);
        }
        for (si, &(_, res_i)) in mapping.submaps.iter().enumerate() {
            let chans: Vec<usize> = (0..ch).filter(|c| mapping.mux[*c] == si).collect();
            let res = &self.setup.residues[res_i];
            Self::decode_residue(res, &self.setup.books, &mut r, &chans, &nonzero, &mut self.spectra, half);
        }
        // Inverse coupling.
        for &(m, a) in mapping.coupling.iter().rev() {
            let (mv, av) = if m < a {
                let (lo, hi) = self.spectra.split_at_mut(a);
                (&mut lo[m], &mut hi[0])
            } else {
                let (lo, hi) = self.spectra.split_at_mut(m);
                (&mut hi[0], &mut lo[a])
            };
            for i in 0..half {
                let (mm, aa) = (mv[i], av[i]);
                let (nm, na) = if mm > 0.0 {
                    if aa > 0.0 {
                        (mm, mm - aa)
                    } else {
                        (mm + aa, mm)
                    }
                } else if aa > 0.0 {
                    (mm, mm + aa)
                } else {
                    (mm - aa, mm)
                };
                mv[i] = nm;
                av[i] = na;
            }
        }
        // Floor curves × residue, inverse MDCT, window.
        let (ls, le, lslope) = if long && !prev_long { (n / 4 - self.bs[0] / 4, n / 4 + self.bs[0] / 4, 0) } else { (0, n / 2, long as usize) };
        let (rs, re, rslope) = if long && !next_long { (3 * n / 4 - self.bs[0] / 4, 3 * n / 4 + self.bs[0] / 4, 0) } else { (n / 2, n, long as usize) };
        let mut cur: Vec<Vec<f32>> = Vec::with_capacity(ch);
        for c in 0..ch {
            let spec = &mut self.spectra[c][..half];
            if used[c] {
                let floor = &self.setup.floors[mapping.submaps[mapping.mux[c]].0];
                Self::apply_floor(floor, &self.floor_y[c], spec, &self.db);
            } else {
                spec.iter_mut().for_each(|v| *v = 0.0);
            }
            let block = &mut self.block[..n];
            self.imdct[long as usize].run(spec, block);
            let mut w = vec![0.0f32; n];
            let (sl, sr) = (&self.slopes[lslope], &self.slopes[rslope]);
            for i in ls..le {
                w[i] = block[i] * sl[i - ls];
            }
            w[le..rs].copy_from_slice(&block[le..rs]);
            for i in rs..re {
                w[i] = block[i] * sr[re - 1 - i];
            }
            cur.push(w);
        }
        // Overlap-add with the previous block: from its centre to ours.
        let mut frames = 0;
        if self.prev_n > 0 {
            let pn = self.prev_n;
            let start = n as isize / 4 - pn as isize / 4;
            let shift = 3 * pn as isize / 4 - n as isize / 4;
            frames = n / 4 + pn / 4;
            out.reserve(frames * ch);
            for k in 0..frames as isize {
                let c_i = start + k;
                for c in 0..ch {
                    let mut v = 0.0;
                    if c_i >= 0 {
                        v += cur[c][c_i as usize];
                    }
                    let p = c_i + shift;
                    if p >= 0 && (p as usize) < pn {
                        v += self.prev[c][p as usize];
                    }
                    out.push(v);
                }
            }
        }
        self.prev = cur;
        self.prev_n = n;
        frames
    }

    /// Read a channel's floor points; false if the channel is silent.
    fn decode_floor(f: &Floor1, books: &[Codebook], r: &mut Bits, y: &mut Vec<i32>) -> bool {
        if !r.flag() {
            return false;
        }
        let range = [256, 128, 86, 64][f.multiplier as usize - 1];
        let bits = ilog(range - 1);
        y.clear();
        y.push(r.read(bits) as i32);
        y.push(r.read(bits) as i32);
        for &class in &f.partition_class {
            let c = class as usize;
            let cdim = f.class_dims[c] as usize;
            let cbits = f.class_subclasses[c] as u32;
            let csub = (1u32 << cbits) - 1;
            let mut cval = 0u32;
            if cbits > 0 {
                match books[f.class_master[c] as usize].decode(r) {
                    Some(v) => cval = v as u32,
                    None => return false,
                }
            }
            for _ in 0..cdim {
                let b = f.subclass_books[c][(cval & csub) as usize];
                cval >>= cbits;
                if b >= 0 {
                    match books[b as usize].decode(r) {
                        Some(v) => y.push(v as i32),
                        None => return false,
                    }
                } else {
                    y.push(0);
                }
            }
        }
        !r.eop
    }

    /// Floor curve from the points (amplitude synthesis), multiplied into `spec`.
    fn apply_floor(f: &Floor1, y: &[i32], spec: &mut [f32], db: &[f32; 256]) {
        let range = [256, 128, 86, 64][f.multiplier as usize - 1];
        let n = y.len().min(f.x.len());
        let mut fy = vec![0i32; n];
        let mut step2 = vec![false; n];
        fy[0] = y[0];
        fy[1] = y[1];
        step2[0] = true;
        step2[1] = true;
        for i in 2..n {
            let (lo, hi) = f.neighbours[i];
            let pred = render_point(f.x[lo] as i32, fy[lo], f.x[hi] as i32, fy[hi], f.x[i] as i32);
            let val = y[i];
            let highroom = range - pred;
            let lowroom = pred;
            let room = if highroom < lowroom { highroom * 2 } else { lowroom * 2 };
            if val != 0 {
                step2[lo] = true;
                step2[hi] = true;
                step2[i] = true;
                fy[i] = if val >= room {
                    if highroom > lowroom {
                        val - lowroom + pred
                    } else {
                        pred - val + highroom - 1
                    }
                } else if val % 2 == 1 {
                    pred - (val + 1) / 2
                } else {
                    pred + val / 2
                };
            } else {
                fy[i] = pred;
            }
        }
        let mult = f.multiplier as i32;
        let (mut lx, mut ly) = (0i32, fy[f.sorted[0]] * mult);
        let mut hy = ly;
        for &i in f.sorted.iter().skip(1) {
            if i >= n || !step2[i] {
                continue;
            }
            hy = fy[i] * mult;
            let hx = f.x[i] as i32;
            if hx > lx {
                render_line(lx, ly, hx, hy, spec, db);
            }
            lx = hx;
            ly = hy;
        }
        let len = spec.len() as i32;
        if lx < len {
            let v = db[hy.clamp(0, 255) as usize];
            for s in spec[lx as usize..].iter_mut() {
                *s *= v;
            }
        }
    }

    fn decode_residue(res: &Residue, books: &[Codebook], r: &mut Bits, chans: &[usize], nonzero: &[bool], spectra: &mut [Vec<f32>], half: usize) {
        let decode: Vec<bool> = chans.iter().map(|c| nonzero[*c]).collect();
        if res.kind == 2 {
            if !decode.iter().any(|d| *d) {
                return;
            }
            // One interleaved vector, decoded as type 1.
            let nch = chans.len();
            let mut v = vec![0.0f32; half * nch];
            Self::residue_core(res, books, r, &mut [&mut v[..]], &[true], half * nch, 1);
            for (k, x) in v.iter().enumerate() {
                spectra[chans[k % nch]][k / nch] = *x;
            }
            return;
        }
        let mut vecs: Vec<&mut [f32]> = Vec::new();
        let mut flags = Vec::new();
        // Collect &mut to each channel's spectrum (distinct channels).
        let mut rest: &mut [Vec<f32>] = spectra;
        let mut base = 0;
        for (k, &c) in chans.iter().enumerate() {
            let (_, tail) = rest.split_at_mut(c - base);
            let (one, tail2) = tail.split_at_mut(1);
            vecs.push(&mut one[0][..half]);
            flags.push(decode[k]);
            rest = tail2;
            base = c + 1;
        }
        Self::residue_core(res, books, r, &mut vecs, &flags, half, res.kind);
    }

    fn residue_core(res: &Residue, books: &[Codebook], r: &mut Bits, vecs: &mut [&mut [f32]], decode: &[bool], size: usize, kind: u16) {
        let begin = res.begin.min(size);
        let end = res.end.min(size);
        if end <= begin {
            return;
        }
        let ps = res.part_size;
        let parts = (end - begin) / ps;
        let classbook = &books[res.classbook];
        let cpc = classbook.dims.max(1);
        let mut classes = vec![vec![0usize; parts + cpc]; vecs.len()];
        for pass in 0..8 {
            let mut p = 0;
            while p < parts {
                if pass == 0 {
                    for (j, cl) in classes.iter_mut().enumerate() {
                        if !decode[j] {
                            continue;
                        }
                        let Some(mut t) = classbook.decode(r) else { return };
                        for i in (0..cpc).rev() {
                            cl[p + i] = t % res.classifications;
                            t /= res.classifications;
                        }
                    }
                }
                let mut i = 0;
                while i < cpc && p < parts {
                    for (j, v) in vecs.iter_mut().enumerate() {
                        if !decode[j] {
                            continue;
                        }
                        let b = res.books[classes[j][p]][pass];
                        if b < 0 {
                            continue;
                        }
                        let book = &books[b as usize];
                        if book.vq.is_empty() || book.dims == 0 {
                            return;
                        }
                        let off = begin + p * ps;
                        let dims = book.dims;
                        if kind == 0 {
                            let step = ps / dims;
                            for k in 0..step {
                                let Some(e) = book.decode(r) else { return };
                                for (d, x) in book.vector(e).iter().enumerate() {
                                    v[off + k + d * step] += x;
                                }
                            }
                        } else {
                            let mut k = 0;
                            while k < ps {
                                let Some(e) = book.decode(r) else { return };
                                for x in book.vector(e) {
                                    if k < ps {
                                        v[off + k] += x;
                                    }
                                    k += 1;
                                }
                            }
                        }
                    }
                    i += 1;
                    p += 1;
                }
            }
        }
    }
}

/// Decode a whole Ogg Vorbis file.
pub fn decode(data: &[u8]) -> R<Sound> {
    let mut s = OggStream::new(Arc::from(data))?;
    let mut samples = Vec::new();
    while s.read(&mut samples, 1 << 16) > 0 {}
    Ok(Sound { rate: s.rate(), channels: s.channels(), samples })
}

/// An Ogg Vorbis file decoded while it plays.
pub struct OggStream {
    packets: PacketReader,
    dec: Decoder,
    /// Total frames (from the last page), when known.
    total: Option<u64>,
    done: u64,
    pending: Vec<f32>,
}

impl OggStream {
    pub fn new(data: Arc<[u8]>) -> R<OggStream> {
        let total = PacketReader::last_granule(&data);
        let mut packets = PacketReader::new(data);
        let dec = Decoder::new(&mut packets)?;
        Ok(OggStream { packets, dec, total, done: 0, pending: Vec::new() })
    }

    /// Frames in the file (if the last page says).
    pub fn frames(&self) -> Option<u64> {
        self.total
    }
}

impl Stream for OggStream {
    fn rate(&self) -> u32 {
        self.dec.rate
    }
    fn channels(&self) -> u16 {
        self.dec.channels as u16
    }
    fn read(&mut self, out: &mut Vec<f32>, frames: usize) -> usize {
        let ch = self.dec.channels;
        while self.pending.len() < frames * ch {
            let Some(p) = self.packets.next_packet() else { break };
            self.dec.decode(&p, &mut self.pending);
        }
        let mut n = (self.pending.len() / ch).min(frames);
        if let Some(t) = self.total {
            n = n.min(t.saturating_sub(self.done) as usize);
        }
        out.extend_from_slice(&self.pending[..n * ch]);
        self.pending.drain(..n * ch);
        self.done += n as u64;
        n
    }
    fn rewind(&mut self) {
        self.packets.rewind();
        // Skip the three headers.
        for _ in 0..3 {
            self.packets.next_packet();
        }
        self.dec.reset();
        self.pending.clear();
        self.done = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: &[u8] = include_bytes!("../tests/data/short.ogg");

    #[test]
    fn decodes_like_libvorbis() {
        let s = decode(SHORT).unwrap();
        // 0.6 s: the last page's granule (ffmpeg's libvorbis path keeps 36
        // extra frames of the final block; the spec cuts them).
        assert_eq!((s.channels, s.rate, s.samples.len()), (2, 44100, 52920), "length from the last page");
        // Samples of libvorbis's own decode of the same file.
        for (i, want) in [(1000, -0.092_498_78), (7777, -0.206_848_15), (20001, 0.275_115_97), (40000, -0.023_651_12), (52000, -0.189_086_91)] {
            assert!((s.samples[i] - want).abs() < 2e-4, "sample {i}: {} vs {want}", s.samples[i]);
        }
        // As a stream, in small reads, looping.
        let mut st = OggStream::new(Arc::from(SHORT)).unwrap();
        let mut out = Vec::new();
        while st.read(&mut out, 1000) > 0 {}
        assert_eq!(out, s.samples);
        st.rewind();
        out.clear();
        st.read(&mut out, 600);
        assert_eq!(out[..], s.samples[..1200]);
    }

    #[test]
    fn streams_through_the_mixer() {
        use crate::{Mixer, PlayParams};
        let whole = crate::decode(SHORT).unwrap();
        let mut m = Mixer::new(44100);
        let id = m.play_stream(Box::new(OggStream::new(Arc::from(SHORT)).unwrap()), &PlayParams::default());
        let mut out = vec![0.0f32; 2 * 30000];
        m.render(&mut out);
        for i in [100usize, 9999, 20000, 26000] {
            assert!((out[2 * i] - whole.samples[2 * i].clamp(-1.0, 1.0)).abs() < 1e-5, "frame {i}");
        }
        assert!(!m.is_playing(id), "0.6 s ended");
        assert!(crate::decode(b"junk").is_err());
    }

    #[test]
    fn bad_files_give_errors_not_crashes() {
        assert!(decode(b"OggS").is_err());
        assert!(decode(&SHORT[..200]).is_err());
        // Cut anywhere, or with bytes changed: decode or fail, never panic.
        let mut seed = 12345u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for k in 0..150 {
            let mut d = SHORT.to_vec();
            if k % 3 == 0 {
                d.truncate(rnd() as usize % d.len());
            } else {
                for _ in 0..1 + k % 8 {
                    let i = rnd() as usize % d.len();
                    d[i] = rnd() as u8;
                }
            }
            let _ = decode(&d);
        }
    }

    #[test]
    fn imdct_matches_the_definition() {
        for n in [64usize, 256, 2048] {
            let x: Vec<f32> = (0..n / 2).map(|k| (k * 7919 % 101) as f32 / 50.0 - 1.0).collect();
            let mut out = vec![0.0; n];
            Imdct::new(n).run(&x, &mut out);
            for (i, o) in out.iter().enumerate().step_by(7) {
                let want: f64 = x.iter().enumerate().map(|(k, v)| *v as f64 * (2.0 * std::f64::consts::PI / n as f64 * (i as f64 + 0.5 + n as f64 / 4.0) * (k as f64 + 0.5)).cos()).sum();
                assert!((*o as f64 - want).abs() < 1e-3 * (n as f64).sqrt(), "n {n} i {i}: {o} vs {want}");
            }
        }
    }

    #[test]
    fn codewords_follow_the_spec() {
        // Spec example: lengths 2 4 4 4 4 2 3 3 → 00 0100 0101 0110 0111 10 110 111.
        let (tree, fast) = build_tree(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        let book = Codebook { dims: 1, tree, fast, vq: Vec::new() };
        let codes = ["00", "0100", "0101", "0110", "0111", "10", "110", "111"];
        for (e, c) in codes.iter().enumerate() {
            // Bits go in first-bit-first: pack them LSB first.
            let mut b = [0u8; 2];
            for (i, ch) in c.chars().enumerate() {
                if ch == '1' {
                    b[i / 8] |= 1 << (i % 8);
                }
            }
            let mut r = Bits::new(&b);
            assert_eq!(book.decode(&mut r), Some(e), "{c}");
            assert_eq!(r.pos, c.len());
        }
        assert_eq!(lookup1_values(256, 2), 16);
        assert_eq!(lookup1_values(255, 2), 15);
        // 1 · 2^(789 - 788) = 2, negative with the sign bit.
        assert_eq!(float32_unpack((789 << 21) | 1), 2.0);
        assert_eq!(float32_unpack(0x8000_0000 | (789 << 21) | 3), -6.0);
    }
}
