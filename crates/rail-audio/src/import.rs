//! Sound import settings (kept next to the file in `<sound>.import`, read
//! by the engine's library): applied to a clip after it is decoded. The
//! sound file itself is never changed.

use crate::Sound;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundImport {
    /// Louder or quieter, in decibels (6 dB: about twice as loud).
    pub gain_db: f32,
    /// Make it as loud as it can be (its loudest sample at full scale),
    /// before the gain.
    pub normalize: bool,
    /// Cut the silence at the start and the end.
    pub trim: bool,
    /// Mix the channels into one (3D sounds are placed by the engine
    /// anyway; half the memory).
    pub mono: bool,
    /// Highest sample rate kept (0: as it is); higher rates are converted
    /// down (less memory, a little less treble).
    pub max_rate: u32,
}

impl SoundImport {
    pub const DEFAULT: SoundImport = SoundImport { gain_db: 0.0, normalize: false, trim: false, mono: false, max_rate: 0 };

    pub fn is_default(&self) -> bool {
        *self == Self::DEFAULT
    }

    /// The clip with these settings applied.
    pub fn apply(&self, mut s: Sound) -> Sound {
        let ch = s.channels.max(1) as usize;
        if self.trim && s.samples.len() >= ch {
            // Silent: below -60 dB in every channel.
            let quiet = |f: &[f32]| f.iter().all(|x| x.abs() < 0.001);
            let frames: Vec<&[f32]> = s.samples.chunks_exact(ch).collect();
            let start = frames.iter().position(|f| !quiet(f)).unwrap_or(frames.len());
            let end = frames.iter().rposition(|f| !quiet(f)).map_or(start, |e| e + 1);
            s.samples = s.samples[start * ch..end.max(start) * ch].to_vec();
        }
        if self.mono && ch > 1 {
            s.samples = s.samples.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
            s.channels = 1;
        }
        if self.max_rate > 0 && s.rate > self.max_rate {
            let ch = s.channels.max(1) as usize;
            let frames = s.samples.len() / ch;
            let out_frames = ((frames as u64 * self.max_rate as u64) / s.rate as u64) as usize;
            let step = s.rate as f64 / self.max_rate as f64;
            let mut out = Vec::with_capacity(out_frames * ch);
            for i in 0..out_frames {
                let t = i as f64 * step;
                let (a, f) = (t.floor() as usize, (t - t.floor()) as f32);
                let b = (a + 1).min(frames.saturating_sub(1));
                for c in 0..ch {
                    let (x, y) = (s.samples[a * ch + c], s.samples[b * ch + c]);
                    out.push(x + (y - x) * f);
                }
            }
            s.samples = out;
            s.rate = self.max_rate;
        }
        let mut k = 10f32.powf(self.gain_db / 20.0);
        if self.normalize {
            let peak = s.samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            if peak > 1e-6 {
                k /= peak;
            }
        }
        if (k - 1.0).abs() > 1e-6 {
            for x in &mut s.samples {
                *x = (*x * k).clamp(-1.0, 1.0);
            }
        }
        s
    }
}

impl Default for SoundImport {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_trim_mix_convert_and_scale() {
        // Stereo 48 kHz: silence, a tone at half volume, silence.
        let mut samples = vec![0.0; 2 * 100];
        for i in 0..4800 {
            let v = (i as f32 * 0.1).sin() * 0.5;
            samples.extend_from_slice(&[v, -v * 0.5]);
        }
        samples.extend(vec![0.0; 2 * 50]);
        let s = Sound { rate: 48_000, channels: 2, samples };
        assert_eq!(SoundImport::DEFAULT.apply(s.clone()), s, "the defaults change nothing");
        let t = SoundImport { trim: true, ..SoundImport::DEFAULT }.apply(s.clone());
        assert!(t.frames() <= 4800 && t.frames() >= 4790, "{}", t.frames());
        let m = SoundImport { mono: true, max_rate: 24_000, ..SoundImport::DEFAULT }.apply(t.clone());
        assert_eq!((m.channels, m.rate), (1, 24_000));
        assert!((m.frames() as i32 - t.frames() as i32 / 2).abs() <= 1);
        let n = SoundImport { normalize: true, ..SoundImport::DEFAULT }.apply(s.clone());
        let peak = n.samples.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!((peak - 1.0).abs() < 1e-4, "{peak}");
        let q = SoundImport { gain_db: -6.0206, ..SoundImport::DEFAULT }.apply(s.clone());
        let qp = q.samples.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        let sp = s.samples.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!((qp - sp * 0.5).abs() < 1e-3);
    }
}
