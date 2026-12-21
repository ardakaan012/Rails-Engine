//! Finger movement for the rifle animations (`animations/gun/*.ranim`):
//! the trigger finger presses on every shot, and the hands open and close
//! where reload, draw, holster and inspect change their grip. Values are
//! degrees on top of the hold pose (the rest pose of the finger bones):
//! positive curls, `open(k)` straightens a finger by k of its hold curl.

use crate::fingers::{curl_axis, curl_of, FINGERS};
use rail_assets::Value;

/// What a finger does: (time, degrees) keys.
#[derive(Clone, Copy)]
enum Deg {
    Add(f32),
    /// Straighten by this share of the hold curl.
    Open(f32),
}

type Keys = &'static [(f32, Deg)];

const STILL: Keys = &[(0.0, Deg::Add(0.0))];
const OFF_TRIGGER: f32 = 1.0;

/// Keys per clip: (fingers, keys). Fingers: "r", "l" (the whole hand) or
/// one finger like "index_r". Fingers not listed stay in the hold pose.
fn plan(clip: &str) -> Vec<(&'static str, Keys)> {
    use Deg::{Add, Open};
    match clip {
        "fire" | "ads_fire" => vec![("index_r", &[(0.0, Add(28.0)), (0.06, Add(28.0)), (0.16, Add(0.0))])],
        "fire_auto" | "ads_fire_auto" => vec![("index_r", &[(0.0, Add(28.0)), (0.77, Add(28.0)), (0.87, Add(0.0))])],
        "draw" => vec![
            ("r", &[(0.0, Open(0.85)), (0.15, Open(0.85)), (0.3, Add(0.0))]),
            ("l", &[(0.0, Open(0.85)), (0.3, Open(0.85)), (0.5, Add(0.0))]),
        ],
        "holster" => vec![
            ("r", &[(0.0, Add(0.0)), (0.15, Add(0.0)), (0.3, Open(0.6))]),
            ("l", &[(0.0, Add(0.0)), (0.1, Open(0.85)), (0.45, Open(0.85))]),
        ],
        "reload" => vec![
            ("l", &[(0.0, Add(0.0)), (0.25, Open(0.8)), (0.42, Open(0.8)), (0.5, Add(5.0)), (0.85, Add(5.0)), (0.92, Open(0.5)), (1.0, Add(5.0)), (1.3, Add(5.0)), (1.4, Open(0.8)), (1.75, Open(0.8)), (1.95, Add(0.0))]),
            ("index_r", &[(0.0, Add(0.0)), (0.2, Open(OFF_TRIGGER)), (2.0, Open(OFF_TRIGGER)), (2.15, Add(0.0))]),
        ],
        "reload_empty" => vec![
            ("l", &[(0.0, Add(0.0)), (0.25, Open(0.8)), (0.4, Open(0.8)), (0.48, Add(5.0)), (1.2, Add(5.0)), (1.32, Open(0.8)), (1.55, Open(0.6)), (1.62, Add(15.0)), (1.75, Add(15.0)), (1.85, Open(0.8)), (2.2, Open(0.8)), (2.4, Add(0.0))]),
            ("index_r", &[(0.0, Add(0.0)), (0.2, Open(OFF_TRIGGER)), (2.35, Open(OFF_TRIGGER)), (2.5, Add(0.0))]),
        ],
        "inspect" => vec![
            ("l", &[(0.0, Add(0.0)), (0.6, Add(0.0)), (0.8, Open(0.7)), (1.1, Add(0.0)), (2.0, Add(0.0)), (2.2, Open(0.7)), (2.5, Add(0.0))]),
            ("index_r", &[(0.0, Add(0.0)), (0.3, Open(OFF_TRIGGER)), (2.9, Open(OFF_TRIGGER)), (3.1, Add(0.0))]),
        ],
        _ => Vec::new(),
    }
}

/// Rotation (x, y, z, w) of a finger bone for `deg` more curl.
fn quat(side: char, thumb: bool, deg: f64) -> [f32; 4] {
    let (axis, sign) = curl_axis(side, thumb);
    let half = (deg * sign).to_radians() / 2.0;
    let s = half.sin();
    [(axis[0] * s) as f32, (axis[1] * s) as f32, (axis[2] * s) as f32, half.cos() as f32]
}

/// Add (or replace) the finger tracks of one clip. `bones_at`: the model
/// node's path from the animator's parent ("..").
pub fn add_tracks(anim: &mut Value, clip: &str, pose: &Value, bones_at: &str) -> Result<usize, String> {
    let Value::Struct(_, fields) = anim else { return Err("not an Animation(...)".into()) };
    let tracks = match fields.iter_mut().find(|(k, _)| k == "tracks") {
        Some((_, Value::List(t))) => t,
        _ => return Err("no tracks".into()),
    };
    let is_finger = |t: &Value| t.get("target").and_then(|v| v.as_str()).and_then(|s| s.rsplit_once(':')).is_some_and(|(_, b)| FINGERS.iter().any(|f| b == format!("{f}_r") || b == format!("{f}_l")));
    tracks.retain(|t| !is_finger(t));
    let plan = plan(clip);
    let mut added = 0;
    for side in ['r', 'l'] {
        for f in FINGERS {
            let name = format!("{f}_{side}");
            let keys = plan.iter().find(|(who, _)| *who == name).or_else(|| plan.iter().find(|(who, _)| *who == side.to_string())).map_or(STILL, |p| p.1);
            let hold = curl_of(pose, side, f).unwrap_or(0.0);
            let thumb = f == "thumb";
            let ks: Vec<Value> = keys
                .iter()
                .map(|&(t, d)| {
                    let deg = match d {
                        Deg::Add(a) => a as f64,
                        Deg::Open(k) => -(k as f64) * hold,
                    };
                    Value::Tuple(None, vec![Value::num(t as f64), Value::tup(&quat(side, thumb, deg))])
                })
                .collect();
            tracks.push(Value::Struct(
                Some("Track".into()),
                vec![
                    ("target".into(), Value::str(&format!("{bones_at}:{name}"))),
                    ("prop".into(), Value::ident("Rotation")),
                    ("keys".into(), Value::List(ks)),
                ],
            ));
            added += 1;
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trigger_finger_presses_and_tracks_are_replaced() {
        let pose = rail_assets::parse_json(br#"{"fingers":{"r":{"index":17,"thumb":64},"l":{"index":49}}}"#).unwrap();
        let mut a = rail_assets::parse_ron(r#"Animation(length: 0.34, tracks: [Track(target: "Sway/Rifle", prop: Position, keys: [(0, (0, 0, 0))])])"#).unwrap();
        assert_eq!(add_tracks(&mut a, "fire", &pose, "..").unwrap(), 10);
        assert_eq!(add_tracks(&mut a, "fire", &pose, "..").unwrap(), 10);
        let tracks = a.get("tracks").unwrap().items();
        assert_eq!(tracks.len(), 11, "finger tracks replaced, the rifle's kept");
        let index = tracks.iter().find(|t| t.get("target").and_then(|v| v.as_str()) == Some("..:index_r")).unwrap();
        let keys = index.get("keys").unwrap().items();
        let q = keys[0].items()[1].floats::<4>().unwrap();
        // 28° more curl about -Z (right hand).
        assert!((q[2] + (14f32).to_radians().sin()).abs() < 1e-4, "{q:?}");
        // Opening by the whole hold curl straightens: 17° back.
        let mut b = rail_assets::parse_ron(r#"Animation(tracks: [])"#).unwrap();
        add_tracks(&mut b, "reload", &pose, "..").unwrap();
        let idx = b.get("tracks").unwrap().items().iter().find(|t| t.get("target").and_then(|v| v.as_str()) == Some("..:index_r")).unwrap().get("keys").unwrap().items()[1].items()[1].floats::<4>().unwrap();
        assert!((idx[2] - (8.5f32).to_radians().sin()).abs() < 1e-4, "{idx:?}");
    }
}
