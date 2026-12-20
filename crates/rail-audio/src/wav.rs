//! WAV files: PCM 8/16/24/32-bit and 32/64-bit float, any rate, mono or
//! more channels (the mixer plays the first two).

use crate::sound::Sound;

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Decode a WAV file.
pub fn decode(b: &[u8]) -> Result<Sound, String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // format, channels, rate, bits
    let mut data: Option<&[u8]> = None;
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let size = u32le(b, i + 4) as usize;
        let body = &b[i + 8..(i + 8 + size).min(b.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                let mut format = u16le(body, 0);
                if format == 0xFFFE && body.len() >= 26 {
                    format = u16le(body, 24); // extensible: the sub-format
                }
                fmt = Some((format, u16le(body, 2), u32le(body, 4), u16le(body, 14)));
            }
            b"data" => data = Some(body),
            _ => {}
        }
        i += 8 + size + (size & 1);
    }
    let (format, channels, rate, bits) = fmt.ok_or("the WAV file has no format chunk")?;
    let data = data.ok_or("the WAV file has no data")?;
    if channels == 0 || rate == 0 {
        return Err("the WAV file has no channels or no rate".into());
    }
    let samples: Vec<f32> = match (format, bits) {
        (1, 8) => data.iter().map(|v| (*v as f32 - 128.0) / 128.0).collect(),
        (1, 16) => data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
        (1, 24) => data.chunks_exact(3).map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0).collect(),
        (1, 32) => data.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0).collect(),
        (3, 32) => data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        (3, 64) => data.chunks_exact(8).map(|c| f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]) as f32).collect(),
        _ => return Err(format!("unsupported WAV encoding (format {format}, {bits} bits)")),
    };
    let whole = samples.len() / channels as usize * channels as usize;
    let mut samples = samples;
    samples.truncate(whole);
    Ok(Sound { rate, channels, samples })
}

/// Encode 16-bit PCM (tests and tools).
pub fn encode16(s: &Sound) -> Vec<u8> {
    let data_len = s.samples.len() * 2;
    let mut b = Vec::with_capacity(44 + data_len);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&s.channels.to_le_bytes());
    b.extend_from_slice(&s.rate.to_le_bytes());
    b.extend_from_slice(&(s.rate * s.channels as u32 * 2).to_le_bytes());
    b.extend_from_slice(&(s.channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data_len as u32).to_le_bytes());
    for v in &s.samples {
        b.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_formats() {
        let s = Sound { rate: 22050, channels: 2, samples: vec![0.0, 0.5, -0.5, 1.0, -1.0, 0.25] };
        let d = decode(&encode16(&s)).unwrap();
        assert_eq!((d.rate, d.channels, d.frames()), (22050, 2, 3));
        for (a, b) in d.samples.iter().zip(&s.samples) {
            assert!((a - b).abs() < 1e-4, "{a} {b}");
        }
        // 24-bit mono with an odd-sized chunk before the data.
        let mut b = encode16(&Sound { rate: 8000, channels: 1, samples: vec![] });
        b.truncate(36);
        b[22] = 1;
        b[34] = 24; // bits
        b.extend_from_slice(b"LIST");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 0]); // + pad byte
        b.extend_from_slice(b"data");
        b.extend_from_slice(&6u32.to_le_bytes());
        b.extend_from_slice(&[0, 0, 0x40, 0, 0, 0xC0]); // 0.5, -0.5
        let d = decode(&b).unwrap();
        assert_eq!(d.samples, vec![0.5, -0.5]);
        assert!(decode(b"RIFF....WAVX").is_err());
    }
}
