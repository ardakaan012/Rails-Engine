//! rail-audio-device: sound out of the speakers. Opens the default output
//! device with cpal and pulls sound from a shared `rail_audio::Mixer` on
//! the device's own thread. The engine crates stay free of dependencies;
//! only programs that want sound (the game runner, the editor) use this.
#![forbid(unsafe_code)]

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use rail_audio::Mixer;
use std::sync::{Arc, Mutex};

/// A running output stream. Sound stops when it is dropped.
pub struct AudioOutput {
    _stream: cpal::Stream,
    /// The device's rate (the mixer now mixes at it) and channel count.
    pub rate: u32,
    pub channels: u16,
    /// The device's name.
    pub device: String,
}

impl AudioOutput {
    /// Play `mixer` on the default output device.
    pub fn start(mixer: Arc<Mutex<Mixer>>) -> Result<AudioOutput, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("there is no sound output device")?;
        let name = device.name().unwrap_or_else(|_| "sound device".into());
        let supported = device.default_output_config().map_err(|e| format!("{name}: {e}"))?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let rate = config.sample_rate.0;
        let channels = config.channels;
        mixer.lock().unwrap_or_else(|e| e.into_inner()).set_rate(rate);
        let stream = match format {
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, mixer),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, mixer),
            cpal::SampleFormat::U16 => build::<u16>(&device, &config, mixer),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, mixer),
            cpal::SampleFormat::F64 => build::<f64>(&device, &config, mixer),
            other => return Err(format!("{name}: sample format {other:?} is not supported")),
        }
        .map_err(|e| format!("{name}: {e}"))?;
        stream.play().map_err(|e| format!("{name}: {e}"))?;
        Ok(AudioOutput { _stream: stream, rate, channels, device: name })
    }
}

/// An output stream of sample type `T` that mixes into each buffer the
/// device asks for: left and right go to the first two channels (mono
/// devices get both mixed), other channels stay silent.
fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, mixer: Arc<Mutex<Mixer>>) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = config.channels.max(1) as usize;
    let mut stereo: Vec<f32> = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let frames = data.len() / ch;
            stereo.resize(frames * 2, 0.0);
            // A panic elsewhere must not silence the game for good.
            mixer.lock().unwrap_or_else(|e| e.into_inner()).render(&mut stereo);
            for (f, out) in data.chunks_mut(ch).enumerate() {
                let (l, r) = (stereo[2 * f], stereo[2 * f + 1]);
                if ch == 1 {
                    out[0] = T::from_sample((l + r) * 0.5);
                } else {
                    out[0] = T::from_sample(l);
                    out[1] = T::from_sample(r);
                    for x in out.iter_mut().skip(2) {
                        *x = T::from_sample(0.0f32);
                    }
                }
            }
        },
        |e| eprintln!("audio: {e}"),
        None,
    )
}
