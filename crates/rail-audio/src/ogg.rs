//! Ogg pages → packets (one logical stream: the first one in the file).

/// Reads the packets of an Ogg file held in memory.
pub struct PacketReader {
    data: std::sync::Arc<[u8]>,
    pos: usize,
    serial: Option<u32>,
    /// Segment sizes of the current page not yet read, and where its body is.
    segs: Vec<u8>,
    seg_i: usize,
    body: usize,
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl PacketReader {
    pub fn new(data: std::sync::Arc<[u8]>) -> PacketReader {
        PacketReader { data, pos: 0, serial: None, segs: Vec::new(), seg_i: 0, body: 0 }
    }

    /// Start again from the first page.
    pub fn rewind(&mut self) {
        self.pos = 0;
        self.segs.clear();
        self.seg_i = 0;
    }

    /// Move to the next page of our stream.
    fn next_page(&mut self) -> Option<()> {
        loop {
            let b = &self.data;
            // Find "OggS" (skips junk).
            while self.pos + 27 <= b.len() && &b[self.pos..self.pos + 4] != b"OggS" {
                self.pos += 1;
            }
            if self.pos + 27 > b.len() {
                return None;
            }
            let p = self.pos;
            let nsegs = b[p + 26] as usize;
            if p + 27 + nsegs > b.len() {
                return None;
            }
            let segs = &b[p + 27..p + 27 + nsegs];
            let body_len: usize = segs.iter().map(|s| *s as usize).sum();
            let serial = u32le(b, p + 14);
            self.pos = p + 27 + nsegs + body_len;
            if *self.serial.get_or_insert(serial) != serial {
                continue; // another stream in the file
            }
            self.segs = segs.to_vec();
            self.seg_i = 0;
            self.body = p + 27 + nsegs;
            return Some(());
        }
    }

    /// The next packet, or None at the end of the file.
    pub fn next_packet(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            if self.seg_i >= self.segs.len() {
                self.next_page()?;
                continue;
            }
            let n = self.segs[self.seg_i] as usize;
            self.seg_i += 1;
            let end = (self.body + n).min(self.data.len());
            out.extend_from_slice(&self.data[self.body..end]);
            self.body = end;
            if n < 255 {
                return Some(out);
            }
        }
    }

    /// The granule position of the last page of our stream (the total
    /// number of samples for Vorbis).
    pub fn last_granule(data: &[u8]) -> Option<u64> {
        if data.len() < 27 {
            return None;
        }
        let mut p = data.len().saturating_sub(27);
        let mut serial_of_first = None;
        if data.len() >= 27 && &data[..4] == b"OggS" {
            serial_of_first = Some(u32le(data, 14));
        }
        loop {
            if &data[p..p + 4] == b"OggS" && (serial_of_first.is_none() || Some(u32le(data, p + 14)) == serial_of_first) {
                let g = u64::from_le_bytes(data[p + 6..p + 14].try_into().expect("8 bytes"));
                if g != u64::MAX {
                    return Some(g);
                }
            }
            if p == 0 {
                return None;
            }
            p -= 1;
        }
    }
}
