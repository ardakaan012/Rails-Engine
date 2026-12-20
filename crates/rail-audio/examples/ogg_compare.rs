//! Decode .ogg files and compare with raw f32 reference decodes:
//! `ogg_compare a.ogg a.ref [b.ogg b.ref ...]`.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for pair in args.chunks(2) {
        let data = std::fs::read(&pair[0]).unwrap();
        let reference: Vec<f32> = std::fs::read(&pair[1]).unwrap().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let t = std::time::Instant::now();
        match rail_audio::vorbis::decode(&data) {
            Ok(s) => {
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                let n = s.samples.len().min(reference.len());
                let (mut max, mut at) = (0.0f32, 0);
                for i in 0..n {
                    let d = (s.samples[i] - reference[i]).abs();
                    if d > max {
                        max = d;
                        at = i;
                    }
                }
                println!("{}: {} ch {} Hz, {} samples (ref {}), max diff {:.2e} at {}, {:.1} ms", pair[0], s.channels, s.rate, s.samples.len(), reference.len(), max, at, ms);
            }
            Err(e) => println!("{}: ERROR {e}", pair[0]),
        }
    }
}
