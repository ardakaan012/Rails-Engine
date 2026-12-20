//! The animation timeline's logic: an `.ranim` clip being edited (tracks,
//! keys, events, length, loop), its own undo, snapping, the playhead, and a
//! live preview of the clip on the scene (nodes only; bones show in the
//! running game).

use crate::scene::EditScene;
use rail_math::{Quat, Vec3, Vec4};
use rail_render::{Clip, ClipEvent, Interp, Track, TrackProp};
use rail_scene::animation::{clip_to_ron, parse_clip};
use rail_scene::{NodeId, NodeKind};
use std::path::Path;

/// One clip open in the timeline.
pub struct AnimEdit {
    /// Project-relative `.ranim` path.
    pub rel: String,
    pub clip: Clip,
    saved: Clip,
    undo: Vec<Clip>,
    redo: Vec<Clip>,
    /// Playhead, seconds.
    pub time: f32,
    pub playing: bool,
    /// Selected keys: (track, key).
    pub selected: Vec<(usize, usize)>,
    pub selected_event: Option<usize>,
    /// Time grid for snapping (0 = off).
    pub snap: f32,
}

/// Values a property shows in the timeline: rotations as Euler degrees.
pub fn components(prop: TrackProp) -> &'static [&'static str] {
    match prop {
        TrackProp::Position | TrackProp::Rotation | TrackProp::Scale => &["x", "y", "z"],
        TrackProp::Color => &["r", "g", "b"],
        TrackProp::Visible => &["on"],
        TrackProp::Intensity => &["value"],
    }
}

/// A key's value as the timeline shows it (rotation: YXZ degrees).
pub fn display(prop: TrackProp, v: Vec4) -> [f32; 3] {
    match prop {
        TrackProp::Rotation => {
            let d = crate::euler::to_degrees(crate::euler::to_euler(Quat::new(v.x, v.y, v.z, v.w)));
            [d.x, d.y, d.z]
        }
        _ => [v.x, v.y, v.z],
    }
}

/// Back from what the timeline shows.
pub fn from_display(prop: TrackProp, d: [f32; 3]) -> Vec4 {
    match prop {
        TrackProp::Rotation => {
            let q = crate::euler::from_euler(Vec3::new(d[0], d[1], d[2]) * (std::f32::consts::PI / 180.0));
            Vec4::new(q.x, q.y, q.z, q.w)
        }
        TrackProp::Visible => Vec4::new(if d[0] > 0.5 { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0),
        TrackProp::Intensity => Vec4::new(d[0], 0.0, 0.0, 0.0),
        _ => Vec4::new(d[0], d[1], d[2], 0.0),
    }
}

/// Which properties make sense for a node.
pub fn props_for(kind: &NodeKind) -> Vec<TrackProp> {
    let mut v = vec![TrackProp::Position, TrackProp::Rotation, TrackProp::Scale, TrackProp::Visible];
    match kind {
        NodeKind::MeshInstance { .. } | NodeKind::Sprite2D { .. } | NodeKind::AnimatedSprite2D { .. } => v.push(TrackProp::Color),
        NodeKind::Light { .. } => {
            v.push(TrackProp::Color);
            v.push(TrackProp::Intensity);
        }
        _ => {}
    }
    v
}

/// Path of `node` as seen from `root` (`.` = root itself), for tracks.
/// Only `root` and nodes under it have one.
pub fn target_path(scene: &EditScene, root: NodeId, node: NodeId) -> Option<String> {
    if node == root {
        return Some(".".into());
    }
    let mut parts = Vec::new();
    let mut cur = node;
    while cur != root {
        parts.push(scene.name_of(cur).to_string());
        cur = scene.parent_of(cur)?;
    }
    parts.reverse();
    Some(parts.join("/"))
}

/// The node a track path points at.
pub fn resolve(scene: &EditScene, root: NodeId, path: &str) -> Option<NodeId> {
    let node_path = path.split(':').next().unwrap_or(path);
    scene.tree.get_node(root, if node_path.is_empty() { "." } else { node_path })
}

/// The node's current value of a property (what a new key takes).
pub fn current_value(scene: &EditScene, node: NodeId, prop: TrackProp) -> Option<Vec4> {
    let n = scene.tree.get(node)?;
    let t = n.local();
    Some(match prop {
        TrackProp::Position => Vec4::new(t.pos.x, t.pos.y, t.pos.z, 0.0),
        TrackProp::Rotation => Vec4::new(t.rot.x, t.rot.y, t.rot.z, t.rot.w),
        TrackProp::Scale => Vec4::new(t.scale.x, t.scale.y, t.scale.z, 0.0),
        TrackProp::Visible => Vec4::new(if n.visible { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0),
        TrackProp::Color => match n.kind {
            NodeKind::MeshInstance { tint: c, .. } | NodeKind::Sprite2D { color: c, .. } | NodeKind::AnimatedSprite2D { color: c, .. } | NodeKind::Light { color: c, .. } => Vec4::new(c.x, c.y, c.z, 0.0),
            _ => return None,
        },
        TrackProp::Intensity => match n.kind {
            NodeKind::Light { intensity, .. } => Vec4::new(intensity, 0.0, 0.0, 0.0),
            _ => return None,
        },
    })
}

impl AnimEdit {
    pub fn open(base: &Path, rel: &str) -> Result<AnimEdit, String> {
        let src = std::fs::read_to_string(base.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let stem = Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let clip = parse_clip(&src, &stem).map_err(|e| format!("{rel}: {e}"))?;
        Ok(AnimEdit { rel: rel.to_string(), saved: clip.clone(), clip, undo: Vec::new(), redo: Vec::new(), time: 0.0, playing: false, selected: Vec::new(), selected_event: None, snap: 0.05 })
    }

    pub fn dirty(&self) -> bool {
        self.clip != self.saved
    }

    pub fn save(&mut self, base: &Path) -> Result<(), String> {
        std::fs::write(base.join(&self.rel), clip_to_ron(&self.clip)).map_err(|e| format!("{}: {e}", self.rel))?;
        self.saved = self.clip.clone();
        Ok(())
    }

    /// Back to the file's values.
    pub fn revert(&mut self) {
        self.checkpoint();
        self.clip = self.saved.clone();
        self.clear_selection();
    }

    /// Remember the clip before a change (call once per change or drag).
    pub fn checkpoint(&mut self) {
        self.undo.push(self.clip.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(c) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.clip, c));
        self.clear_selection();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(c) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.clip, c));
        self.clear_selection();
        true
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.selected_event = None;
    }

    /// `t` on the snap grid (unless snapping is off), never below 0.
    pub fn snap_time(&self, t: f32) -> f32 {
        let t = t.max(0.0);
        if self.snap > 0.0 {
            (t / self.snap).round() * self.snap
        } else {
            t
        }
    }

    pub fn set_length(&mut self, len: f32) {
        self.clip.length = len.max(0.01);
        self.time = self.time.min(self.clip.length);
    }

    /// Advance the playhead while playing (loops or stops at the end).
    pub fn step(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        let len = self.clip.length.max(0.01);
        self.time += dt;
        if self.time >= len {
            if self.clip.looping {
                self.time %= len;
            } else {
                self.time = len;
                self.playing = false;
            }
        }
    }

    /// Add a track (or return the one already there).
    pub fn add_track(&mut self, target: &str, prop: TrackProp) -> usize {
        if let Some(i) = self.clip.tracks.iter().position(|t| t.target == target && t.prop == prop) {
            return i;
        }
        self.checkpoint();
        self.clip.tracks.push(Track { target: target.to_string(), prop, interp: Interp::Linear, times: Vec::new(), values: Vec::new() });
        self.clip.tracks.len() - 1
    }

    pub fn remove_track(&mut self, i: usize) {
        if i < self.clip.tracks.len() {
            self.checkpoint();
            self.clip.tracks.remove(i);
            self.clear_selection();
        }
    }

    pub fn set_interp(&mut self, i: usize, interp: Interp) {
        if self.clip.tracks.get(i).is_some_and(|t| t.interp != interp) {
            self.checkpoint();
            self.clip.tracks[i].interp = interp;
        }
    }

    /// Put a key on track `i` at `time` (replacing one at the same time).
    /// Returns its index. The clip grows if the key is past its end.
    pub fn insert_key(&mut self, i: usize, time: f32, value: Vec4) -> Option<usize> {
        self.checkpoint();
        let t = self.clip.tracks.get_mut(i)?;
        let time = time.max(0.0);
        let k = match t.times.iter().position(|&x| (x - time).abs() < 1e-4) {
            Some(k) => {
                t.values[k] = value;
                k
            }
            None => {
                let k = t.times.partition_point(|&x| x < time);
                t.times.insert(k, time);
                t.values.insert(k, value);
                k
            }
        };
        if time > self.clip.length {
            self.clip.length = time;
        }
        self.selected = vec![(i, k)];
        Some(k)
    }

    /// Change one key's value (no checkpoint: call `checkpoint` first).
    pub fn set_value(&mut self, i: usize, k: usize, value: Vec4) {
        if let Some(v) = self.clip.tracks.get_mut(i).and_then(|t| t.values.get_mut(k)) {
            *v = value;
        }
    }

    pub fn delete_selected(&mut self) {
        if self.selected.is_empty() && self.selected_event.is_none() {
            return;
        }
        self.checkpoint();
        let mut sel = std::mem::take(&mut self.selected);
        sel.sort();
        for &(i, k) in sel.iter().rev() {
            if let Some(t) = self.clip.tracks.get_mut(i) {
                if k < t.times.len() {
                    t.times.remove(k);
                    t.values.remove(k);
                }
            }
        }
        if let Some(e) = self.selected_event.take() {
            if e < self.clip.events.len() {
                self.clip.events.remove(e);
            }
        }
    }

    /// Move the selected keys (and event) by `dt` seconds (no checkpoint:
    /// call `checkpoint` when the drag starts). Keys stay sorted and keep
    /// their selection.
    pub fn move_selected(&mut self, dt: f32) {
        let tracks: Vec<usize> = {
            let mut v: Vec<usize> = self.selected.iter().map(|s| s.0).collect();
            v.sort();
            v.dedup();
            v
        };
        let mut new_sel = Vec::new();
        for i in tracks {
            let Some(t) = self.clip.tracks.get_mut(i) else { continue };
            let mut keys: Vec<(f32, Vec4, bool)> = t.times.iter().zip(&t.values).enumerate().map(|(k, (&tm, &v))| (tm, v, self.selected.contains(&(i, k)))).collect();
            for key in keys.iter_mut().filter(|k| k.2) {
                key.0 = (key.0 + dt).max(0.0);
            }
            keys.sort_by(|a, b| a.0.total_cmp(&b.0));
            t.times = keys.iter().map(|k| k.0).collect();
            t.values = keys.iter().map(|k| k.1).collect();
            new_sel.extend(keys.iter().enumerate().filter(|(_, k)| k.2).map(|(k, _)| (i, k)));
        }
        self.selected = new_sel;
        if let Some(e) = self.selected_event {
            if let Some(ev) = self.clip.events.get_mut(e) {
                ev.time = (ev.time + dt).max(0.0);
            }
            self.sort_events();
        }
        let last = self.clip.tracks.iter().filter_map(|t| t.times.last().copied()).chain(self.clip.events.iter().map(|e| e.time)).fold(0.0, f32::max);
        if last > self.clip.length {
            self.clip.length = last;
        }
    }

    /// Put the selected keys exactly on the snap grid.
    pub fn snap_selected(&mut self) {
        let snap = self.snap;
        if snap <= 0.0 {
            return;
        }
        let mut moved = Vec::new();
        for &(i, k) in &self.selected {
            if let Some(t) = self.clip.tracks.get(i).and_then(|t| t.times.get(k)) {
                moved.push((i, k, (t / snap).round() * snap - t));
            }
        }
        for (i, k, d) in moved {
            if let Some(t) = self.clip.tracks.get_mut(i).and_then(|t| t.times.get_mut(k)) {
                *t = (*t + d).max(0.0);
            }
        }
    }

    fn sort_events(&mut self) {
        let sel = self.selected_event.and_then(|e| self.clip.events.get(e).cloned());
        self.clip.events.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.selected_event = sel.and_then(|s| self.clip.events.iter().position(|e| *e == s));
    }

    pub fn add_event(&mut self, time: f32, target: &str, method: &str) -> usize {
        self.checkpoint();
        self.clip.events.push(ClipEvent { time: time.max(0.0), target: target.to_string(), method: method.to_string() });
        self.selected_event = Some(self.clip.events.len() - 1);
        self.sort_events();
        self.selected_event.unwrap_or(0)
    }

    /// Change an event (no checkpoint).
    pub fn set_event(&mut self, e: usize, target: &str, method: &str) {
        if let Some(ev) = self.clip.events.get_mut(e) {
            ev.target = target.to_string();
            ev.method = method.to_string();
        }
    }

    /// Track values at the playhead, resolved to nodes from `root` (bones skipped).
    pub fn values_at(&self, scene: &EditScene, root: NodeId) -> Vec<(NodeId, TrackProp, Vec4)> {
        self.clip
            .tracks
            .iter()
            .filter(|t| !t.target.contains(':'))
            .filter_map(|t| Some((resolve(scene, root, &t.target)?, t.prop, t.sample(self.time)?)))
            .collect()
    }

    /// Show the clip at the playhead on the scene (bones of skinned
    /// meshes too).
    pub fn preview(&self, scene: &mut EditScene, root: NodeId) {
        scene.preview_clip(root, &self.clip, self.time);
    }

    /// Points of one value of a track over `0..length` (`n` samples) as
    /// (time, value), for the curve view.
    pub fn curve(&self, i: usize, comp: usize, n: usize) -> Vec<(f32, f32)> {
        let Some(t) = self.clip.tracks.get(i) else { return Vec::new() };
        let len = self.clip.length.max(0.01);
        (0..=n.max(1))
            .filter_map(|s| {
                let time = len * s as f32 / n.max(1) as f32;
                Some((time, display(t.prop, t.sample(time)?)[comp.min(2)]))
            })
            .collect()
    }

    /// Lowest and highest value of the shown curves of a track.
    pub fn curve_range(&self, i: usize) -> (f32, f32) {
        let Some(t) = self.clip.tracks.get(i) else { return (0.0, 1.0) };
        let n = components(t.prop).len();
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for c in 0..n {
            for (_, v) in self.curve(i, c, 64) {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if lo > hi {
            return (0.0, 1.0);
        }
        if hi - lo < 1e-3 {
            return (lo - 1.0, hi + 1.0);
        }
        let pad = (hi - lo) * 0.1;
        (lo - pad, hi + pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::{Primitive, SceneTemplate};

    fn setup() -> (std::path::PathBuf, EditScene, NodeId, NodeId) {
        let dir = std::env::temp_dir().join(format!("rail-timeline-{}-{}", std::process::id(), rand_tag()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        (dir, s, root, cube)
    }

    fn rand_tag() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0)
    }

    #[test]
    fn keys_tracks_events_and_undo() {
        let (dir, mut s, root, cube) = setup();
        let rel = s.create_animation("open").unwrap();
        let mut a = AnimEdit::open(&dir, &rel).unwrap();
        let path = target_path(&s, root, cube).unwrap();
        assert_eq!(path, s.name_of(cube));
        assert_eq!(target_path(&s, root, root).as_deref(), Some("."));
        let tr = a.add_track(&path, TrackProp::Position);
        assert_eq!(a.add_track(&path, TrackProp::Position), tr, "no duplicates");
        let start = current_value(&s, cube, TrackProp::Position).unwrap();
        a.insert_key(tr, 0.0, start);
        a.insert_key(tr, 2.0, Vec4::new(0.0, 4.0, 0.0, 0.0));
        assert_eq!(a.clip.length, 2.0, "grew to the last key");
        a.insert_key(tr, 1.0, Vec4::new(0.0, 1.0, 0.0, 0.0));
        assert_eq!(a.clip.tracks[tr].times, vec![0.0, 1.0, 2.0]);
        assert_eq!(a.selected, vec![(tr, 1)]);
        // Drag the middle key past the last one: order and selection follow.
        a.checkpoint();
        a.move_selected(1.5);
        assert_eq!(a.clip.tracks[tr].times, vec![0.0, 2.0, 2.5]);
        assert_eq!(a.selected, vec![(tr, 2)]);
        assert_eq!(a.clip.length, 2.5);
        a.snap = 1.0;
        a.snap_selected();
        assert_eq!(a.clip.tracks[tr].times[2], 3.0);
        assert!(a.undo());
        assert_eq!(a.clip.tracks[tr].times, vec![0.0, 1.0, 2.0], "undo the drag");
        assert!(a.redo());
        a.selected = vec![(tr, 0)];
        a.delete_selected();
        assert_eq!(a.clip.tracks[tr].times.len(), 2);
        // Events stay sorted; the selection follows.
        a.add_event(1.5, ".", "late");
        let e = a.add_event(0.5, ".", "early");
        assert_eq!((e, a.clip.events[0].method.as_str()), (0, "early"));
        a.selected.clear();
        a.selected_event = Some(0);
        a.move_selected(2.0);
        assert_eq!(a.clip.events.iter().map(|e| e.method.as_str()).collect::<Vec<_>>(), ["late", "early"]);
        assert_eq!(a.selected_event, Some(1));
        // Save and reopen.
        assert!(a.dirty());
        a.save(&dir).unwrap();
        assert!(!a.dirty());
        let b = AnimEdit::open(&dir, &rel).unwrap();
        assert_eq!(b.clip.tracks[0].times, a.clip.tracks[0].times);
        assert_eq!(b.clip.events.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_shows_the_clip_but_saves_and_edits_the_real_scene() {
        let (dir, mut s, root, cube) = setup();
        let rel = s.create_animation("lift").unwrap();
        let mut a = AnimEdit::open(&dir, &rel).unwrap();
        let path = target_path(&s, root, cube).unwrap();
        let tr = a.add_track(&path, TrackProp::Position);
        a.insert_key(tr, 0.0, Vec4::ZERO);
        a.insert_key(tr, 1.0, Vec4::new(0.0, 10.0, 0.0, 0.0));
        let vis = a.add_track(&path, TrackProp::Visible);
        a.insert_key(vis, 0.0, Vec4::new(1.0, 0.0, 0.0, 0.0));
        a.insert_key(vis, 0.5, Vec4::ZERO);
        a.time = 0.75;
        let rev = s.revision;
        a.preview(&mut s, root);
        assert!(s.revision > rev && s.previewing());
        assert!((s.local(cube).pos.y - 7.5).abs() < 1e-4);
        assert!(!s.tree.get(cube).unwrap().visible);
        // The file and the undo history see the real values.
        let text = s.to_ron();
        assert!(!text.contains("7.5"), "{text}");
        assert!(s.tree.get(cube).is_some_and(|n| !n.visible), "still previewing after saving");
        a.end_and_check(&mut s, cube);
        // Editing the scene ends the preview first.
        a.preview(&mut s, root);
        let mut t = s.local(cube);
        t.pos.x = 3.0;
        s.set_local(cube, t, 9);
        assert!(!s.previewing());
        assert_eq!(s.local(cube).pos, Vec3::new(3.0, 7.5, 0.0), "the edit applies on top of what was shown");
        // Playback loops or stops.
        a.playing = true;
        a.step(0.5);
        assert!(!a.playing && a.time == 1.0);
        a.clip.looping = true;
        a.playing = true;
        a.step(0.25);
        assert!((a.time - 0.25).abs() < 1e-5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    impl AnimEdit {
        fn end_and_check(&self, s: &mut EditScene, cube: NodeId) {
            s.end_preview();
            assert!(!s.previewing());
            assert_eq!(s.local(cube).pos, Vec3::ZERO);
            assert!(s.tree.get(cube).unwrap().visible);
        }
    }

    #[test]
    fn values_show_as_degrees_and_curves() {
        let q = crate::euler::from_euler(Vec3::new(0.0, 90.0f32.to_radians(), 0.0));
        let d = display(TrackProp::Rotation, Vec4::new(q.x, q.y, q.z, q.w));
        assert!((d[1] - 90.0).abs() < 1e-3, "{d:?}");
        let back = from_display(TrackProp::Rotation, d);
        assert!(Quat::new(back.x, back.y, back.z, back.w).dot(q).abs() > 0.9999);
        assert_eq!(from_display(TrackProp::Visible, [0.7, 0.0, 0.0]).x, 1.0);
        assert_eq!(components(TrackProp::Color), ["r", "g", "b"]);
        assert!(props_for(&NodeKind::Light { color: Vec3::ONE, intensity: 1.0, range: 0.0, shadow: false }).contains(&TrackProp::Intensity));
        let mut a = AnimEdit { rel: String::new(), clip: Clip { length: 2.0, ..Default::default() }, saved: Clip::default(), undo: Vec::new(), redo: Vec::new(), time: 0.0, playing: false, selected: Vec::new(), selected_event: None, snap: 0.0 };
        let tr = a.add_track("x", TrackProp::Position);
        a.insert_key(tr, 0.0, Vec4::ZERO);
        a.insert_key(tr, 2.0, Vec4::new(4.0, 0.0, 0.0, 0.0));
        let c = a.curve(tr, 0, 4);
        assert_eq!(c.len(), 5);
        assert_eq!(c[2], (1.0, 2.0));
        let (lo, hi) = a.curve_range(tr);
        assert!(lo < 0.0 && hi > 4.0);
        assert_eq!(a.snap_time(-3.0), 0.0);
    }
}
