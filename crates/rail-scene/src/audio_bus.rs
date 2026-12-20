//! `.rbus` files: the mixer's buses (Godot's audio bus layout). The game
//! reads `default_bus_layout.rbus` at the project root; without it the
//! buses are Master, Music and SFX.
//!
//! ```text
//! BusLayout(buses: [
//!     (name: "Master"),
//!     (name: "Music", volume_db: -6, send: "Master"),
//!     (name: "SFX", send: "Master", effects: [Reverb(room_size: 0.6, wet: 0.3)]),
//! ])
//! ```

use rail_assets::Value;
use rail_audio::{BusDef, BusLayout, Effect};

/// The file the game reads, at the project root.
pub const DEFAULT_BUS_LAYOUT: &str = "default_bus_layout.rbus";

fn effect_from(v: &Value) -> Result<Effect, String> {
    let name = v.name().ok_or("an effect is LowPass(..), HighPass(..) or Reverb(..)")?;
    let mut e = Effect::default_of(name).ok_or_else(|| format!("unknown effect '{name}' (LowPass, HighPass, Reverb)"))?;
    for (k, x) in v.fields() {
        let n = x.as_f32().ok_or_else(|| format!("{name}: {k} must be a number"))?;
        let slot = match (&mut e, k.as_str()) {
            (Effect::LowPass { cutoff, .. } | Effect::HighPass { cutoff, .. }, "cutoff") => cutoff,
            (Effect::LowPass { resonance, .. } | Effect::HighPass { resonance, .. }, "resonance") => resonance,
            (Effect::Reverb { room_size, .. }, "room_size") => room_size,
            (Effect::Reverb { damping, .. }, "damping") => damping,
            (Effect::Reverb { wet, .. }, "wet") => wet,
            (Effect::Reverb { dry, .. }, "dry") => dry,
            (Effect::Reverb { width, .. }, "width") => width,
            _ => return Err(format!("{name} has no setting '{k}'")),
        };
        *slot = n;
    }
    Ok(e)
}

/// An effect's settings (name, value) in file order.
pub fn effect_fields(e: &Effect) -> Vec<(&'static str, f32)> {
    match *e {
        Effect::LowPass { cutoff, resonance } | Effect::HighPass { cutoff, resonance } => vec![("cutoff", cutoff), ("resonance", resonance)],
        Effect::Reverb { room_size, damping, wet, dry, width } => vec![("room_size", room_size), ("damping", damping), ("wet", wet), ("dry", dry), ("width", width)],
    }
}

pub fn parse_bus_layout(src: &str) -> Result<BusLayout, String> {
    let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
    if v.name() != Some("BusLayout") {
        return Err("a bus layout file must contain BusLayout(..)".into());
    }
    let mut buses = Vec::new();
    for b in v.get("buses").map(|b| b.items().to_vec()).unwrap_or_default() {
        let s = |k: &str| b.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let flag = |k: &str| b.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        let name = s("name").filter(|n| !n.is_empty()).ok_or("every bus needs a name")?;
        if buses.iter().any(|x: &BusDef| x.name == name) {
            return Err(format!("two buses are called '{name}'"));
        }
        let effects = b.get("effects").map(|e| e.items().iter().map(effect_from).collect::<Result<Vec<_>, _>>()).transpose().map_err(|e| format!("bus '{name}': {e}"))?.unwrap_or_default();
        buses.push(BusDef {
            volume_db: b.get("volume_db").and_then(|x| x.as_f32()).unwrap_or(0.0).clamp(-80.0, 24.0),
            mute: flag("mute"),
            solo: flag("solo"),
            bypass: flag("bypass"),
            send: s("send").unwrap_or_else(|| if buses.is_empty() { String::new() } else { "Master".into() }),
            effects,
            name,
        });
    }
    if buses.is_empty() {
        return Err("the bus layout has no buses".into());
    }
    Ok(BusLayout { buses })
}

pub fn bus_layout_to_ron(l: &BusLayout) -> String {
    let buses = l
        .buses
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let mut f = vec![("name".to_string(), Value::str(&b.name))];
            if b.volume_db != 0.0 {
                f.push(("volume_db".into(), Value::num(b.volume_db)));
            }
            for (k, on) in [("mute", b.mute), ("solo", b.solo), ("bypass", b.bypass)] {
                if on {
                    f.push((k.into(), Value::Bool(true)));
                }
            }
            if i > 0 {
                f.push(("send".into(), Value::str(&b.send)));
            }
            if !b.effects.is_empty() {
                let e = b.effects.iter().map(|e| Value::Struct(Some(e.name().into()), effect_fields(e).into_iter().map(|(k, v)| (k.to_string(), Value::num(v))).collect())).collect();
                f.push(("effects".into(), Value::List(e)));
            }
            Value::Struct(None, f)
        })
        .collect();
    rail_assets::to_ron(&Value::st("BusLayout", vec![("buses", Value::List(buses))]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_layouts_round_trip() {
        let src = r#"BusLayout(buses: [
            (name: "Master", volume_db: -3),
            (name: "Music", mute: true),
            (name: "Cave", send: "SFX", effects: [LowPass(cutoff: 800), Reverb(wet: 0.5)]),
            (name: "SFX"),
        ])"#;
        let l = parse_bus_layout(src).unwrap();
        assert_eq!(l.buses.len(), 4);
        assert_eq!((l.buses[0].volume_db, l.buses[1].mute, l.buses[1].send.as_str()), (-3.0, true, "Master"));
        assert_eq!(l.buses[2].effects[0], Effect::LowPass { cutoff: 800.0, resonance: 0.707 });
        assert!(matches!(l.buses[2].effects[1], Effect::Reverb { wet, room_size, .. } if wet == 0.5 && room_size == 0.6));
        assert_eq!(l.sends(), vec![0, 0, 3, 0]);
        assert_eq!(parse_bus_layout(&bus_layout_to_ron(&l)).unwrap(), l);
        assert_eq!(parse_bus_layout(&bus_layout_to_ron(&BusLayout::default())).unwrap(), BusLayout::default());
        assert!(parse_bus_layout("BusLayout(buses: [])").is_err());
        assert!(parse_bus_layout(r#"BusLayout(buses: [(name: "A"), (name: "A")])"#).is_err());
        assert!(parse_bus_layout(r#"BusLayout(buses: [(name: "A", effects: [Chorus()])])"#).is_err());
        assert!(parse_bus_layout(r#"BusLayout(buses: [(name: "A", effects: [Reverb(cutoff: 3)])])"#).is_err());
    }
}
