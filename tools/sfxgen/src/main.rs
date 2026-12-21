//! sfxgen: makes the game's placeholder sound effects as WAV files (44.1
//! kHz, mono, 16-bit), from noise, envelopes and filters. The same files
//! every run.
//!
//! ```text
//! cargo run -p sfxgen -- "<My Game>/sounds"
//! ```
#![forbid(unsafe_code)]

mod dsp;
mod sounds;

fn main() {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("usage: sfxgen <output folder>");
        std::process::exit(1);
    };
    if let Err(e) = run(std::path::Path::new(&dir)) {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn run(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, samples) in sounds::all() {
        let s = rail_assets::Sound { rate: dsp::RATE, channels: 1, samples };
        let path = dir.join(name);
        std::fs::write(&path, rail_assets::wav::encode_pcm16(&s)).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{name}: {:.2} s", s.samples.len() as f32 / dsp::RATE as f32);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_sound_is_short_loud_enough_and_clean() {
        for (name, s) in super::sounds::all() {
            let secs = s.len() as f32 / super::dsp::RATE as f32;
            assert!(secs > 0.02 && secs < 2.0, "{name}: {secs} s");
            let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.3 && peak <= 1.0, "{name}: peak {peak}");
            assert!(s.iter().all(|x| x.is_finite()), "{name}");
            assert!(s.last().unwrap().abs() < 0.01, "{name} ends quietly");
            // Decodes back as WAV.
            let wav = rail_assets::wav::encode_pcm16(&rail_assets::Sound { rate: super::dsp::RATE, channels: 1, samples: s.clone() });
            assert!(rail_assets::wav::decode(&wav).is_ok(), "{name}");
        }
        // The same every run.
        assert_eq!(super::sounds::shot(1, 0.45), super::sounds::shot(1, 0.45));
    }
}
