//! Microphone capture for push-to-talk. Records at the device's own rate, then
//! hands whisper a 16 kHz mono WAV. Also reports the input level for the orb.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub struct Recorder {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    pub level: Arc<AtomicU32>,
}

impl Recorder {
    pub fn start() -> Result<Recorder, String> {
        let host = cpal::default_host();
        let dev = host.default_input_device().ok_or("No microphone found.")?;
        let cfg = dev.default_input_config().map_err(|e| format!("Microphone: {e}"))?;
        let rate = cfg.sample_rate().0;
        let channels = cfg.channels() as usize;
        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(rate as usize * 30)));
        let level = Arc::new(AtomicU32::new(0));
        let err = |e| eprintln!("microphone: {e}");

        macro_rules! build {
            ($t:ty, $conv:expr) => {{
                let s = samples.clone();
                let l = level.clone();
                dev.build_input_stream(
                    &cfg.clone().into(),
                    move |data: &[$t], _: &cpal::InputCallbackInfo| {
                        let mut buf = s.lock().unwrap();
                        let mut acc = 0.0f32;
                        let mut n = 0;
                        for frame in data.chunks(channels) {
                            let v: f32 = frame.iter().map(|x| $conv(*x)).sum::<f32>() / channels as f32;
                            acc += v * v;
                            n += 1;
                            if buf.len() < rate as usize * 120 {
                                buf.push(v);
                            }
                        }
                        if n > 0 {
                            l.store(((acc / n as f32).sqrt() * 6.0).min(1.0).to_bits(), Ordering::Relaxed);
                        }
                    },
                    err,
                    None,
                )
            }};
        }
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => build!(f32, |x: f32| x),
            cpal::SampleFormat::I16 => build!(i16, |x: i16| x as f32 / 32768.0),
            cpal::SampleFormat::U16 => build!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0),
            cpal::SampleFormat::I32 => build!(i32, |x: i32| x as f32 / 2147483648.0),
            f => return Err(format!("Unsupported microphone format {f:?}")),
        }
        .map_err(|e| format!("Microphone: {e}"))?;
        stream.play().map_err(|e| format!("Microphone: {e}"))?;
        Ok(Recorder { stream, samples, rate, level })
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn seconds(&self) -> f32 {
        self.samples.lock().unwrap().len() as f32 / self.rate as f32
    }

    /// Stops recording and returns 16 kHz mono WAV bytes.
    pub fn finish(self) -> Vec<u8> {
        drop(self.stream);
        let data = std::mem::take(&mut *self.samples.lock().unwrap());
        let out = resample(&data, self.rate, 16000);
        crate::tts::wav_bytes(&out, 16000)
    }
}

/// Linear resampling; plenty for speech recognition.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = (input.len() as f64 / ratio) as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * ratio;
            let j = pos as usize;
            let frac = (pos - j as f64) as f32;
            let a = input[j.min(input.len() - 1)];
            let b = input[(j + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}
