//! How long mixing takes: 64 voices (half positioned) through a bus with
//! a low-pass and a reverb, 10 s at 48 kHz.
use rail_audio::{BusLayout, Effect, Mixer, PlayParams, Sound, Spatial};
use std::sync::Arc;

fn main() {
    let rate = 48000;
    let mut layout = BusLayout::default();
    layout.buses[2].effects = vec![Effect::default_of("LowPass").unwrap(), Effect::default_of("Reverb").unwrap()];
    let mut m = Mixer::new(rate);
    m.set_layout(layout);
    let s = Arc::new(Sound { rate: 44100, channels: 2, samples: (0..88200).map(|i| ((i as f32) * 0.01).sin() * 0.1).collect() });
    for k in 0..64 {
        let spatial = if k % 2 == 0 { Spatial::At { pos: [k as f32, 0.0, -3.0], unit_size: 1.0, max_distance: 0.0 } } else { Spatial::Flat { pan: 0.0 } };
        m.play(s.clone(), &PlayParams { bus: "SFX".into(), looping: true, pitch: 0.9 + k as f32 * 0.003, spatial, ..Default::default() });
    }
    let mut out = vec![0.0f32; 512 * 2];
    let t = std::time::Instant::now();
    for _ in 0..(rate as usize * 10 / 512) {
        m.render(&mut out);
    }
    let e = t.elapsed().as_secs_f32();
    println!("10 s of audio mixed in {:.0} ms ({:.1}% of one core)", e * 1000.0, e / 10.0 * 100.0);
}
