//! Audio in the editor: AudioSource nodes (their sound file), the bus
//! layout of the project (`default_bus_layout.rbus`, edited in the Audio
//! tab) and previewing sounds.

use crate::scene::EditScene;
use rail_audio::{BusDef, BusLayout, Effect, Mixer, PlayParams, VoiceId};
use rail_scene::audio_bus::{bus_layout_to_ron, parse_bus_layout, DEFAULT_BUS_LAYOUT};
use rail_scene::{NodeId, NodeKind};
use std::path::Path;
use std::sync::{Arc, Mutex};

impl EditScene {
    /// The sound file of an AudioSource.
    pub fn audio_path_of(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::AudioSource { stream, .. } => self.lib.audio_path(stream).map(str::to_string),
            _ => None,
        }
    }

    /// Give an AudioSource a sound file (.wav, .ogg), or none.
    pub fn set_audio_stream(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::AudioSource { space, volume_db, pitch, autoplay, looping, bus, unit_size, max_distance, .. }) = self.kind_of(id) else {
            return Err("not an AudioSource".into());
        };
        let stream = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.audio(p)?,
            None => u32::MAX,
        };
        self.set_kind(id, NodeKind::AudioSource { stream, space, volume_db, pitch, autoplay, looping, bus, unit_size, max_distance }, key);
        Ok(())
    }

    /// The project's buses (from `default_bus_layout.rbus`; Master, Music,
    /// SFX without it).
    pub fn bus_names(&self) -> Vec<String> {
        let layout = std::fs::read_to_string(self.base.join(rail_scene::audio_bus::DEFAULT_BUS_LAYOUT))
            .ok()
            .and_then(|s| rail_scene::audio_bus::parse_bus_layout(&s).ok())
            .unwrap_or_default();
        layout.buses.into_iter().map(|b| b.name).collect()
    }
}

/// The project's bus layout as the Audio tab edits it.
pub struct BusDoc {
    pub layout: BusLayout,
    saved: BusLayout,
    /// The file could not be read (the layout shown is the default).
    pub problem: Option<String>,
    /// Bumped on every change (the running game's mixer follows it).
    pub revision: u64,
}

impl BusDoc {
    /// Read `default_bus_layout.rbus` (the default layout without it).
    pub fn load(base: &Path) -> BusDoc {
        let (layout, problem) = match std::fs::read_to_string(base.join(DEFAULT_BUS_LAYOUT)) {
            Ok(src) => match parse_bus_layout(&src) {
                Ok(l) => (l, None),
                Err(e) => (BusLayout::default(), Some(format!("{DEFAULT_BUS_LAYOUT}: {e}"))),
            },
            Err(_) => (BusLayout::default(), None),
        };
        BusDoc { saved: layout.clone(), layout, problem, revision: 1 }
    }

    pub fn dirty(&self) -> bool {
        self.layout != self.saved
    }

    pub fn changed(&mut self) {
        self.revision += 1;
    }

    pub fn revert(&mut self) {
        self.layout = self.saved.clone();
        self.changed();
    }

    pub fn save(&mut self, base: &Path) -> Result<(), String> {
        std::fs::write(base.join(DEFAULT_BUS_LAYOUT), bus_layout_to_ron(&self.layout)).map_err(|e| format!("{DEFAULT_BUS_LAYOUT}: {e}"))?;
        self.saved = self.layout.clone();
        self.problem = None;
        Ok(())
    }

    /// Back to Master, Music, SFX (not saved yet).
    pub fn reset(&mut self) {
        self.layout = BusLayout::default();
        self.changed();
    }

    fn free_name(&self, base: &str) -> String {
        (1..).map(|i| format!("{base} {i}")).find(|n| self.layout.index(n).is_none()).expect("unbounded")
    }

    /// A new bus at the end, sending to Master. Returns its index.
    pub fn add_bus(&mut self) -> usize {
        let name = self.free_name("Bus");
        self.layout.buses.push(BusDef::new(&name, "Master"));
        self.changed();
        self.layout.buses.len() - 1
    }

    /// Remove a bus (not Master); buses that sent to it send to Master.
    pub fn remove_bus(&mut self, i: usize) {
        if i == 0 || i >= self.layout.buses.len() {
            return;
        }
        let name = self.layout.buses.remove(i).name;
        let master = self.layout.buses[0].name.clone();
        for b in self.layout.buses.iter_mut().skip(1) {
            if b.send == name {
                b.send = master.clone();
            }
        }
        self.changed();
    }

    /// Rename a bus; sends to it follow.
    pub fn rename(&mut self, i: usize, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a bus needs a name".into());
        }
        if self.layout.index(name).is_some_and(|j| j != i) {
            return Err(format!("there is already a bus called '{name}'"));
        }
        let Some(old) = self.layout.buses.get(i).map(|b| b.name.clone()) else { return Ok(()) };
        for b in self.layout.buses.iter_mut() {
            if b.send == old {
                b.send = name.to_string();
            }
        }
        self.layout.buses[i].name = name.to_string();
        self.changed();
        Ok(())
    }

    /// Move a bus left (-1) or right (+1); Master stays first.
    pub fn move_bus(&mut self, i: usize, dir: isize) {
        let j = i as isize + dir;
        if i == 0 || j < 1 || j as usize >= self.layout.buses.len() {
            return;
        }
        self.layout.buses.swap(i, j as usize);
        self.changed();
    }

    pub fn add_effect(&mut self, bus: usize, name: &str) {
        if let (Some(b), Some(e)) = (self.layout.buses.get_mut(bus), Effect::default_of(name)) {
            b.effects.push(e);
            self.changed();
        }
    }

    pub fn remove_effect(&mut self, bus: usize, i: usize) {
        if let Some(b) = self.layout.buses.get_mut(bus) {
            if i < b.effects.len() {
                b.effects.remove(i);
                self.changed();
            }
        }
    }

    /// Buses a bus may send to (not itself, nor one that sends to it).
    pub fn send_targets(&self, i: usize) -> Vec<String> {
        let n = self.layout.buses.len();
        let next = |k: usize| self.layout.index(&self.layout.buses[k].send).unwrap_or(0);
        (0..n)
            .filter(|&j| {
                // Follow j's sends towards Master: reaching i would be a loop.
                let (mut at, mut steps) = (j, 0);
                while at != 0 && steps <= n {
                    if at == i {
                        return false;
                    }
                    at = next(at);
                    steps += 1;
                }
                j != i && at == 0
            })
            .map(|j| self.layout.buses[j].name.clone())
            .collect()
    }
}

/// Plays one sound at a time in the editor (the Preview buttons) on the
/// project's buses. The editor connects `mixer` to the sound device.
pub struct SoundPreview {
    pub mixer: Arc<Mutex<Mixer>>,
    voice: Option<VoiceId>,
    /// The file playing (project-relative).
    pub playing: Option<String>,
}

impl Default for SoundPreview {
    fn default() -> Self {
        SoundPreview { mixer: Arc::new(Mutex::new(Mixer::new(48000))), voice: None, playing: None }
    }
}

impl SoundPreview {
    fn lock(&self) -> std::sync::MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_layout(&self, l: &BusLayout) {
        self.lock().set_layout(l.clone());
    }

    /// Play `rel` (stops what was playing).
    pub fn play(&mut self, base: &Path, rel: &str, p: &PlayParams) -> Result<(), String> {
        self.stop();
        if rel.contains("..") {
            return Err(format!("{rel}: paths may not leave the project folder"));
        }
        let bytes = std::fs::read(base.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        // As the game plays it: with its import settings.
        let imp = rail_scene::library::read_sound_import(&base.join(rail_scene::library::sound_import_path(rel))).unwrap_or_default();
        let v = if bytes.starts_with(b"OggS") && imp.is_default() {
            let s = rail_audio::vorbis::OggStream::new(Arc::from(bytes)).map_err(|e| format!("{rel}: {e}"))?;
            self.lock().play_stream(Box::new(s), p)
        } else {
            let s = rail_audio::decode(&bytes).map_err(|e| format!("{rel}: {e}"))?;
            self.lock().play(Arc::new(imp.apply(s)), p)
        };
        self.voice = Some(v);
        self.playing = Some(rel.to_string());
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(v) = self.voice.take() {
            self.lock().stop(v);
        }
        self.playing = None;
    }

    /// Still playing (clears `playing` when the sound ended).
    pub fn is_playing(&mut self) -> bool {
        let on = self.voice.is_some_and(|v| self.lock().is_playing(v));
        if !on {
            self.voice = None;
            self.playing = None;
        }
        on
    }

    pub fn bus_peaks(&self) -> Vec<(f32, f32)> {
        self.lock().bus_peaks()
    }
}

/// A sound file the engine plays.
pub fn is_sound_file(rel: &str) -> bool {
    let l = rel.to_ascii_lowercase();
    l.ends_with(".wav") || l.ends_with(".ogg")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::SceneTemplate;
    use rail_scene::AudioSpace;

    #[test]
    fn sources_get_files_and_buses() {
        let dir = std::env::temp_dir().join(format!("rail-edit-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = rail_audio::wav::encode16(&rail_audio::Sound { rate: 22050, channels: 1, samples: vec![0.1; 100] });
        std::fs::write(dir.join("hit.wav"), wav).unwrap();
        std::fs::write(dir.join("notes.txt"), "hi").unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let a = s.add_node(root, NewNode::Audio(AudioSpace::ThreeD)).unwrap();
        assert_eq!(s.audio_path_of(a), None);
        s.set_audio_stream(a, Some("hit.wav"), 5).unwrap();
        s.end_change();
        assert_eq!(s.audio_path_of(a).as_deref(), Some("hit.wav"));
        assert!(s.to_ron().contains(r#"AudioSource3D(stream: "hit.wav")"#), "{}", s.to_ron());
        assert!(s.set_audio_stream(a, Some("notes.txt"), 6).is_err());
        s.set_audio_stream(a, None, 7).unwrap();
        assert_eq!(s.audio_path_of(a), None);
        assert_eq!(s.bus_names(), vec!["Master", "Music", "SFX"]);
        std::fs::write(dir.join(rail_scene::audio_bus::DEFAULT_BUS_LAYOUT), r#"BusLayout(buses: [(name: "Master"), (name: "Voice")])"#).unwrap();
        assert_eq!(s.bus_names(), vec!["Master", "Voice"]);
        assert!(is_sound_file("a/B.OGG") && !is_sound_file("a.mp3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bus_layouts_are_edited_and_saved() {
        let dir = std::env::temp_dir().join(format!("rail-edit-bus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = BusDoc::load(&dir);
        assert_eq!((d.layout.buses.len(), d.dirty()), (3, false));
        let b = d.add_bus();
        assert_eq!(d.layout.buses[b].name, "Bus 1");
        d.rename(b, "Cave").unwrap();
        d.layout.buses[2].send = "Cave".into(); // SFX → Cave
        assert!(d.rename(1, "SFX").is_err() && d.rename(1, " ").is_err());
        d.rename(3, "Echo").unwrap();
        assert_eq!(d.layout.buses[2].send, "Echo", "sends follow a rename");
        // Echo may not send to SFX (SFX sends to Echo).
        assert_eq!(d.send_targets(3), vec!["Master", "Music"]);
        d.add_effect(3, "Reverb");
        d.add_effect(3, "LowPass");
        d.add_effect(3, "Wobble");
        d.remove_effect(3, 0);
        assert_eq!(d.layout.buses[3].effects.len(), 1);
        d.move_bus(3, -1);
        assert_eq!(d.layout.buses[2].name, "Echo");
        d.move_bus(1, -1);
        assert_eq!(d.layout.buses[0].name, "Master", "Master stays first");
        assert!(d.dirty());
        let rev = d.revision;
        d.save(&dir).unwrap();
        assert!(!d.dirty() && d.revision == rev);
        let again = BusDoc::load(&dir);
        assert_eq!(again.layout, d.layout);
        d.remove_bus(2);
        assert_eq!(d.layout.buses[2].send, "Master", "SFX sent to the removed bus");
        d.revert();
        assert_eq!(d.layout, again.layout);
        std::fs::write(dir.join(DEFAULT_BUS_LAYOUT), "nonsense").unwrap();
        let bad = BusDoc::load(&dir);
        assert!(bad.problem.is_some() && bad.layout == BusLayout::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previews_play_and_end() {
        let dir = std::env::temp_dir().join(format!("rail-edit-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = rail_audio::wav::encode16(&rail_audio::Sound { rate: 48000, channels: 1, samples: vec![0.5; 4800] });
        std::fs::write(dir.join("a.wav"), wav).unwrap();
        let mut p = SoundPreview::default();
        p.play(&dir, "a.wav", &PlayParams::default()).unwrap();
        assert!(p.is_playing());
        assert_eq!(p.playing.as_deref(), Some("a.wav"));
        let mut out = vec![0.0f32; 2 * 2000];
        p.mixer.lock().unwrap().render(&mut out);
        assert!((out[1000] - 0.5).abs() < 1e-3);
        assert!(p.bus_peaks()[0].0 > 0.4);
        let mut out = vec![0.0f32; 2 * 4000];
        p.mixer.lock().unwrap().render(&mut out);
        assert!(!p.is_playing() && p.playing.is_none());
        assert!(p.play(&dir, "none.wav", &PlayParams::default()).is_err());
        assert!(p.play(&dir, "../x.wav", &PlayParams::default()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
