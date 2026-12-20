//! The mixer: voices (playing sounds) go into buses; each bus applies its
//! effects, volume and mute and sends its sound on (finally to Master).
//! Output is stereo interleaved f32 at the device's rate.

use crate::effects::{Effect, EffectState};
use crate::sound::{Source, Stream};
use std::sync::Arc;

/// One bus of a bus layout.
#[derive(Clone, Debug, PartialEq)]
pub struct BusDef {
    pub name: String,
    pub volume_db: f32,
    pub mute: bool,
    /// When any bus is soloed, only soloed buses (and those sending into
    /// them) are heard.
    pub solo: bool,
    /// Skip the effects.
    pub bypass: bool,
    /// The bus this one sends to (ignored for the first, Master).
    pub send: String,
    pub effects: Vec<Effect>,
}

impl BusDef {
    pub fn new(name: &str, send: &str) -> BusDef {
        BusDef { name: name.into(), volume_db: 0.0, mute: false, solo: false, bypass: false, send: send.into(), effects: Vec::new() }
    }
}

/// The buses of a project. The first is always Master.
#[derive(Clone, Debug, PartialEq)]
pub struct BusLayout {
    pub buses: Vec<BusDef>,
}

impl Default for BusLayout {
    fn default() -> Self {
        BusLayout { buses: vec![BusDef::new("Master", ""), BusDef::new("Music", "Master"), BusDef::new("SFX", "Master")] }
    }
}

impl BusLayout {
    pub fn index(&self, name: &str) -> Option<usize> {
        self.buses.iter().position(|b| b.name == name)
    }

    /// Where each bus sends to (Master for bad names or loops).
    pub fn sends(&self) -> Vec<usize> {
        let n = self.buses.len();
        let mut send: Vec<usize> = self.buses.iter().enumerate().map(|(i, b)| if i == 0 { 0 } else { self.index(&b.send).filter(|t| *t != i).unwrap_or(0) }).collect();
        // Break loops: follow each chain; if it doesn't reach Master in n steps, send to Master.
        for i in 1..n {
            let (mut at, mut steps) = (i, 0);
            while at != 0 && steps <= n {
                at = send[at];
                steps += 1;
            }
            if at != 0 {
                send[i] = 0;
            }
        }
        send
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    if db <= -80.0 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn gain_to_db(g: f32) -> f32 {
    if g <= 1e-4 {
        -80.0
    } else {
        20.0 * g.log10()
    }
}

/// Where a voice is heard from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spatial {
    /// Not positioned; `pan` -1 (left) .. 1 (right).
    Flat { pan: f32 },
    /// At a place in the world (2D: z = 0). Full volume within
    /// `unit_size`, then falling off with distance; silent past
    /// `max_distance` (0: no limit).
    At { pos: [f32; 3], unit_size: f32, max_distance: f32 },
}

/// How to play a sound.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayParams {
    pub bus: String,
    pub volume_db: f32,
    /// Speed and pitch (1: normal).
    pub pitch: f32,
    pub looping: bool,
    pub spatial: Spatial,
    /// Start this many seconds in.
    pub from: f32,
}

impl Default for PlayParams {
    fn default() -> Self {
        PlayParams { bus: "Master".into(), volume_db: 0.0, pitch: 1.0, looping: false, spatial: Spatial::Flat { pan: 0.0 }, from: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VoiceId(pub u64);

struct Voice {
    id: VoiceId,
    source: Source,
    bus: String,
    bus_i: usize,
    volume: f32,
    pitch: f32,
    looping: bool,
    spatial: Spatial,
    paused: bool,
    /// Clip: frame position. Stream: position relative to `buf`.
    pos: f64,
    /// Stream buffer (interleaved, source channels) and its state.
    buf: Vec<f32>,
    eof: bool,
    /// Gains used at the end of the last block (for smooth changes).
    gains: Option<(f32, f32)>,
    done: bool,
    /// Seconds played (for `position`).
    played: f64,
}

/// Most voices at once; past this the oldest non-looping one stops.
pub const MAX_VOICES: usize = 128;
const BLOCK: usize = 256;

struct BusState {
    buf: Vec<f32>,
    effects: Vec<EffectState>,
    peak: (f32, f32),
}

pub struct Mixer {
    rate: u32,
    layout: BusLayout,
    send: Vec<usize>,
    /// Buses ordered deepest first (children before the bus they send to).
    order: Vec<usize>,
    buses: Vec<BusState>,
    voices: Vec<Voice>,
    next_id: u64,
    listener: ([f32; 3], [f32; 3]),
    /// Overall volume (on Master, after its effects).
    pub master_gain: f32,
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl Mixer {
    pub fn new(rate: u32) -> Mixer {
        let mut m = Mixer { rate: rate.max(1), layout: BusLayout { buses: Vec::new() }, send: Vec::new(), order: Vec::new(), buses: Vec::new(), voices: Vec::new(), next_id: 1, listener: ([0.0; 3], [1.0, 0.0, 0.0]), master_gain: 1.0 };
        m.set_layout(BusLayout::default());
        m
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Mix at another output rate (the device's). Playing sounds go on;
    /// effects start fresh.
    pub fn set_rate(&mut self, rate: u32) {
        let rate = rate.max(1);
        if rate == self.rate {
            return;
        }
        self.rate = rate;
        let layout = std::mem::replace(&mut self.layout, BusLayout { buses: Vec::new() });
        self.buses.clear();
        self.set_layout(layout);
    }

    pub fn layout(&self) -> &BusLayout {
        &self.layout
    }

    /// Use a new bus layout. Effect state is kept for buses whose effects
    /// didn't change; voices stay on their bus by name (else Master).
    pub fn set_layout(&mut self, mut layout: BusLayout) {
        if layout.buses.is_empty() {
            layout.buses.push(BusDef::new("Master", ""));
        }
        let old = std::mem::replace(&mut self.layout, layout);
        let mut old_states: Vec<Option<BusState>> = std::mem::take(&mut self.buses).into_iter().map(Some).collect();
        let rate = self.rate;
        self.buses = self
            .layout
            .buses
            .iter()
            .map(|b| {
                let keep = old.index(&b.name).filter(|i| old.buses[*i].effects.iter().map(|e| e.name()).eq(b.effects.iter().map(|e| e.name())));
                match keep.and_then(|i| old_states.get_mut(i).and_then(|s| s.take())) {
                    Some(s) => s,
                    None => BusState { buf: Vec::new(), effects: b.effects.iter().map(|e| EffectState::new(e, rate)).collect(), peak: (0.0, 0.0) },
                }
            })
            .collect();
        self.send = self.layout.sends();
        let depth = |mut i: usize| {
            let mut d = 0;
            while i != 0 && d <= self.send.len() {
                i = self.send[i];
                d += 1;
            }
            d
        };
        let mut order: Vec<usize> = (0..self.layout.buses.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(depth(*i)));
        self.order = order;
        for v in &mut self.voices {
            v.bus_i = self.layout.index(&v.bus).unwrap_or(0);
        }
    }

    /// Change one bus's volume / mute / solo / effects settings without
    /// replacing the layout (sliders in the editor or a game's options).
    pub fn set_bus_volume(&mut self, bus: &str, db: f32) -> bool {
        match self.layout.index(bus) {
            Some(i) => {
                self.layout.buses[i].volume_db = db;
                true
            }
            None => false,
        }
    }

    pub fn set_bus_mute(&mut self, bus: &str, mute: bool) -> bool {
        match self.layout.index(bus) {
            Some(i) => {
                self.layout.buses[i].mute = mute;
                true
            }
            None => false,
        }
    }

    /// Peak level of each bus in the last block (left, right; 1 = full).
    pub fn bus_peaks(&self) -> Vec<(f32, f32)> {
        self.buses.iter().map(|b| b.peak).collect()
    }

    /// The listener (camera): where it is and which way is right.
    pub fn set_listener(&mut self, pos: [f32; 3], right: [f32; 3]) {
        let l = (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt();
        let right = if l > 1e-6 { [right[0] / l, right[1] / l, right[2] / l] } else { [1.0, 0.0, 0.0] };
        self.listener = (pos, right);
    }

    fn add(&mut self, source: Source, p: &PlayParams) -> VoiceId {
        if self.voices.len() >= MAX_VOICES {
            let i = self.voices.iter().position(|v| !v.looping).unwrap_or(0);
            self.voices.remove(i);
        }
        let id = VoiceId(self.next_id);
        self.next_id += 1;
        let mut v = Voice {
            id,
            bus_i: self.layout.index(&p.bus).unwrap_or(0),
            bus: p.bus.clone(),
            volume: db_to_gain(p.volume_db),
            pitch: p.pitch,
            looping: p.looping,
            spatial: p.spatial,
            paused: false,
            pos: 0.0,
            buf: Vec::new(),
            eof: false,
            gains: None,
            done: false,
            played: 0.0,
            source,
        };
        if p.from > 0.0 {
            let frames = (p.from as f64 * v.source.rate() as f64).floor();
            match &v.source {
                Source::Clip(s) => v.pos = frames.min(s.frames() as f64),
                Source::Stream(_) => {
                    // Skip ahead by decoding.
                    let mut left = frames as usize;
                    while left > 0 && !v.eof {
                        let n = left.min(4096);
                        if let Source::Stream(st) = &mut v.source {
                            v.buf.clear();
                            if st.read(&mut v.buf, n) == 0 {
                                v.eof = true;
                            }
                        }
                        left = left.saturating_sub(n);
                    }
                    v.buf.clear();
                }
            }
            v.played = p.from as f64;
        }
        self.voices.push(v);
        id
    }

    /// Play a decoded clip.
    pub fn play(&mut self, sound: Arc<crate::Sound>, p: &PlayParams) -> VoiceId {
        self.add(Source::Clip(sound), p)
    }

    /// Play a stream (decoded while it plays).
    pub fn play_stream(&mut self, stream: Box<dyn Stream>, p: &PlayParams) -> VoiceId {
        self.add(Source::Stream(stream), p)
    }

    fn voice(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.id == id)
    }

    pub fn stop(&mut self, id: VoiceId) {
        self.voices.retain(|v| v.id != id);
    }

    pub fn stop_all(&mut self) {
        self.voices.clear();
    }

    pub fn is_playing(&self, id: VoiceId) -> bool {
        self.voices.iter().any(|v| v.id == id)
    }

    pub fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// Seconds played (looping: keeps counting).
    pub fn position(&self, id: VoiceId) -> Option<f32> {
        self.voices.iter().find(|v| v.id == id).map(|v| v.played as f32)
    }

    pub fn set_volume(&mut self, id: VoiceId, db: f32) {
        if let Some(v) = self.voice(id) {
            v.volume = db_to_gain(db);
        }
    }

    pub fn set_pitch(&mut self, id: VoiceId, pitch: f32) {
        if let Some(v) = self.voice(id) {
            v.pitch = pitch;
        }
    }

    pub fn set_paused(&mut self, id: VoiceId, paused: bool) {
        if let Some(v) = self.voice(id) {
            v.paused = paused;
        }
    }

    pub fn set_spatial(&mut self, id: VoiceId, s: Spatial) {
        if let Some(v) = self.voice(id) {
            v.spatial = s;
        }
    }

    pub fn set_bus(&mut self, id: VoiceId, bus: &str) {
        let i = self.layout.index(bus).unwrap_or(0);
        if let Some(v) = self.voice(id) {
            v.bus = bus.into();
            v.bus_i = i;
        }
    }

    /// Left/right gain of a voice now.
    fn target_gains(&self, v: &Voice) -> (f32, f32) {
        let (atten, pan) = match v.spatial {
            Spatial::Flat { pan } => (1.0, pan),
            Spatial::At { pos, unit_size, max_distance } => {
                let d = sub(pos, self.listener.0);
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                let unit = unit_size.max(1e-3);
                let atten = if max_distance > 0.0 && dist > max_distance { 0.0 } else { unit / dist.max(unit) };
                let r = self.listener.1;
                let side = if dist > 1e-6 { (d[0] * r[0] + d[1] * r[1] + d[2] * r[2]) / dist } else { 0.0 };
                // Close sounds come from everywhere: less panning within a unit.
                (atten, side * (dist / unit).min(1.0))
            }
        };
        let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let s2 = std::f32::consts::SQRT_2;
        let g = v.volume * atten;
        (g * (a.cos() * s2).min(1.0), g * (a.sin() * s2).min(1.0))
    }

    /// Mix `out.len() / 2` stereo frames into `out` (overwritten).
    pub fn render(&mut self, out: &mut [f32]) {
        for chunk in out.chunks_mut(BLOCK * 2) {
            self.render_block(chunk);
        }
    }

    fn render_block(&mut self, out: &mut [f32]) {
        let frames = out.len() / 2;
        for b in &mut self.buses {
            b.buf.clear();
            b.buf.resize(frames * 2, 0.0);
        }
        // Which buses' own voices are heard (solo).
        let n = self.layout.buses.len();
        let any_solo = self.layout.buses.iter().any(|b| b.solo);
        let heard: Vec<bool> = (0..n)
            .map(|i| {
                if !any_solo {
                    return true;
                }
                let mut at = i;
                for _ in 0..=n {
                    if self.layout.buses[at].solo {
                        return true;
                    }
                    if at == 0 {
                        break;
                    }
                    at = self.send[at];
                }
                false
            })
            .collect();
        let out_rate = self.rate as f64;
        let mut voices = std::mem::take(&mut self.voices);
        for v in voices.iter_mut() {
            if v.paused {
                continue;
            }
            let target = self.target_gains(v);
            let start = v.gains.unwrap_or(target);
            v.gains = Some(target);
            let bus = v.bus_i.min(n - 1);
            if !heard[bus] {
                // Keep time moving so it stays in step.
                Self::advance(v, frames, out_rate);
                continue;
            }
            let buf = &mut self.buses[bus].buf;
            Self::mix_voice(v, buf, frames, out_rate, start, target);
        }
        voices.retain(|v| !v.done);
        self.voices = voices;
        // Buses, children first.
        for k in 0..self.order.len() {
            let i = self.order[k];
            let def = &self.layout.buses[i];
            let mut buf = std::mem::take(&mut self.buses[i].buf);
            if !def.bypass {
                for (e, st) in def.effects.iter().zip(self.buses[i].effects.iter_mut()) {
                    st.run(e, &mut buf, self.rate);
                }
            }
            let g = if def.mute { 0.0 } else { db_to_gain(def.volume_db) } * if i == 0 { self.master_gain } else { 1.0 };
            let mut peak = (0.0f32, 0.0f32);
            for fr in buf.chunks_exact_mut(2) {
                fr[0] *= g;
                fr[1] *= g;
                peak.0 = peak.0.max(fr[0].abs());
                peak.1 = peak.1.max(fr[1].abs());
            }
            self.buses[i].peak = peak;
            if i == 0 {
                for (o, x) in out.iter_mut().zip(&buf) {
                    *o = x.clamp(-1.0, 1.0);
                }
            } else {
                let to = self.send[i];
                for (o, x) in self.buses[to].buf.iter_mut().zip(&buf) {
                    *o += *x;
                }
            }
            self.buses[i].buf = buf;
        }
    }

    /// Move a voice on without mixing it (its bus is silenced by solo).
    fn advance(v: &mut Voice, frames: usize, out_rate: f64) {
        let mut scratch = vec![0.0f32; frames * 2];
        Self::mix_voice(v, &mut scratch, frames, out_rate, (0.0, 0.0), (0.0, 0.0));
    }

    fn mix_voice(v: &mut Voice, buf: &mut [f32], frames: usize, out_rate: f64, from: (f32, f32), to: (f32, f32)) {
        let step = v.source.rate() as f64 / out_rate * v.pitch.clamp(0.01, 16.0) as f64;
        let inv = 1.0 / frames.max(1) as f32;
        for f in 0..frames {
            let Some((l, r)) = Self::sample(v) else {
                v.done = true;
                return;
            };
            let t = f as f32 * inv;
            let gl = from.0 + (to.0 - from.0) * t;
            let gr = from.1 + (to.1 - from.1) * t;
            buf[f * 2] += l * gl;
            buf[f * 2 + 1] += r * gr;
            v.pos += step;
        }
        v.played += frames as f64 * step / v.source.rate().max(1) as f64;
    }

    /// The (interpolated) frame at the voice's position; None at the end.
    fn sample(v: &mut Voice) -> Option<(f32, f32)> {
        match &mut v.source {
            Source::Clip(s) => {
                let n = s.frames();
                if n == 0 {
                    return None;
                }
                if v.pos >= n as f64 {
                    if !v.looping {
                        return None;
                    }
                    v.pos %= n as f64;
                }
                let i = v.pos.floor() as usize;
                let t = (v.pos - i as f64) as f32;
                let a = s.frame(i);
                let b = if i + 1 < n {
                    s.frame(i + 1)
                } else if v.looping {
                    s.frame(0)
                } else {
                    (0.0, 0.0)
                };
                Some((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
            }
            Source::Stream(st) => {
                let c = st.channels().max(1) as usize;
                // Drop what has been played.
                let used = v.pos.floor() as usize;
                if used >= 4096 && used * c <= v.buf.len() {
                    v.buf.drain(..used * c);
                    v.pos -= used as f64;
                }
                let need = v.pos.floor() as usize + 2;
                while v.buf.len() / c < need && !v.eof {
                    if st.read(&mut v.buf, 2048) == 0 {
                        if v.looping {
                            st.rewind();
                            if st.read(&mut v.buf, 2048) == 0 {
                                v.eof = true;
                            }
                        } else {
                            v.eof = true;
                        }
                    }
                }
                let have = v.buf.len() / c;
                let i = v.pos.floor() as usize;
                if i >= have {
                    return None;
                }
                let fr = |k: usize| if c == 1 { (v.buf[k], v.buf[k]) } else { (v.buf[k * c], v.buf[k * c + 1]) };
                let a = fr(i);
                let b = if i + 1 < have { fr(i + 1) } else { (0.0, 0.0) };
                let t = (v.pos - i as f64) as f32;
                Some((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::ClipStream;
    use crate::Sound;

    fn dc(rate: u32, secs: f32, v: f32) -> Arc<Sound> {
        Arc::new(Sound { rate, channels: 1, samples: vec![v; (rate as f32 * secs) as usize] })
    }

    fn render(m: &mut Mixer, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        m.render(&mut out);
        out
    }

    #[test]
    fn plays_ends_and_resamples() {
        let mut m = Mixer::new(48000);
        let id = m.play(dc(24000, 0.5, 0.5), &PlayParams::default());
        let out = render(&mut m, 4800);
        assert!((out[2000] - 0.5).abs() < 1e-5 && (out[2001] - 0.5).abs() < 1e-5);
        // 0.5 s at 24 kHz plays for 0.5 s at 48 kHz.
        let out = render(&mut m, 24000);
        assert!(out[2 * 18000].abs() > 0.4 && out[2 * 19300] == 0.0, "{} {}", out[2 * 18000], out[2 * 19300]);
        assert!(!m.is_playing(id));
        // Pitch 2: half as long.
        let id = m.play(dc(48000, 0.5, 0.5), &PlayParams { pitch: 2.0, ..Default::default() });
        render(&mut m, 12100);
        assert!(!m.is_playing(id));
        // Looping keeps going; position counts on.
        let id = m.play(dc(48000, 0.1, 0.5), &PlayParams { looping: true, ..Default::default() });
        render(&mut m, 48000);
        assert!(m.is_playing(id));
        assert!((m.position(id).unwrap() - 1.0).abs() < 0.01);
        m.stop(id);
        assert_eq!(m.voice_count(), 0);
    }

    #[test]
    fn buses_volume_mute_solo_and_sends() {
        let mut layout = BusLayout::default();
        layout.buses.push(BusDef::new("Voice", "SFX"));
        layout.buses[2].volume_db = -6.0206; // SFX: half
        let mut m = Mixer::new(48000);
        m.set_layout(layout);
        let p = |bus: &str| PlayParams { bus: bus.into(), looping: true, ..Default::default() };
        let s = dc(48000, 0.1, 0.5);
        m.play(s.clone(), &p("Voice"));
        let out = render(&mut m, 1000);
        assert!((out[1000] - 0.25).abs() < 1e-3, "Voice → SFX (half) → Master: {}", out[1000]);
        m.play(s.clone(), &p("Music"));
        let out = render(&mut m, 1000);
        assert!((out[1000] - 0.75).abs() < 1e-3, "{}", out[1000]);
        assert!(m.set_bus_mute("SFX", true));
        assert!((render(&mut m, 1000)[1000] - 0.5).abs() < 1e-3);
        m.set_bus_mute("SFX", false);
        // Solo Music: the SFX chain is silent, Music still reaches Master.
        let mut l = m.layout().clone();
        l.buses[1].solo = true;
        m.set_layout(l);
        assert!((render(&mut m, 1000)[1000] - 0.5).abs() < 1e-3);
        // Unknown bus → Master; peaks per bus.
        assert_eq!(m.bus_peaks().len(), 4);
        let mut m = Mixer::new(48000);
        m.play(s, &p("Nope"));
        assert!((render(&mut m, 1000)[1000] - 0.5).abs() < 1e-3);
        assert!((m.bus_peaks()[0].0 - 0.5).abs() < 1e-3);
    }

    #[test]
    fn send_loops_go_to_master() {
        let mut l = BusLayout::default();
        l.buses[1].send = "SFX".into();
        l.buses[2].send = "Music".into();
        // The first bus in the loop goes to Master; the other still sends to it.
        assert_eq!(l.sends(), vec![0, 0, 1]);
    }

    #[test]
    fn positioned_sounds_pan_and_fade() {
        let mut m = Mixer::new(48000);
        m.set_listener([0.0; 3], [1.0, 0.0, 0.0]);
        let at = |x: f32| PlayParams { looping: true, spatial: Spatial::At { pos: [x, 0.0, 0.0], unit_size: 1.0, max_distance: 50.0 }, ..Default::default() };
        let s = dc(48000, 0.1, 1.0);
        let id = m.play(s.clone(), &at(10.0));
        render(&mut m, 512); // settle the smoothing
        let out = render(&mut m, 512);
        assert!(out[1] > 0.099 && out[1] < 0.101 && out[0] < 1e-3, "right, 1/10: {} {}", out[0], out[1]);
        m.set_spatial(id, Spatial::At { pos: [0.0, 0.0, -2.0], unit_size: 1.0, max_distance: 50.0 });
        render(&mut m, 512);
        let out = render(&mut m, 512);
        assert!((out[0] - 0.5).abs() < 1e-3 && (out[1] - 0.5).abs() < 1e-3, "in front: centered, 1/2: {} {}", out[0], out[1]);
        m.set_spatial(id, Spatial::At { pos: [-60.0, 0.0, 0.0], unit_size: 1.0, max_distance: 50.0 });
        render(&mut m, 512);
        assert_eq!(render(&mut m, 512)[0], 0.0, "past max distance");
        // Changes are smoothed: no jump within a block.
        m.set_spatial(id, Spatial::Flat { pan: 0.0 });
        let out = render(&mut m, 256);
        assert!(out[0] < 0.01 && out[510] > 0.99);
    }

    #[test]
    fn streams_play_loop_and_start_late() {
        let mut m = Mixer::new(48000);
        let s = Arc::new(Sound { rate: 48000, channels: 2, samples: (0..20000).flat_map(|i| [i as f32 / 20000.0, -(i as f32) / 20000.0]).collect() });
        let id = m.play_stream(Box::new(ClipStream::new(s.clone())), &PlayParams::default());
        let out = render(&mut m, 15000);
        assert!((out[2 * 12345] - 12345.0 / 20000.0).abs() < 1e-5 && (out[2 * 12345 + 1] + 12345.0 / 20000.0).abs() < 1e-5);
        render(&mut m, 6000);
        assert!(!m.is_playing(id));
        let id = m.play_stream(Box::new(ClipStream::new(s.clone())), &PlayParams { looping: true, ..Default::default() });
        let out = render(&mut m, 30000);
        assert!((out[2 * 25000] - 5000.0 / 20000.0).abs() < 1e-4, "{}", out[2 * 25000]);
        assert!(m.is_playing(id));
        m.stop_all();
        // Start 0.25 s in.
        m.play_stream(Box::new(ClipStream::new(s.clone())), &PlayParams { from: 0.25, ..Default::default() });
        let out = render(&mut m, 10);
        assert!((out[0] - 12000.0 / 20000.0).abs() < 1e-4, "{}", out[0]);
        m.stop_all();
        m.play(s, &PlayParams { from: 0.25, ..Default::default() });
        assert!((render(&mut m, 10)[0] - 0.6).abs() < 1e-4);
    }

    #[test]
    fn the_output_rate_can_change() {
        let mut m = Mixer::new(48000);
        let mut l = BusLayout::default();
        l.buses[1].effects.push(Effect::default_of("Reverb").unwrap());
        m.set_layout(l.clone());
        let id = m.play(dc(44100, 1.0, 0.5), &PlayParams::default());
        render(&mut m, 1000);
        m.set_rate(44100);
        assert_eq!((m.rate(), m.layout(), m.is_playing(id)), (44100, &l, true));
        // 1 s at 44.1 kHz now plays in 44100 output frames (1000 already gone at 48 kHz).
        let out = render(&mut m, 44100);
        assert!(out[2 * 43000] > 0.4 && out[2 * 44099] == 0.0);
    }

    #[test]
    fn many_voices_are_capped() {
        let mut m = Mixer::new(48000);
        let s = dc(48000, 1.0, 0.0);
        for _ in 0..MAX_VOICES + 10 {
            m.play(s.clone(), &PlayParams::default());
        }
        assert_eq!(m.voice_count(), MAX_VOICES);
    }
}
