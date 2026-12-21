//! gltool: small edits to the game's .glb models.
//!
//! ```text
//! cargo run -p gltool -- fingers <in.glb> <out.glb> <pose.json> [--baked]
//! cargo run -p gltool -- finger-clips <animations/gun> <pose.json>
//! cargo run -p gltool -- sight <in.glb> <out.glb> [--node weapon] [--notch-y 0.0958] [--notch-z -0.235]
//! ```
//! `fingers`: a bone for each finger of both hands (children of hand_r /
//! hand_l), the glove's finger pieces skinned to them, and the pose's
//! finger curls as the rest pose. `--baked`: the input's fingers are already
//! curled by that pose (bake_fingers.py); without it they are straight.
//! `finger-clips`: finger tracks in the rifle animations (trigger, grips).
//! `sight`: an AK-style rear sight and an `aim` node at its notch. The
//! defaults fit rifle_ak_01 held as in the ads clips: the notch bottom is
//! on the line from the eye over the front post's tip.
#![forbid(unsafe_code)]

mod clips;
mod fingers;
mod glb;
mod sight;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("fingers") if args.len() >= 4 => run_fingers(&args[1], &args[2], &args[3], args.iter().any(|a| a == "--baked")),
        Some("finger-clips") if args.len() >= 3 => run_clips(&args[1], &args[2]),
        Some("sight") if args.len() >= 3 => run_sight(&args),
        _ => Err("usage: gltool fingers <in.glb> <out.glb> <pose.json> [--baked]\n       gltool finger-clips <animations dir> <pose.json>\n       gltool sight <in.glb> <out.glb> [--node weapon] [--notch-y Y] [--notch-z Z]".to_string()),
    };
    if let Err(e) = res {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn run_fingers(input: &str, output: &str, pose: &str, baked: bool) -> Result<(), String> {
    let pose = read_pose(pose)?;
    let r = fingers::rig(input, output, &pose, baked)?;
    for l in r.lines {
        println!("{l}");
    }
    println!("wrote {output}");
    Ok(())
}

fn read_pose(pose: &str) -> Result<rail_assets::Value, String> {
    let src = std::fs::read(pose).map_err(|e| format!("{pose}: {e}"))?;
    rail_assets::parse_json(&src).map_err(|e| format!("{pose}: {e:?}"))
}

/// Finger tracks into every rifle animation in `dir` (the clip's name is
/// the file's). The animator sits beside the model: bones are "..:index_r".
fn run_clips(dir: &str, pose: &str) -> Result<(), String> {
    let pose = read_pose(pose)?;
    let mut files: Vec<_> = std::fs::read_dir(dir).map_err(|e| format!("{dir}: {e}"))?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "ranim")).collect();
    files.sort();
    for f in files {
        let name = f.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
        let src = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let mut a = rail_assets::parse_ron(&src).map_err(|e| format!("{}: {e:?}", f.display()))?;
        let n = clips::add_tracks(&mut a, &name, &pose, "..")?;
        std::fs::write(&f, rail_assets::to_ron(&a)).map_err(|e| format!("{}: {e}", f.display()))?;
        println!("{name}: {n} finger tracks");
    }
    Ok(())
}

fn run_sight(args: &[String]) -> Result<(), String> {
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let num = |k: &str, d: f32| -> Result<f32, String> { opt(k).map_or(Ok(d), |v| v.parse().map_err(|_| format!("{k}: not a number"))) };
    let notch = sight::Notch { y: num("--notch-y", 0.0958)?, z: num("--notch-z", -0.235)? };
    let node = opt("--node").unwrap_or_else(|| "weapon".into());
    let tip = sight::add(&args[1], &args[2], &node, &notch)?;
    println!("front sight tip ({:.4}, {:.4}, {:.4}); rear notch (0, {:.4}, {:.4}) = the aim node", tip[0], tip[1], tip[2], notch.y, notch.z);
    println!("wrote {}", args[2]);
    Ok(())
}
