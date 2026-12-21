//! rail-audio: audio of the Rail engine, with no dependencies.
//!
//! - `wav`, `vorbis` (+ `ogg`): WAV and Ogg Vorbis decoding; `sound`:
//!   clips and streams (`vorbis::OggStream` decodes while playing).
//! - `mixer`: voices, buses (volume, mute, solo, sends), 3D/2D positioned
//!   sound, resampling; renders stereo f32 for any output device.
//! - `effects`: low-pass / high-pass filters and reverb on buses.
//!
//! The device output (cpal) lives in its own crate.
//!
//! `AudioStub` below is the older interface: gameplay calls `play` with a game-defined `SoundId` and a
//! position; a real backend (cpal, Android AAudio, iOS AVAudioEngine) can
//! replace this later without touching game code. Counts calls so tests can
//! assert on events.
#![forbid(unsafe_code)]

pub mod effects;
pub mod mixer;
pub mod ogg;
pub mod import;
pub mod sound;
pub mod vorbis;
pub mod wav;

pub use effects::Effect;
pub use mixer::{BusDef, BusLayout, Mixer, PlayParams, Spatial, VoiceId};
pub use import::SoundImport;
pub use sound::{Sound, Stream};

/// Decode a WAV or Ogg Vorbis file (told apart by its first bytes).
pub fn decode(bytes: &[u8]) -> Result<Sound, String> {
    if bytes.starts_with(b"RIFF") {
        wav::decode(bytes)
    } else if bytes.starts_with(b"OggS") {
        vorbis::decode(bytes)
    } else {
        Err("not a WAV or Ogg Vorbis file".into())
    }
}

/// Opaque sound handle; games define their own constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundId(pub u16);

#[derive(Default)]
pub struct AudioStub {
    pub played: u64,
    pub last: Option<SoundId>,
}

impl AudioStub {
    pub fn play(&mut self, sound: SoundId, _pos: [f32; 3], _volume: f32) {
        self.played += 1;
        self.last = Some(sound);
    }
}

/// What every audio backend provides. `AudioStub` is the null backend.
pub trait AudioBackend {
    fn play(&mut self, sound: SoundId, pos: [f32; 3], volume: f32);
    /// Listener position and forward direction for 3D panning.
    fn set_listener(&mut self, _pos: [f32; 3], _forward: [f32; 3]) {}
    /// Sounds started since creation.
    fn played(&self) -> u64;
}

impl AudioBackend for AudioStub {
    fn play(&mut self, sound: SoundId, pos: [f32; 3], volume: f32) {
        AudioStub::play(self, sound, pos, volume);
    }
    fn played(&self) -> u64 {
        self.played
    }
}

/// Alias making the role explicit.
pub type NullAudio = AudioStub;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_backend_counts() {
        let mut a = NullAudio::default();
        let b: &mut dyn AudioBackend = &mut a;
        b.play(SoundId(3), [0.0; 3], 1.0);
        assert_eq!(b.played(), 1);
        assert_eq!(a.last, Some(SoundId(3)));
    }
}
