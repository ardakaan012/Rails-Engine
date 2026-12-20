//! AnimatedSprite2D: named animations over a sprite sheet's frames, kept in
//! a `.rframes` file (`SpriteFrames`), played by the node's `SpritePlayback`.
//!
//! ```text
//! SpriteFrames(animations: [
//!     (name: "walk", frames: [0, 1, 2, 3], fps: 8, loop: true),
//!     (name: "jump", frames: [4, 5], fps: 6, loop: false),
//! ])
//! ```

use rail_assets::Value;
use crate::tree::{Name, NodeId, NodeKind, SceneTree};
use std::sync::Arc;

/// One animation: frames of the node's sprite sheet, shown at `fps`.
#[derive(Clone, Debug, PartialEq)]
pub struct SpriteAnim {
    pub name: String,
    pub frames: Vec<u16>,
    pub fps: f32,
    pub looping: bool,
}

impl SpriteAnim {
    pub fn new(name: &str, frames: Vec<u16>, fps: f32, looping: bool) -> Self {
        Self { name: name.into(), frames, fps, looping }
    }
}

/// The animations of an AnimatedSprite2D (a `.rframes` file).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpriteFrames {
    pub anims: Vec<SpriteAnim>,
}

/// Most animations a file can hold (an index fits the playback's byte).
pub const MAX_SPRITE_ANIMS: usize = 64;

impl SpriteFrames {
    pub fn find(&self, name: &str) -> Option<usize> {
        self.anims.iter().position(|a| a.name == name)
    }

    pub fn parse(text: &str) -> Result<SpriteFrames, String> {
        let v = rail_assets::parse_ron(text).map_err(|e| e.to_string())?;
        if v.name() != Some("SpriteFrames") {
            return Err("expected SpriteFrames(animations: [...])".into());
        }
        let mut out = SpriteFrames::default();
        let Some(list) = v.get("animations") else { return Ok(out) };
        let Value::List(items) = list else { return Err("animations must be a list".into()) };
        for it in items {
            let name = it.get("name").and_then(|n| n.as_str()).ok_or("an animation needs a name")?.trim().to_string();
            if name.is_empty() {
                return Err("an animation's name is empty".into());
            }
            if out.find(&name).is_some() {
                return Err(format!("two animations are called '{name}'"));
            }
            let frames = match it.get("frames") {
                Some(Value::List(fs)) => fs.iter().map(|f| f.as_f64().map(|x| x.clamp(0.0, 65535.0) as u16).ok_or_else(|| format!("'{name}': frames must be numbers"))).collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
                Some(_) => return Err(format!("'{name}': frames must be a list like [0, 1, 2]")),
            };
            let fps = it.get("fps").and_then(|f| f.as_f64()).unwrap_or(5.0).clamp(0.0, 240.0) as f32;
            let looping = !matches!(it.get("loop"), Some(Value::Bool(false)));
            out.anims.push(SpriteAnim { name, frames, fps, looping });
        }
        if out.anims.len() > MAX_SPRITE_ANIMS {
            return Err(format!("at most {MAX_SPRITE_ANIMS} animations"));
        }
        Ok(out)
    }

    pub fn to_ron(&self) -> String {
        let list = self
            .anims
            .iter()
            .map(|a| {
                Value::Struct(
                    None,
                    vec![
                        ("name".into(), Value::str(&a.name)),
                        ("frames".into(), Value::List(a.frames.iter().map(|f| Value::num(*f)).collect())),
                        ("fps".into(), Value::num(a.fps)),
                        ("loop".into(), Value::Bool(a.looping)),
                    ],
                )
            })
            .collect();
        rail_assets::to_ron(&Value::st("SpriteFrames", vec![("animations", Value::List(list))]))
    }
}

/// Frames written by hand ("0-3, 6, 8-7"): ranges count up or down.
pub fn parse_frame_list(text: &str) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let num = |s: &str| s.trim().parse::<u16>().map_err(|_| format!("'{s}' is not a frame number"));
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (num(a)?, num(b)?);
                if a <= b {
                    out.extend(a..=b);
                } else {
                    out.extend((b..=a).rev());
                }
            }
            None => out.push(num(part)?),
        }
        if out.len() > 4096 {
            return Err("too many frames".into());
        }
    }
    Ok(out)
}

/// The frame list written back short ("0-3, 6").
pub fn format_frame_list(frames: &[u16]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let mut j = i;
        while j + 1 < frames.len() && frames[j + 1] == frames[j].wrapping_add(1) {
            j += 1;
        }
        if j >= i + 2 {
            parts.push(format!("{}-{}", frames[i], frames[j]));
        } else {
            for f in &frames[i..=j] {
                parts.push(f.to_string());
            }
        }
        i = j + 1;
    }
    parts.join(", ")
}

/// A `.rframes` file loaded by the library; u32::MAX = none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteFramesHandle(pub u32);

impl Default for SpriteFramesHandle {
    fn default() -> Self {
        SpriteFramesHandle(u32::MAX)
    }
}

/// An AnimatedSprite2D's playback: what plays, how fast, and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpritePlayback {
    /// Played when the scene starts ("" = nothing).
    pub autoplay: Name,
    /// 1 = the animations' own speed.
    pub speed: f32,
    /// The animation (index in the file), NONE when none was chosen.
    pub current: u8,
    pub playing: bool,
    /// Autoplay was looked at (once per node).
    pub started: bool,
    /// Index in the animation's frame list.
    pub step: u16,
    /// Fraction of a frame shown so far.
    pub time: f32,
}

impl SpritePlayback {
    pub const NONE: u8 = u8::MAX;
    pub const DEFAULT: SpritePlayback = SpritePlayback { autoplay: Name::EMPTY, speed: 1.0, current: Self::NONE, playing: false, started: false, step: 0, time: 0.0 };

    /// The stored settings only (what a scene file keeps).
    pub fn reset(self) -> SpritePlayback {
        SpritePlayback { autoplay: self.autoplay, speed: self.speed, ..Self::DEFAULT }
    }
}

impl Default for SpritePlayback {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What happened to a playing animation this step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpriteEvent {
    /// A one-shot animation reached its last frame.
    Finished,
    /// A looping animation started over.
    Looped,
}

/// Start `name` ("" = the current animation, else autoplay, else the first)
/// on a playback. Playing it again while it plays keeps its place.
pub fn play(playback: &mut SpritePlayback, frames: &SpriteFrames, name: &str) -> Result<(), String> {
    let idx = if name.is_empty() {
        if playback.current != SpritePlayback::NONE && (playback.current as usize) < frames.anims.len() {
            playback.current as usize
        } else {
            frames.find(playback.autoplay.as_str()).or(if frames.anims.is_empty() { None } else { Some(0) }).ok_or("this AnimatedSprite2D has no animations")?
        }
    } else {
        frames.find(name).ok_or_else(|| {
            let names: Vec<&str> = frames.anims.iter().map(|a| a.name.as_str()).collect();
            format!("no animation '{name}' (there are: {})", names.join(", "))
        })?
    };
    let anim = &frames.anims[idx];
    let ended = !anim.looping && playback.step as usize + 1 >= anim.frames.len() && !playback.playing;
    if idx != playback.current as usize || ended {
        playback.step = 0;
        playback.time = 0.0;
    }
    playback.current = idx as u8;
    playback.playing = true;
    playback.started = true;
    Ok(())
}

/// The sheet frame a playback shows (None: nothing chosen yet).
pub fn shown_frame(playback: &SpritePlayback, frames: &SpriteFrames) -> Option<u16> {
    let a = frames.anims.get(playback.current as usize)?;
    a.frames.get((playback.step as usize).min(a.frames.len().saturating_sub(1))).copied()
}

/// Advance one playback by `dt` seconds; returns an event when one happened.
pub fn advance(playback: &mut SpritePlayback, frames: &SpriteFrames, dt: f32) -> Option<SpriteEvent> {
    if !playback.started {
        playback.started = true;
        let auto = playback.autoplay;
        if !auto.as_str().is_empty() {
            let _ = play(playback, frames, auto.as_str());
        }
    }
    if !playback.playing {
        return None;
    }
    let anim = frames.anims.get(playback.current as usize)?;
    let len = anim.frames.len();
    if len == 0 {
        return None;
    }
    playback.time += dt * anim.fps * playback.speed.max(0.0);
    let mut event = None;
    while playback.time >= 1.0 {
        playback.time -= 1.0;
        if playback.step as usize + 1 < len {
            playback.step += 1;
        } else if anim.looping {
            playback.step = 0;
            event = Some(SpriteEvent::Looped);
        } else {
            playback.playing = false;
            playback.time = 0.0;
            return Some(SpriteEvent::Finished);
        }
    }
    event
}

/// Advance every AnimatedSprite2D in the tree and show its frame. `frames`
/// is indexed by the nodes' SpriteFramesHandle; events go to `events`
/// (cleared first; reused, no allocation once grown).
pub fn step_sprite_anims(tree: &mut SceneTree, frames: &[Arc<SpriteFrames>], dt: f32, events: &mut Vec<(NodeId, SpriteEvent)>) {
    events.clear();
    for i in 0..tree.ordered().len() {
        let id = tree.ordered()[i];
        let Some(node) = tree.get_mut(id) else { continue };
        let NodeKind::AnimatedSprite2D { sheet, frames: h, playback, .. } = &mut node.kind else { continue };
        let Some(f) = frames.get(h.0 as usize) else { continue };
        if let Some(e) = advance(playback, f, dt) {
            events.push((id, e));
        }
        if let Some(fr) = shown_frame(playback, f) {
            sheet.frame = fr.min(sheet.frames() - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> SpriteFrames {
        SpriteFrames { anims: vec![SpriteAnim::new("walk", vec![0, 1, 2, 3], 10.0, true), SpriteAnim::new("jump", vec![4, 5], 4.0, false)] }
    }

    #[test]
    fn files_round_trip_and_reject_mistakes() {
        let f = frames();
        let back = SpriteFrames::parse(&f.to_ron()).unwrap();
        assert_eq!(back, f);
        assert!(SpriteFrames::parse("SpriteFrames(animations: [(name: \"a\"), (name: \"a\")])").is_err());
        assert!(SpriteFrames::parse("Scene()").is_err());
        let d = SpriteFrames::parse("SpriteFrames(animations: [(name: \"idle\", frames: [2])])").unwrap();
        assert!(d.anims[0].looping && d.anims[0].fps == 5.0, "loop and 5 fps by default");
        assert_eq!(parse_frame_list("0-3, 6, 9-7").unwrap(), vec![0, 1, 2, 3, 6, 9, 8, 7]);
        assert_eq!(format_frame_list(&[0, 1, 2, 3, 6, 9, 8, 7]), "0-3, 6, 9, 8, 7");
        assert_eq!(format_frame_list(&[4, 5]), "4, 5");
        assert!(parse_frame_list("1, x").is_err());
    }

    #[test]
    fn playback_loops_finishes_and_autoplays() {
        let f = frames();
        let mut p = SpritePlayback { autoplay: Name::new("walk"), ..SpritePlayback::DEFAULT };
        assert_eq!(advance(&mut p, &f, 0.0), None);
        assert!(p.playing && p.current == 0, "autoplay starts it");
        assert_eq!(shown_frame(&p, &f), Some(0));
        advance(&mut p, &f, 0.25);
        assert_eq!(shown_frame(&p, &f), Some(2));
        assert_eq!(advance(&mut p, &f, 0.2), Some(SpriteEvent::Looped));
        assert_eq!(shown_frame(&p, &f), Some(0));
        play(&mut p, &f, "jump").unwrap();
        assert_eq!(shown_frame(&p, &f), Some(4));
        assert_eq!(advance(&mut p, &f, 0.3), None);
        assert_eq!(shown_frame(&p, &f), Some(5));
        assert_eq!(advance(&mut p, &f, 0.3), Some(SpriteEvent::Finished));
        assert!(!p.playing);
        assert_eq!(shown_frame(&p, &f), Some(5), "stays on the last frame");
        play(&mut p, &f, "").unwrap();
        assert_eq!(shown_frame(&p, &f), Some(4), "playing a finished one-shot again starts over");
        p.speed = 2.0;
        advance(&mut p, &f, 0.13);
        assert_eq!(shown_frame(&p, &f), Some(5), "speed 2");
        assert!(play(&mut p, &f, "run").unwrap_err().contains("walk, jump"));
    }
}
