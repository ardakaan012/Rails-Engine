//! Put an icon into a Windows program (.exe): the picture File Explorer,
//! the taskbar and shortcuts show for the file itself.
//!
//! The program's resources (the `.rsrc` part of the PE file) are read,
//! any old icons are dropped, new ones are added in several sizes (16–256
//! px), and the resources are written back: in place when they are the
//! last part of the file, otherwise as a new part at its end. Other
//! resources (such as the manifest or version info) are kept. A signature
//! no longer matches after the change, so it is removed. Data appended
//! after the program (an exported game's pack) is kept.

use rail_render::Image;

/// Icon sizes written, small to large.
pub const ICON_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;

/// Resource name or id at one level of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Name(Vec<u16>),
    Id(u16),
}

impl Key {
    fn order(&self, other: &Key) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Key::Name(a), Key::Name(b)) => {
                let up = |s: &Vec<u16>| s.iter().map(|&c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect::<Vec<u16>>();
                up(a).cmp(&up(b))
            }
            (Key::Name(_), Key::Id(_)) => Ordering::Less,
            (Key::Id(_), Key::Name(_)) => Ordering::Greater,
            (Key::Id(a), Key::Id(b)) => a.cmp(b),
        }
    }
}

/// One resource: type / name / language and its bytes.
#[derive(Clone, Debug)]
struct Res {
    ty: Key,
    name: Key,
    lang: Key,
    codepage: u32,
    data: Vec<u8>,
}

fn rd16(b: &[u8], o: usize) -> Result<u16, String> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| "the program file is cut short".to_string())
}
fn rd32(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| "the program file is cut short".to_string())
}
fn wr16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn wr32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn align(v: usize, a: usize) -> usize {
    if a <= 1 {
        v
    } else {
        v.div_ceil(a) * a
    }
}

#[derive(Clone, Copy, Debug)]
struct Section {
    header: usize,
    vsize: u32,
    va: u32,
    raw_size: u32,
    raw_ptr: u32,
}

struct Pe {
    opt: usize,
    sect_align: usize,
    file_align: usize,
    dirs: usize,
    ndirs: usize,
    sections: Vec<Section>,
    table_end: usize,
}

fn parse(exe: &[u8]) -> Result<Pe, String> {
    if exe.len() < 64 || &exe[0..2] != b"MZ" {
        return Err("not a Windows program (no MZ header)".into());
    }
    let pe = rd32(exe, 0x3c)? as usize;
    if exe.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("not a Windows program (no PE header)".into());
    }
    let coff = pe + 4;
    let nsec = rd16(exe, coff + 2)? as usize;
    let opt_size = rd16(exe, coff + 16)? as usize;
    let opt = coff + 20;
    let (dirs, ndirs_at) = match rd16(exe, opt)? {
        0x10b => (opt + 96, opt + 92),
        0x20b => (opt + 112, opt + 108),
        m => return Err(format!("unknown PE optional header kind {m:#x}")),
    };
    let ndirs = rd32(exe, ndirs_at)? as usize;
    let table = opt + opt_size;
    let mut sections = Vec::with_capacity(nsec);
    for i in 0..nsec {
        let h = table + i * 40;
        sections.push(Section { header: h, vsize: rd32(exe, h + 8)?, va: rd32(exe, h + 12)?, raw_size: rd32(exe, h + 16)?, raw_ptr: rd32(exe, h + 20)? });
    }
    Ok(Pe { opt, sect_align: rd32(exe, opt + 32)? as usize, file_align: rd32(exe, opt + 36)? as usize, dirs, ndirs, sections, table_end: table + nsec * 40 })
}

impl Pe {
    fn dir(&self, exe: &[u8], i: usize) -> Result<(u32, u32), String> {
        if i >= self.ndirs {
            return Ok((0, 0));
        }
        Ok((rd32(exe, self.dirs + i * 8)?, rd32(exe, self.dirs + i * 8 + 4)?))
    }
    fn offset_of(&self, rva: u32) -> Option<usize> {
        self.sections.iter().find(|s| rva >= s.va && rva < s.va + s.vsize.max(s.raw_size)).map(|s| (rva - s.va + s.raw_ptr) as usize)
    }
}

/// Read the whole resource tree that starts at file offset `base`.
fn read_resources(exe: &[u8], pe: &Pe, base: usize) -> Result<Vec<Res>, String> {
    fn key(exe: &[u8], base: usize, raw: u32) -> Result<Key, String> {
        if raw & 0x8000_0000 != 0 {
            let o = base + (raw & 0x7fff_ffff) as usize;
            let n = rd16(exe, o)? as usize;
            let mut s = Vec::with_capacity(n);
            for i in 0..n {
                s.push(rd16(exe, o + 2 + i * 2)?);
            }
            Ok(Key::Name(s))
        } else {
            Ok(Key::Id(raw as u16))
        }
    }
    fn entries(exe: &[u8], dir: usize) -> Result<Vec<(u32, u32)>, String> {
        let n = rd16(exe, dir + 12)? as usize + rd16(exe, dir + 14)? as usize;
        (0..n).map(|i| Ok((rd32(exe, dir + 16 + i * 8)?, rd32(exe, dir + 16 + i * 8 + 4)?))).collect()
    }
    let mut out = Vec::new();
    for (tk, toff) in entries(exe, base)? {
        if toff & 0x8000_0000 == 0 {
            continue;
        }
        let ty = key(exe, base, tk)?;
        for (nk, noff) in entries(exe, base + (toff & 0x7fff_ffff) as usize)? {
            if noff & 0x8000_0000 == 0 {
                continue;
            }
            let name = key(exe, base, nk)?;
            for (lk, loff) in entries(exe, base + (noff & 0x7fff_ffff) as usize)? {
                if loff & 0x8000_0000 != 0 {
                    continue;
                }
                let e = base + loff as usize;
                let (rva, size, cp) = (rd32(exe, e)?, rd32(exe, e + 4)? as usize, rd32(exe, e + 8)?);
                let at = pe.offset_of(rva).ok_or("a resource points outside the program")?;
                let data = exe.get(at..at + size).ok_or("a resource points past the end of the program")?.to_vec();
                out.push(Res { ty: ty.clone(), name: name.clone(), lang: key(exe, base, lk)?, codepage: cp, data });
            }
        }
    }
    Ok(out)
}

/// A resource name and the list indices of its languages.
type NameGroup = (Key, Vec<usize>);

/// Lay out a resource tree as bytes for a section at virtual address `rva`.
fn write_resources(list: &[Res], rva: u32) -> Vec<u8> {
    // Group: type -> name -> [index into list].
    let mut types: Vec<(Key, Vec<NameGroup>)> = Vec::new();
    for (i, r) in list.iter().enumerate() {
        let t = match types.iter().position(|(k, _)| *k == r.ty) {
            Some(t) => t,
            None => {
                types.push((r.ty.clone(), Vec::new()));
                types.len() - 1
            }
        };
        let names = &mut types[t].1;
        match names.iter().position(|(k, _)| *k == r.name) {
            Some(n) => names[n].1.push(i),
            None => names.push((r.name.clone(), vec![i])),
        }
    }
    types.sort_by(|a, b| a.0.order(&b.0));
    for (_, names) in &mut types {
        names.sort_by(|a, b| a.0.order(&b.0));
        for (_, langs) in names.iter_mut() {
            langs.sort_by(|&a, &b| list[a].lang.order(&list[b].lang));
        }
    }
    let dir_size = |n: usize| 16 + 8 * n;
    // Directory offsets.
    let mut off = dir_size(types.len());
    let mut type_dirs = Vec::new();
    for (_, names) in &types {
        type_dirs.push(off);
        off += dir_size(names.len());
    }
    let mut name_dirs = Vec::new();
    for (_, names) in &types {
        let mut v = Vec::new();
        for (_, langs) in names {
            v.push(off);
            off += dir_size(langs.len());
        }
        name_dirs.push(v);
    }
    // Strings.
    let mut strings: Vec<(Vec<u16>, usize)> = Vec::new();
    let mut string_at = |s: &Vec<u16>, off: &mut usize| -> usize {
        if let Some((_, o)) = strings.iter().find(|(t, _)| t == s) {
            return *o;
        }
        let o = *off;
        strings.push((s.clone(), o));
        *off += 2 + 2 * s.len();
        o
    };
    let mut keys_for = |k: &Key, off: &mut usize| -> u32 {
        match k {
            Key::Id(id) => *id as u32,
            Key::Name(s) => 0x8000_0000 | string_at(s, off) as u32,
        }
    };
    let mut type_keys = Vec::new();
    let mut name_keys = Vec::new();
    let mut lang_keys = Vec::new();
    for (tk, names) in &types {
        type_keys.push(keys_for(tk, &mut off));
        let mut nk = Vec::new();
        let mut lk = Vec::new();
        for (n, langs) in names {
            nk.push(keys_for(n, &mut off));
            lk.push(langs.iter().map(|&i| keys_for(&list[i].lang, &mut off)).collect::<Vec<u32>>());
        }
        name_keys.push(nk);
        lang_keys.push(lk);
    }
    off = align(off, 4);
    let entries_at = off;
    off += 16 * list.len();
    let mut data_at = vec![0usize; list.len()];
    for (i, r) in list.iter().enumerate() {
        off = align(off, 8);
        data_at[i] = off;
        off += r.data.len();
    }
    let mut out = vec![0u8; align(off, 8)];
    let put_dir = |out: &mut Vec<u8>, at: usize, keys: &[(u32, u32, bool)]| {
        let named = keys.iter().filter(|k| k.2).count() as u16;
        wr16(out, at + 8, 4); // major version 4, like rc.exe
        wr16(out, at + 12, named);
        wr16(out, at + 14, keys.len() as u16 - named);
        for (i, (k, o, _)) in keys.iter().enumerate() {
            wr32(out, at + 16 + i * 8, *k);
            wr32(out, at + 16 + i * 8 + 4, *o);
        }
    };
    // Entry index of each resource (data entries in list order).
    let root: Vec<(u32, u32, bool)> = types.iter().enumerate().map(|(t, (k, _))| (type_keys[t], 0x8000_0000 | type_dirs[t] as u32, matches!(k, Key::Name(_)))).collect();
    put_dir(&mut out, 0, &root);
    for (t, (_, names)) in types.iter().enumerate() {
        let tl: Vec<(u32, u32, bool)> = names.iter().enumerate().map(|(n, (k, _))| (name_keys[t][n], 0x8000_0000 | name_dirs[t][n] as u32, matches!(k, Key::Name(_)))).collect();
        put_dir(&mut out, type_dirs[t], &tl);
        for (n, (_, langs)) in names.iter().enumerate() {
            let ll: Vec<(u32, u32, bool)> = langs.iter().enumerate().map(|(l, &i)| (lang_keys[t][n][l], (entries_at + 16 * i) as u32, matches!(list[i].lang, Key::Name(_)))).collect();
            put_dir(&mut out, name_dirs[t][n], &ll);
        }
    }
    for (s, o) in &strings {
        wr16(&mut out, *o, s.len() as u16);
        for (i, c) in s.iter().enumerate() {
            wr16(&mut out, o + 2 + i * 2, *c);
        }
    }
    for (i, r) in list.iter().enumerate() {
        let e = entries_at + 16 * i;
        wr32(&mut out, e, rva + data_at[i] as u32);
        wr32(&mut out, e + 4, r.data.len() as u32);
        wr32(&mut out, e + 8, r.codepage);
        out[data_at[i]..data_at[i] + r.data.len()].copy_from_slice(&r.data);
    }
    out
}

/// Shrink (or grow) an image to `size`×`size`, keeping its aspect ratio
/// (centred, transparent around it). Colors are averaged by alpha.
pub fn resize_square(img: &Image, size: u32) -> Vec<u32> {
    let (w, h) = (img.w.max(1) as f32, img.h.max(1) as f32);
    let scale = (size as f32 / w).min(size as f32 / h);
    let (dw, dh) = (w * scale, h * scale);
    let (ox, oy) = ((size as f32 - dw) * 0.5, (size as f32 - dh) * 0.5);
    let step = (1.0 / scale).max(1.0);
    let n = (step.ceil() as usize).clamp(1, 16);
    let mut out = vec![0u32; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let (mut a, mut r, mut g, mut b) = (0f32, 0f32, 0f32, 0f32);
            let mut count = 0f32;
            for sy in 0..n {
                for sx in 0..n {
                    let fx = (x as f32 + (sx as f32 + 0.5) / n as f32 - ox) / scale;
                    let fy = (y as f32 + (sy as f32 + 0.5) / n as f32 - oy) / scale;
                    count += 1.0;
                    if fx < 0.0 || fy < 0.0 || fx >= w || fy >= h {
                        continue;
                    }
                    let p = img.px[fy as usize * img.w as usize + fx as usize];
                    let pa = (p >> 24) as f32 / 255.0;
                    a += pa;
                    r += ((p >> 16) & 255) as f32 * pa;
                    g += ((p >> 8) & 255) as f32 * pa;
                    b += (p & 255) as f32 * pa;
                }
            }
            if a > 0.0 {
                let c = |v: f32| (v / a).round().clamp(0.0, 255.0) as u32;
                let alpha = (a / count * 255.0).round().clamp(0.0, 255.0) as u32;
                out[(y * size + x) as usize] = alpha << 24 | c(r) << 16 | c(g) << 8 | c(b);
            }
        }
    }
    out
}

/// One icon picture as stored in a program: PNG for 256 px, otherwise a
/// 32-bit bitmap (rows bottom-up, BGRA, followed by a 1-bit mask).
fn icon_image(px: &[u32], size: u32) -> Vec<u8> {
    if size >= 256 {
        return crate::png::encode_rgba(px, size as usize, size as usize);
    }
    let s = size as usize;
    let mask_row = align(s.div_ceil(8), 4);
    let mut out = Vec::with_capacity(40 + s * s * 4 + mask_row * s);
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((s * s * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for y in (0..s).rev() {
        for &p in &px[y * s..(y + 1) * s] {
            out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8, (p >> 24) as u8]);
        }
    }
    for y in (0..s).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..s {
            if px[y * s + x] >> 24 == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

/// The icon resources (pictures + the group that lists them) for `img`.
fn icon_resources(img: &Image, first_id: u16) -> Vec<Res> {
    let mut list = Vec::new();
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(ICON_SIZES.len() as u16).to_le_bytes());
    for (i, &size) in ICON_SIZES.iter().enumerate() {
        let id = first_id + i as u16;
        let data = icon_image(&resize_square(img, size), size);
        let b = if size >= 256 { 0 } else { size as u8 };
        group.extend_from_slice(&[b, b, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
        list.push(Res { ty: Key::Id(RT_ICON), name: Key::Id(id), lang: Key::Id(LANG_EN_US), codepage: 0, data });
    }
    list.push(Res { ty: Key::Id(RT_GROUP_ICON), name: Key::Id(1), lang: Key::Id(LANG_EN_US), codepage: 0, data: group });
    list
}

/// The standard PE file checksum (field at `at` counted as zero).
fn checksum(b: &[u8], at: usize) -> u32 {
    let mut sum: u64 = 0;
    let mut i = 0;
    while i < b.len() {
        if i == at {
            i += 4;
            continue;
        }
        let w = if i + 1 < b.len() { u16::from_le_bytes([b[i], b[i + 1]]) } else { b[i] as u16 };
        sum += w as u64;
        sum = (sum & 0xffff) + (sum >> 16);
        i += 2;
    }
    sum = (sum & 0xffff) + (sum >> 16);
    (sum as u32).wrapping_add(b.len() as u32)
}

/// `exe` with `img` as its icon (old icons replaced, other resources kept).
pub fn set_exe_icon(exe: &[u8], img: &Image) -> Result<Vec<u8>, String> {
    if img.w == 0 || img.h == 0 || img.px.len() < (img.w * img.h) as usize {
        return Err("the icon picture is empty".into());
    }
    let pe = parse(exe)?;
    if pe.ndirs < 3 {
        return Err("the program has no room for resources".into());
    }
    let sections_end = pe.sections.iter().map(|s| (s.raw_ptr + s.raw_size) as usize).max().unwrap_or(0);
    let mut overlay = exe.get(sections_end..).unwrap_or(&[]).to_vec();
    // A signature sits in the overlay; it would no longer match.
    let (sig_off, sig_len) = pe.dir(exe, 4)?;
    if sig_off != 0 && sig_off as usize >= sections_end {
        let s = sig_off as usize - sections_end;
        let e = (s + sig_len as usize).min(overlay.len());
        if s <= overlay.len() {
            overlay.drain(s..e);
        }
    }
    // Old resources.
    let (rsrc_rva, _) = pe.dir(exe, 2)?;
    let mut list = if rsrc_rva != 0 {
        let base = pe.offset_of(rsrc_rva).ok_or("the program's resources point outside it")?;
        read_resources(exe, &pe, base)?
    } else {
        Vec::new()
    };
    list.retain(|r| r.ty != Key::Id(RT_ICON) && r.ty != Key::Id(RT_GROUP_ICON));
    list.extend(icon_resources(img, 1));
    // Where the new resources go: replace the old section if it is the last
    // one (by address and in the file), else add a section.
    let last_by_va = pe.sections.iter().enumerate().max_by_key(|(_, s)| s.va).map(|(i, _)| i);
    let old = pe.sections.iter().position(|s| rsrc_rva != 0 && rsrc_rva >= s.va && rsrc_rva < s.va + s.vsize.max(s.raw_size));
    let reuse = old.filter(|&i| Some(i) == last_by_va && (pe.sections[i].raw_ptr + pe.sections[i].raw_size) as usize == sections_end && pe.sections[i].raw_ptr != 0);
    let mut out;
    let (header, va, raw_ptr);
    if let Some(i) = reuse {
        let s = pe.sections[i];
        out = exe[..s.raw_ptr as usize].to_vec();
        header = s.header;
        va = s.va;
        raw_ptr = s.raw_ptr as usize;
    } else {
        let first_raw = pe.sections.iter().filter(|s| s.raw_ptr != 0).map(|s| s.raw_ptr as usize).min().unwrap_or(exe.len());
        let size_of_headers = rd32(exe, pe.opt + 60)? as usize;
        if pe.table_end + 40 > first_raw.min(size_of_headers) {
            return Err("the program has no room for another section header".into());
        }
        out = exe[..sections_end].to_vec();
        header = pe.table_end;
        let end_va = pe.sections.iter().map(|s| s.va as usize + s.vsize.max(s.raw_size) as usize).max().unwrap_or(0);
        va = align(end_va, pe.sect_align) as u32;
        raw_ptr = align(sections_end, pe.file_align);
        let coff = pe.opt - 20;
        let n = rd16(&out, coff + 2)?;
        wr16(&mut out, coff + 2, n + 1);
        out[header..header + 40].fill(0);
    }
    let body = write_resources(&list, va);
    out.resize(raw_ptr, 0);
    out.extend_from_slice(&body);
    let raw_size = align(body.len(), pe.file_align);
    out.resize(raw_ptr + raw_size, 0);
    out[header..header + 8].copy_from_slice(b".rsrc\0\0\0");
    wr32(&mut out, header + 8, body.len() as u32);
    wr32(&mut out, header + 12, va);
    wr32(&mut out, header + 16, raw_size as u32);
    wr32(&mut out, header + 20, raw_ptr as u32);
    wr32(&mut out, header + 36, 0x4000_0040); // initialized data, readable
    wr32(&mut out, pe.dirs + 16, va);
    wr32(&mut out, pe.dirs + 20, body.len() as u32);
    if pe.ndirs > 4 {
        wr32(&mut out, pe.dirs + 32, 0);
        wr32(&mut out, pe.dirs + 36, 0);
    }
    // Size of the image in memory.
    let coff = pe.opt - 20;
    let nsec = rd16(&out, coff + 2)? as usize;
    let mut image_end = 0usize;
    for i in 0..nsec {
        let h = pe.table_end - pe.sections.len() * 40 + i * 40;
        let (vs, a) = (rd32(&out, h + 8)? as usize, rd32(&out, h + 12)? as usize);
        image_end = image_end.max(a + vs);
    }
    wr32(&mut out, pe.opt + 56, align(image_end, pe.sect_align) as u32);
    let sum_at = pe.opt + 64;
    let sum = checksum(&out, sum_at);
    wr32(&mut out, sum_at, sum);
    out.extend_from_slice(&overlay);
    Ok(out)
}

/// The icon group of a program: (width, height, bytes) of each picture,
/// for tests and tools. Empty when it has none.
pub fn exe_icons(exe: &[u8]) -> Result<Vec<(u32, u32, usize)>, String> {
    let pe = parse(exe)?;
    let (rva, _) = pe.dir(exe, 2)?;
    if rva == 0 {
        return Ok(Vec::new());
    }
    let base = pe.offset_of(rva).ok_or("resources point outside the program")?;
    let list = read_resources(exe, &pe, base)?;
    let Some(group) = list.iter().find(|r| r.ty == Key::Id(RT_GROUP_ICON)) else {
        return Ok(Vec::new());
    };
    let n = rd16(&group.data, 4)? as usize;
    let mut out = Vec::new();
    for i in 0..n {
        let e = 6 + i * 14;
        let wh = |b: u8| if b == 0 { 256 } else { b as u32 };
        let id = rd16(&group.data, e + 12)?;
        let pic = list.iter().find(|r| r.ty == Key::Id(RT_ICON) && r.name == Key::Id(id)).ok_or("an icon picture is missing")?;
        out.push((wh(group.data[e]), wh(group.data[e + 1]), pic.data.len()));
    }
    Ok(out)
}

/// A tiny valid 64-bit Windows program (headers and one code section, no
/// resources), for tests of tools that change programs.
pub fn minimal_program() -> Vec<u8> {
    let mut b = vec![0u8; 0x400];
    b[0..2].copy_from_slice(b"MZ");
    wr32(&mut b, 0x3c, 0x80);
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    let coff = 0x84;
    wr16(&mut b, coff, 0x8664);
    wr16(&mut b, coff + 2, 1);
    wr16(&mut b, coff + 16, 240);
    let opt = coff + 20;
    wr16(&mut b, opt, 0x20b);
    wr32(&mut b, opt + 32, 0x1000);
    wr32(&mut b, opt + 36, 0x200);
    wr32(&mut b, opt + 56, 0x2000);
    wr32(&mut b, opt + 60, 0x400);
    wr32(&mut b, opt + 108, 16);
    let table = opt + 240;
    b[table..table + 8].copy_from_slice(b".text\0\0\0");
    wr32(&mut b, table + 8, 0x10);
    wr32(&mut b, table + 12, 0x1000);
    wr32(&mut b, table + 16, 0x200);
    wr32(&mut b, table + 20, 0x400);
    wr32(&mut b, table + 36, 0x6000_0020);
    b.resize(0x600, 0xcc);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny but valid 64-bit program: headers, one code section, and
    /// (optionally) a resource section holding one manifest.
    fn tiny_exe(with_manifest: bool) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        b[0..2].copy_from_slice(b"MZ");
        wr32(&mut b, 0x3c, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        wr16(&mut b, coff, 0x8664);
        let nsec = if with_manifest { 2 } else { 1 };
        wr16(&mut b, coff + 2, nsec);
        wr16(&mut b, coff + 16, 240);
        let opt = coff + 20;
        wr16(&mut b, opt, 0x20b);
        wr32(&mut b, opt + 32, 0x1000);
        wr32(&mut b, opt + 36, 0x200);
        wr32(&mut b, opt + 60, 0x400);
        wr32(&mut b, opt + 108, 16);
        let table = opt + 240;
        // .text
        b[table..table + 8].copy_from_slice(b".text\0\0\0");
        wr32(&mut b, table + 8, 0x10);
        wr32(&mut b, table + 12, 0x1000);
        wr32(&mut b, table + 16, 0x200);
        wr32(&mut b, table + 20, 0x400);
        b.resize(0x600, 0xcc);
        let mut image_end = 0x2000;
        if with_manifest {
            let m = Res { ty: Key::Id(24), name: Key::Id(1), lang: Key::Id(LANG_EN_US), codepage: 0, data: b"<assembly/>".to_vec() };
            let named = Res { ty: Key::Name("DATA".encode_utf16().collect()), name: Key::Name("BLOB".encode_utf16().collect()), lang: Key::Id(0), codepage: 0, data: vec![1, 2, 3] };
            let body = write_resources(&[m, named], 0x2000);
            let h = table + 40;
            b[h..h + 8].copy_from_slice(b".rsrc\0\0\0");
            wr32(&mut b, h + 8, body.len() as u32);
            wr32(&mut b, h + 12, 0x2000);
            let raw = align(body.len(), 0x200);
            wr32(&mut b, h + 16, raw as u32);
            wr32(&mut b, h + 20, 0x600);
            b.extend_from_slice(&body);
            b.resize(0x600 + raw, 0);
            wr32(&mut b, opt + 112 + 16, 0x2000);
            wr32(&mut b, opt + 112 + 20, body.len() as u32);
            image_end = 0x3000;
        }
        wr32(&mut b, opt + 56, image_end);
        b
    }

    fn picture() -> Image {
        let mut px = vec![0u32; 40 * 30];
        for y in 0..30 {
            for x in 0..40 {
                px[y * 40 + x] = if x < 20 { 0xffff_0000 } else { 0x8000_00ff };
            }
        }
        Image { px, w: 40, h: 30 }
    }

    #[test]
    fn icons_are_added_to_a_program_without_resources() {
        let exe = tiny_exe(false);
        let mut with_pack = exe.clone();
        with_pack.extend_from_slice(b"PACKDATA");
        let out = set_exe_icon(&with_pack, &picture()).unwrap();
        assert!(out.ends_with(b"PACKDATA"), "appended data is kept");
        let icons = exe_icons(&out).unwrap();
        assert_eq!(icons.iter().map(|i| i.0).collect::<Vec<_>>(), ICON_SIZES.to_vec());
        let pe = parse(&out).unwrap();
        assert_eq!(pe.sections.len(), 2);
        assert_eq!(rd32(&out, pe.opt + 56).unwrap(), 0x3000 + align(pe.sections[1].vsize as usize, 0x1000) as u32 - 0x1000);
        assert_eq!(&out[0x400..0x410], &exe[0x400..0x410], "code is untouched");
        // Doing it again replaces the icons instead of adding more.
        let again = set_exe_icon(&out, &picture()).unwrap();
        assert_eq!(exe_icons(&again).unwrap().len(), ICON_SIZES.len());
        assert_eq!(parse(&again).unwrap().sections.len(), 2);
    }

    #[test]
    fn other_resources_survive() {
        let exe = tiny_exe(true);
        let out = set_exe_icon(&exe, &picture()).unwrap();
        let pe = parse(&out).unwrap();
        assert_eq!(pe.sections.len(), 2, "the last resource section is replaced in place");
        let base = pe.offset_of(pe.dir(&out, 2).unwrap().0).unwrap();
        let list = read_resources(&out, &pe, base).unwrap();
        let m = list.iter().find(|r| r.ty == Key::Id(24)).unwrap();
        assert_eq!(m.data, b"<assembly/>");
        let blob = list.iter().find(|r| r.ty == Key::Name("DATA".encode_utf16().collect())).unwrap();
        assert_eq!(blob.name, Key::Name("BLOB".encode_utf16().collect()));
        assert_eq!(blob.data, vec![1, 2, 3]);
        assert_eq!(exe_icons(&out).unwrap().len(), ICON_SIZES.len());
    }

    #[test]
    fn small_icons_are_bitmaps_with_a_mask_and_big_ones_png() {
        let small = icon_image(&resize_square(&picture(), 16), 16);
        assert_eq!(rd32(&small, 8).unwrap(), 32, "height counts the mask");
        assert_eq!(small.len(), 40 + 16 * 16 * 4 + 4 * 16);
        let big = icon_image(&resize_square(&picture(), 256), 256);
        assert_eq!(&big[1..4], b"PNG");
        // Aspect kept: top rows of a wide picture are transparent.
        let px = resize_square(&picture(), 16);
        assert_eq!(px[0] >> 24, 0);
        assert_eq!(px[8 * 16] & 0x00ff_ffff, 0x00ff_0000);
    }

    #[test]
    fn not_a_program_is_an_error() {
        assert!(set_exe_icon(b"MZ runner program", &picture()).is_err());
        assert!(set_exe_icon(b"hello", &picture()).is_err());
    }
}
