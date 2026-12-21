//! Color tables for ColorGrade's `grade_lut`: N slices of N×N side by side
//! (blue picks the slice, red goes right, green down), N² × N pixels.

/// A color in, a color out (sRGB 0..1).
type Look = fn([f32; 3]) -> [f32; 3];

/// The preset's look.
fn look(preset: &str) -> Result<Look, String> {
    match preset {
        "neutral" => Ok(|c| c),
        "cold" => Ok(cold),
        o => Err(format!("unknown color table '{o}' (cold or neutral)")),
    }
}

/// A cold, tired look: less color, blue-green shadows, slightly cyan
/// highlights, reds held back, a soft toe.
fn cold(c: [f32; 3]) -> [f32; 3] {
    let l = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
    // Desaturate a quarter, reds more.
    let mut o = [l + (c[0] - l) * 0.62, l + (c[1] - l) * 0.78, l + (c[2] - l) * 0.8];
    // Shadows toward blue-green, highlights toward pale cyan.
    let sh = (1.0 - l).powi(2);
    let hi = l * l;
    let tint_sh = [0.82, 0.97, 1.08];
    let tint_hi = [0.95, 1.0, 1.03];
    for k in 0..3 {
        o[k] *= 1.0 + (tint_sh[k] - 1.0) * sh + (tint_hi[k] - 1.0) * hi;
        // Lifted blacks (a little fog in the shadows), softer whites.
        o[k] = 0.025 + o[k] * 0.95;
    }
    // A gentle S-curve for contrast in the mids.
    o.map(|x| {
        let x = x.clamp(0.0, 1.0);
        x + (x - 0.5) * (1.0 - (2.0 * x - 1.0).abs()) * 0.15
    })
}

pub fn table(preset: &str, n: usize) -> Result<Vec<u32>, String> {
    if !(2..=64).contains(&n) {
        return Err(format!("slices must be 2..64 (not {n})"));
    }
    let f = look(preset)?;
    let mut px = vec![0u32; n * n * n];
    let s = (n - 1) as f32;
    for g in 0..n {
        for b in 0..n {
            for r in 0..n {
                let o = f([r as f32 / s, g as f32 / s, b as f32 / s]);
                let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
                px[g * n * n + b * n + r] = 0xff00_0000 | q(o[0]) << 16 | q(o[1]) << 8 | q(o[2]);
            }
        }
    }
    Ok(px)
}
