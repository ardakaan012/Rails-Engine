//! Sounds: whole decoded clips, and streams decoded while they play.

use std::sync::Arc;

/// A decoded clip: interleaved f32 samples in -1..1.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Sound {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }

    /// Length in seconds.
    pub fn length(&self) -> f32 {
        self.frames() as f32 / self.rate.max(1) as f32
    }

    /// Left and right of frame `i` (mono: the same; more channels: the
    /// first two).
    #[inline]
    pub fn frame(&self, i: usize) -> (f32, f32) {
        let c = self.channels.max(1) as usize;
        let b = i * c;
        if c == 1 {
            let v = self.samples[b];
            (v, v)
        } else {
            (self.samples[b], self.samples[b + 1])
        }
    }
}

/// Audio decoded bit by bit while it plays (music, long ambience).
pub trait Stream: Send {
    fn rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Append up to `frames` frames (interleaved) to `out`; returns how
    /// many were added (0: the end).
    fn read(&mut self, out: &mut Vec<f32>, frames: usize) -> usize;
    /// Go back to the start (for looping).
    fn rewind(&mut self);
}

/// What a voice plays.
pub enum Source {
    Clip(Arc<Sound>),
    Stream(Box<dyn Stream>),
}

impl Source {
    pub fn rate(&self) -> u32 {
        match self {
            Source::Clip(s) => s.rate,
            Source::Stream(s) => s.rate(),
        }
    }
}

/// A stream that plays a clip (for tests and for clips loaded as streams).
pub struct ClipStream {
    sound: Arc<Sound>,
    at: usize,
}

impl ClipStream {
    pub fn new(sound: Arc<Sound>) -> ClipStream {
        ClipStream { sound, at: 0 }
    }
}

impl Stream for ClipStream {
    fn rate(&self) -> u32 {
        self.sound.rate
    }
    fn channels(&self) -> u16 {
        self.sound.channels
    }
    fn read(&mut self, out: &mut Vec<f32>, frames: usize) -> usize {
        let c = self.sound.channels.max(1) as usize;
        let n = frames.min(self.sound.frames() - self.at.min(self.sound.frames()));
        out.extend_from_slice(&self.sound.samples[self.at * c..(self.at + n) * c]);
        self.at += n;
        n
    }
    fn rewind(&mut self) {
        self.at = 0;
    }
}
