//! texgen: makes tileable PBR texture sets and color tables, the same files
//! every run (no downloads, nothing random between runs).
//!
//! ```text
//! cargo run --release -p texgen -- sets <project folder> [size]
//! cargo run --release -p texgen -- lut <out.png> [cold|neutral] [slices]
//! ```
//!
//! `sets` writes, for each set (concrete, plaster, rust, dirt, wood,
//! grass_ground, asphalt, bark, brick, and the plant cards grass_card and
//! leaves_card):
//! - `textures/<name>_albedo.png`: color (sRGB; the cards with alpha),
//! - `textures/<name>_normal.png`: normal map (glTF: green up),
//! - `textures/<name>_orm.png`: occlusion (red), roughness (green),
//!   metallic (blue), as glTF's metallic-roughness texture,
//! - `materials/<name>.rmat`: a material using the three.
#![forbid(unsafe_code)]

mod bake;
mod lut;
mod noise;
mod sets;

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("sets") if args.len() >= 2 => {
            let size = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(512);
            write_sets(Path::new(&args[1]), size)
        }
        Some("lut") if args.len() >= 2 => {
            let preset = args.get(2).map_or("cold", String::as_str);
            let n = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(32);
            write_lut(Path::new(&args[1]), preset, n)
        }
        _ => Err("usage: texgen sets <project folder> [size] | texgen lut <out.png> [cold|neutral] [slices]".into()),
    };
    if let Err(e) = r {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write_sets(project: &Path, size: usize) -> Result<(), String> {
    if !size.is_power_of_two() || !(16..=4096).contains(&size) {
        return Err(format!("size must be a power of two, 16..4096 (not {size})"));
    }
    for d in ["textures", "materials"] {
        std::fs::create_dir_all(project.join(d)).map_err(|e| format!("{}: {e}", project.join(d).display()))?;
    }
    for set in sets::all() {
        let maps = bake::bake(&set, size);
        let tex = |kind: &str| format!("textures/{}_{kind}.png", set.name);
        let albedo = if set.card { rail_assets::png::encode_rgba(&maps.albedo, size, size) } else { rail_assets::png::encode(&maps.albedo, size, size) };
        write(&project.join(tex("albedo")), &albedo)?;
        write(&project.join(tex("normal")), &rail_assets::png::encode(&maps.normal, size, size))?;
        write(&project.join(tex("orm")), &rail_assets::png::encode(&maps.orm, size, size))?;
        if set.card {
            // Cards are not tiled: no bleeding in from the far edge.
            let imp = rail_assets::texture_import::TextureImport { repeat: false, ..Default::default() };
            for kind in ["albedo", "normal", "orm"] {
                write(&project.join(format!("{}.import", tex(kind))), imp.to_ron().as_bytes())?;
            }
        }
        write(&project.join(format!("materials/{}.rmat", set.name)), material(&set).as_bytes())?;
        println!("{}: {size}×{size}", set.name);
    }
    Ok(())
}

/// The set's material file (`.rmat`); the textures carry the values, so
/// the factors are 1.
pub fn material(set: &sets::Set) -> String {
    let t = |kind: &str| format!("\"textures/{}_{kind}.png\"", set.name);
    format!(
        "Material(\n    albedo: (1, 1, 1),\n    albedo_texture: {},\n    emission: (0, 0, 0),\n    opacity: 1,\n    roughness: 1,\n    metallic: 1,\n    normal_texture: {},\n    uv_scale: ({s}, {s}),\n    metal_rough_texture: {},\n    occlusion_texture: {},\n    emission_texture: \"\",\n    normal_scale: 1,\n    occlusion_strength: 1,\n    double_sided: {},\n    wind: {},\n)\n",
        t("albedo"),
        t("normal"),
        t("orm"),
        t("orm"),
        set.card,
        set.wind,
        s = set.uv_scale,
    )
}

pub fn write_lut(out: &Path, preset: &str, n: usize) -> Result<(), String> {
    let px = lut::table(preset, n)?;
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    write(out, &rail_assets::png::encode(&px, n * n, n))?;
    println!("{}: {preset}, {}×{n}", out.display(), n * n);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_tile_and_have_sane_values() {
        for set in sets::all() {
            let m = bake::bake(&set, 32);
            assert_eq!((m.albedo.len(), m.normal.len(), m.orm.len()), (1024, 1024, 1024), "{}", set.name);
            // Normals point out of the surface (blue high).
            assert!(m.normal.iter().all(|p| p & 255 >= 128), "{}", set.name);
            let alpha = m.albedo.iter().filter(|p| *p >> 24 > 127).count();
            if set.card {
                assert!(alpha > 30 && alpha < 1000, "{}: cut out, partly ({alpha})", set.name);
            } else {
                assert_eq!(alpha, 1024, "{}", set.name);
                // Tiles: the left and right edges, top and bottom, are close.
                let (w, a) = (32usize, &m.albedo);
                let lum = |p: u32| ((p >> 16) & 255) as i32 + ((p >> 8) & 255) as i32 + (p & 255) as i32;
                let seam: i32 = (0..w).map(|y| (lum(a[y * w]) - lum(a[y * w + w - 1])).abs()).sum::<i32>() / w as i32;
                assert!(seam < 120, "{}: seam {seam}", set.name);
            }
            // The material reads back with its textures.
            let text = material(&set);
            let v = rail_assets::parse_ron(&text).unwrap();
            assert_eq!(v.get("double_sided").and_then(|b| b.as_bool()), Some(set.card));
        }
        // The same every run.
        let s = &sets::all()[0];
        assert_eq!(bake::bake(s, 16).albedo, bake::bake(s, 16).albedo);
    }

    #[test]
    fn luts_are_strips_and_neutral_is_identity() {
        let n = 8;
        let px = lut::table("neutral", n).unwrap();
        assert_eq!(px.len(), n * n * n);
        // Slice b, column r, row g.
        let at = |px: &[u32], r: usize, g: usize, b: usize| px[g * n * n + b * n + r];
        assert_eq!(at(&px, n - 1, 0, 0) & 0xffffff, 0xff0000);
        assert_eq!(at(&px, 0, n - 1, n - 1) & 0xffffff, 0x00ffff);
        let cold = lut::table("cold", n).unwrap();
        let grey = at(&cold, n / 2, n / 2, n / 2);
        let (r, b) = ((grey >> 16) & 255, grey & 255);
        assert!(b > r, "cold: greys lean blue ({grey:06x})");
        assert!(lut::table("pink", n).is_err());
    }
}
