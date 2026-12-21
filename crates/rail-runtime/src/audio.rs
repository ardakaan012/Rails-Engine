//! Sound in a running scene: AudioSource nodes, `play_sound()`, the bus
//! layout, and the listener (the current camera; in 2D the middle of the
//! design screen). The mixer is shared (`Arc<Mutex<..>>`) so an output
//! device can pull sound from it on its own thread.

use rail_audio::{BusLayout, Mixer, PlayParams, Sound, Spatial, VoiceId};
use rail_math::{Mat4, Vec3};
use rail_scene::{current_camera, AudioSpace, MeshLibrary, NodeId, NodeKind, SceneTree};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The device rate used until an output device says otherwise.
pub const DEFAULT_RATE: u32 = 48000;

/// Where a placed one-shot is heard from: world point, unit size, max distance.
type Place = (Vec3, f32, f32);

pub struct SceneAudio {
    pub mixer: Arc<Mutex<Mixer>>,
    /// Decoded WAV files: handle → (file version, sound).
    clips: HashMap<u32, (u32, Arc<Sound>)>,
    /// What each AudioSource is playing.
    voices: Vec<(NodeId, VoiceId)>,
    /// Sources that have been auto-started (autoplay runs once per node).
    started: HashSet<NodeId>,
    /// Sound files that could not be decoded (reported once).
    bad: HashSet<(u32, u32)>,
    /// Messages for the game's log.
    pub log: Vec<String>,
    /// The game is paused: sources hold.
    paused: bool,
    /// One-shot sounds left at a world point (`play_at`): voice, place,
    /// unit size and max distance (3D) or None (heard flat).
    placed: Vec<(VoiceId, Option<Place>)>,
}

impl Default for SceneAudio {
    fn default() -> Self {
        SceneAudio::new(Arc::new(Mutex::new(Mixer::new(DEFAULT_RATE))))
    }
}

fn lock(m: &Mutex<Mixer>) -> std::sync::MutexGuard<'_, Mixer> {
    // A panic on the audio thread must not take the game down with it.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SceneAudio {
    pub fn new(mixer: Arc<Mutex<Mixer>>) -> SceneAudio {
        SceneAudio { mixer, clips: HashMap::new(), voices: Vec::new(), started: HashSet::new(), bad: HashSet::new(), log: Vec::new(), paused: false, placed: Vec::new() }
    }

    /// Read `default_bus_layout.rbus` (Master, Music, SFX without it).
    pub fn load_layout(&mut self, base: &Path) {
        let path = base.join(rail_scene::audio_bus::DEFAULT_BUS_LAYOUT);
        let layout = match std::fs::read_to_string(&path) {
            Ok(src) => match rail_scene::audio_bus::parse_bus_layout(&src) {
                Ok(l) => l,
                Err(e) => {
                    self.log.push(format!("{}: {e} (using Master, Music, SFX)", rail_scene::audio_bus::DEFAULT_BUS_LAYOUT));
                    BusLayout::default()
                }
            },
            Err(_) => BusLayout::default(),
        };
        lock(&self.mixer).set_layout(layout);
    }

    /// The scene was replaced: its sources stop (one-shot sounds go on).
    pub fn scene_changed(&mut self) {
        let mut m = lock(&self.mixer);
        for (_, v) in self.voices.drain(..) {
            m.stop(v);
        }
        self.started.clear();
    }

    /// A playable source for a sound file: WAV decoded once, OGG streamed.
    fn source(&mut self, lib: &MeshLibrary, h: u32) -> Option<Result<Arc<Sound>, Box<dyn rail_audio::Stream>>> {
        let (bytes, version) = lib.audio_data(h)?;
        if self.bad.contains(&(h, version)) {
            return None;
        }
        let path = lib.audio_path(h).unwrap_or("?").to_string();
        // Import settings (`<sound>.import`): applied to the decoded clip; an
        // OGG with settings is decoded whole instead of streamed.
        let imp = lib.audio_import(h);
        if bytes.starts_with(b"OggS") && imp.is_default() {
            return match rail_audio::vorbis::OggStream::new(bytes.clone()) {
                Ok(s) => Some(Err(Box::new(s))),
                Err(e) => {
                    self.log.push(format!("{path}: {e}"));
                    self.bad.insert((h, version));
                    None
                }
            };
        }
        if let Some((v, s)) = self.clips.get(&h) {
            if *v == version {
                return Some(Ok(s.clone()));
            }
        }
        match rail_audio::decode(bytes) {
            Ok(s) => {
                let s = Arc::new(imp.apply(s));
                self.clips.insert(h, (version, s.clone()));
                Some(Ok(s))
            }
            Err(e) => {
                self.log.push(format!("{path}: {e}"));
                self.bad.insert((h, version));
                None
            }
        }
    }

    /// play(from) on an AudioSource (restarts it if it is playing).
    pub fn play_node(&mut self, tree: &SceneTree, lib: &MeshLibrary, n: NodeId, from: f32) {
        let Some(NodeKind::AudioSource { stream, volume_db, pitch, looping, bus, .. }) = tree.get(n).map(|x| x.kind) else { return };
        self.stop_node(n);
        self.started.insert(n);
        let name = tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
        if stream == u32::MAX {
            self.log.push(format!("[{name}] play(): this AudioSource has no sound file"));
            return;
        }
        let Some(src) = self.source(lib, stream) else { return };
        let p = PlayParams { bus: bus.as_str().to_string(), volume_db, pitch, looping, spatial: Spatial::Flat { pan: 0.0 }, from };
        let mut m = lock(&self.mixer);
        let v = match src {
            Ok(clip) => m.play(clip, &p),
            Err(stream) => m.play_stream(stream, &p),
        };
        if self.paused {
            m.set_paused(v, true);
        }
        self.voices.push((n, v));
    }

    /// play_at(position) on an AudioSource: its sound once more, at a
    /// world point, with its current volume, pitch and bus; it does not stop
    /// what the node plays and stays where it started (a hit, a shell).
    pub fn play_node_at(&mut self, tree: &SceneTree, lib: &MeshLibrary, n: NodeId, at: Vec3) {
        let Some(NodeKind::AudioSource { stream, volume_db, pitch, bus, space, unit_size, max_distance, .. }) = tree.get(n).map(|x| x.kind) else { return };
        if stream == u32::MAX {
            let name = tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
            self.log.push(format!("[{name}] play_at(): this AudioSource has no sound file"));
            return;
        }
        let Some(src) = self.source(lib, stream) else { return };
        let place = (space == AudioSpace::ThreeD).then_some((at, unit_size, max_distance));
        let spatial = match place {
            Some((p, u, d)) => {
                let q = current_camera(tree).map(|c| c.view.transform_point(p)).unwrap_or(p);
                Spatial::At { pos: [q.x, q.y, q.z], unit_size: u, max_distance: d }
            }
            None => Spatial::Flat { pan: 0.0 },
        };
        let p = PlayParams { bus: bus.as_str().to_string(), volume_db, pitch, looping: false, spatial, from: 0.0 };
        let mut m = lock(&self.mixer);
        let v = match src {
            Ok(clip) => m.play(clip, &p),
            Err(stream) => m.play_stream(stream, &p),
        };
        if self.paused {
            m.set_paused(v, true);
        }
        self.placed.push((v, place));
    }

    pub fn stop_node(&mut self, n: NodeId) {
        let mut m = lock(&self.mixer);
        self.voices.retain(|(x, v)| {
            if *x == n {
                m.stop(*v);
                false
            } else {
                true
            }
        });
    }

    /// play_sound("res://path"): a one-shot sound on the SFX bus (Master
    /// if there is none).
    pub fn play_file(&mut self, lib: &mut MeshLibrary, path: &str) {
        let rel = path.trim_start_matches("res://");
        let h = match lib.audio(rel) {
            Ok(h) => h,
            Err(e) => {
                self.log.push(format!("play_sound(\"{path}\"): {e}"));
                return;
            }
        };
        let Some(src) = self.source(lib, h) else { return };
        let mut m = lock(&self.mixer);
        let bus = if m.layout().index("SFX").is_some() { "SFX" } else { "Master" };
        let p = PlayParams { bus: bus.into(), ..Default::default() };
        match src {
            Ok(clip) => m.play(clip, &p),
            Err(stream) => m.play_stream(stream, &p),
        };
    }

    pub fn set_bus_volume(&mut self, bus: &str, db: f32) {
        lock(&self.mixer).set_bus_volume(bus, db);
    }

    pub fn set_bus_mute(&mut self, bus: &str, on: bool) {
        lock(&self.mixer).set_bus_mute(bus, on);
    }

    /// Once a frame: autoplay new sources, follow node changes and
    /// positions, report sources that finished.
    /// Returns the sources that finished (for their `finished` signal).
    pub fn update(&mut self, tree: &SceneTree, lib: &MeshLibrary, paused: bool) -> Vec<NodeId> {
        // Autoplay (also for nodes added while the game runs).
        let auto: Vec<NodeId> = tree.iter().filter(|(id, x)| matches!(x.kind, NodeKind::AudioSource { autoplay: true, .. }) && !self.started.contains(id) && x.visible_in_tree()).map(|(id, _)| id).collect();
        for n in auto {
            self.play_node(tree, lib, n, 0.0);
        }
        // Where sound is heard from: camera space (x right) for 3D; the
        // middle of the 1280×720 design screen for 2D.
        let cam: Option<Mat4> = current_camera(tree).map(|c| c.view);
        let mut finished = Vec::new();
        let mut m = lock(&self.mixer);
        self.voices.retain(|(n, v)| {
            let kind = tree.get(*n).map(|x| x.kind);
            let Some(NodeKind::AudioSource { volume_db, pitch, bus, space, unit_size, max_distance, .. }) = kind else {
                m.stop(*v);
                return false;
            };
            if !m.is_playing(*v) {
                finished.push(*n);
                return false;
            }
            m.set_volume(*v, volume_db);
            m.set_pitch(*v, pitch);
            m.set_bus(*v, bus.as_str());
            m.set_paused(*v, paused);
            let p = tree.global(*n).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
            let pos = match space {
                AudioSpace::Flat => None,
                AudioSpace::TwoD => Some([p.x - 640.0, p.y - 360.0, 0.0]),
                AudioSpace::ThreeD => {
                    let q = cam.map(|c| c.transform_point(p)).unwrap_or(p);
                    Some([q.x, q.y, q.z])
                }
            };
            m.set_spatial(*v, pos.map(|pos| Spatial::At { pos, unit_size, max_distance }).unwrap_or(Spatial::Flat { pan: 0.0 }));
            true
        });
        // Placed one-shots: heard from where they started as the camera moves.
        self.placed.retain(|(v, place)| {
            if !m.is_playing(*v) {
                return false;
            }
            m.set_paused(*v, paused);
            if let Some((p, u, d)) = place {
                let q = cam.map(|c| c.transform_point(*p)).unwrap_or(*p);
                m.set_spatial(*v, Spatial::At { pos: [q.x, q.y, q.z], unit_size: *u, max_distance: *d });
            }
            true
        });
        m.set_listener([0.0; 3], [1.0, 0.0, 0.0]);
        self.paused = paused;
        finished
    }

    /// Sources playing now.
    pub fn playing(&self) -> Vec<NodeId> {
        self.voices.iter().map(|v| v.0).collect()
    }

    /// The buses (name, volume dB, muted).
    pub fn buses(&self) -> Vec<(String, f32, bool)> {
        lock(&self.mixer).layout().buses.iter().map(|b| (b.name.clone(), b.volume_db, b.mute)).collect()
    }
}
