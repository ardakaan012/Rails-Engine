//! Minimal ZIP writer (stored entries, no compression): every OS can open
//! it, and the exec bit of Linux binaries survives. Used by `rail export`
//! and the editor's Export Project.

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Minimal ZIP writer (stored entries, no compression): every OS can open it.
#[derive(Default)]
pub struct ZipWriter {
    body: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl ZipWriter {
    pub fn add(&mut self, name: &str, data: &[u8], executable: bool) {
        let crc = crc32(data);
        let off = self.body.len() as u32;
        let n = name.as_bytes();
        let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
        let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
        // Local header.
        le32(&mut self.body, 0x0403_4b50);
        le16(&mut self.body, 20);
        le16(&mut self.body, 0x0800); // UTF-8 names
        le16(&mut self.body, 0); // stored
        le16(&mut self.body, 0);
        le16(&mut self.body, 0x21); // 1980-01-01
        le32(&mut self.body, crc);
        le32(&mut self.body, data.len() as u32);
        le32(&mut self.body, data.len() as u32);
        le16(&mut self.body, n.len() as u16);
        le16(&mut self.body, 0);
        self.body.extend_from_slice(n);
        self.body.extend_from_slice(data);
        // Central directory entry (made by Unix so the exec bit survives).
        let c = &mut self.central;
        le32(c, 0x0201_4b50);
        le16(c, 0x0314);
        le16(c, 20);
        le16(c, 0x0800);
        le16(c, 0);
        le16(c, 0);
        le16(c, 0x21);
        le32(c, crc);
        le32(c, data.len() as u32);
        le32(c, data.len() as u32);
        le16(c, n.len() as u16);
        le16(c, 0);
        le16(c, 0);
        le16(c, 0);
        le16(c, 0);
        let mode: u32 = if executable { 0o100755 } else { 0o100644 };
        le32(c, mode << 16);
        le32(c, off);
        c.extend_from_slice(n);
        self.count += 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        let cd_off = self.body.len() as u32;
        let cd_len = self.central.len() as u32;
        self.body.extend_from_slice(&self.central);
        let b = &mut self.body;
        b.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        b.extend_from_slice(&[0, 0, 0, 0]);
        b.extend_from_slice(&self.count.to_le_bytes());
        b.extend_from_slice(&self.count.to_le_bytes());
        b.extend_from_slice(&cd_len.to_le_bytes());
        b.extend_from_slice(&cd_off.to_le_bytes());
        b.extend_from_slice(&[0, 0]);
        self.body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_layout_is_valid() {
        let mut z = ZipWriter::default();
        z.add("game/a.txt", b"hello", false);
        z.add("game/bin", &[1, 2, 3], true);
        let d = z.finish();
        assert_eq!(&d[..4], b"PK\x03\x04");
        let eocd = d.len() - 22;
        assert_eq!(&d[eocd..eocd + 4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([d[eocd + 10], d[eocd + 11]]), 2);
        assert_eq!(crc32(b"hello"), 0x3610_a686);
    }

}
