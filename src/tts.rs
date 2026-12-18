//! Natural speech with Kokoro (82M-parameter neural voice), run locally through sherpa-onnx.
//! Replies are spoken sentence by sentence, so the first words start quickly.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

/// Voices offered in Settings: (Kokoro speaker id, name, description).
/// Ids follow the Kokoro v1.0 voice order used by sherpa-onnx's multi-lang model.
pub const VOICES: &[(i32, &str, &str)] = &[
    (3, "Heart", "warm, natural · US female"),
    (2, "Bella", "bright, expressive · US female"),
    (6, "Nicole", "soft, close · US female"),
    (9, "Sarah", "clear, friendly · US female"),
    (7, "Nova", "crisp, modern · US female"),
    (21, "Emma", "calm · British female"),
    (16, "Michael", "steady, warm · US male"),
    (14, "Fenrir", "deep, confident · US male"),
    (18, "Puck", "lively · US male"),
    (26, "George", "rich · British male"),
    (25, "Fable", "storyteller · British male"),
    (27, "Lewis", "measured · British male"),
];

/// Which voice speaks: built-in Kokoro, or a voice from Voice Studio (falls back to Kokoro).
#[derive(Clone, Debug)]
pub struct VoiceChoice {
    pub sid: i32,
    pub speed: f32,
    /// (Voice Studio URL, voice id) when Voice Studio is chosen.
    pub studio: Option<(String, String)>,
}

enum Job {
    Speak { text: String, voice: VoiceChoice, gen: u64 },
    Synth { text: String, voice: VoiceChoice, reply: Sender<Option<Vec<u8>>> },
}

pub struct Tts {
    dir: PathBuf,
    tx: Mutex<Option<Sender<Job>>>,
    gen: Arc<AtomicU64>,
    /// Loudness of what is playing now, 0..1, for the orb.
    pub level: Arc<AtomicU32>,
    pub speaking: Arc<AtomicBool>,
    sink: Arc<Mutex<Option<Arc<rodio::Sink>>>>,
}

pub fn model_dir(voice_dir: &std::path::Path) -> PathBuf {
    voice_dir.join("kokoro-multi-lang-v1_0")
}

impl Tts {
    pub fn new(voice_dir: PathBuf) -> Tts {
        Tts {
            dir: voice_dir,
            tx: Mutex::new(None),
            gen: Arc::new(AtomicU64::new(0)),
            level: Arc::new(AtomicU32::new(0)),
            speaking: Arc::new(AtomicBool::new(false)),
            sink: Arc::new(Mutex::new(None)),
        }
    }

    pub fn installed(&self) -> bool {
        let d = model_dir(&self.dir);
        d.join("model.onnx").exists() && d.join("voices.bin").exists() && d.join("tokens.txt").exists()
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    fn sender(&self) -> Option<Sender<Job>> {
        let mut guard = self.tx.lock().unwrap();
        if guard.is_none() {
            let (tx, rx) = channel::<Job>();
            let dir = model_dir(&self.dir);
            let gen = self.gen.clone();
            let level = self.level.clone();
            let speaking = self.speaking.clone();
            let sink_slot = self.sink.clone();
            std::thread::Builder::new()
                .name("kokoro".into())
                .spawn(move || engine(dir, rx, gen, level, speaking, sink_slot))
                .ok()?;
            *guard = Some(tx);
        }
        guard.clone()
    }

    /// Speaks text aloud, replacing anything already being said.
    pub fn speak(&self, text: &str, voice: VoiceChoice) {
        let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.clear_sink();
        if let Some(tx) = self.sender() {
            let _ = tx.send(Job::Speak { text: text.to_string(), voice, gen });
        }
    }

    /// Adds text to what is being said now, without interrupting it.
    pub fn queue(&self, text: &str, voice: VoiceChoice) {
        let gen = self.gen.load(Ordering::SeqCst);
        if let Some(tx) = self.sender() {
            let _ = tx.send(Job::Speak { text: text.to_string(), voice, gen });
        }
    }

    pub fn stop(&self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        self.clear_sink();
    }

    fn clear_sink(&self) {
        if let Some(s) = &*self.sink.lock().unwrap() {
            s.clear();
            s.play();
        }
    }

    /// Makes a WAV file of the text (for phones, which play it themselves).
    pub fn synth_wav(&self, text: &str, voice: VoiceChoice) -> Option<Vec<u8>> {
        let tx = self.sender()?;
        let (rtx, rrx) = channel();
        tx.send(Job::Synth { text: text.to_string(), voice, reply: rtx }).ok()?;
        rrx.recv().ok().flatten()
    }

    /// Forgets the loaded model, e.g. after it was reinstalled.
    pub fn reset(&self) {
        *self.tx.lock().unwrap() = None;
    }
}

fn engine(
    dir: PathBuf,
    rx: std::sync::mpsc::Receiver<Job>,
    gen: Arc<AtomicU64>,
    level: Arc<AtomicU32>,
    speaking: Arc<AtomicBool>,
    sink_slot: Arc<Mutex<Option<Arc<rodio::Sink>>>>,
) {
    let p = |f: &str| Some(dir.join(f).to_string_lossy().to_string());
    let lexicon = ["lexicon-us-en.txt", "lexicon-en-us.txt"].iter().map(|f| dir.join(f)).find(|f| f.exists());
    let config = sherpa_onnx::OfflineTtsConfig {
        model: sherpa_onnx::OfflineTtsModelConfig {
            kokoro: sherpa_onnx::OfflineTtsKokoroModelConfig {
                model: p("model.onnx"),
                voices: p("voices.bin"),
                tokens: p("tokens.txt"),
                lexicon: lexicon.map(|l| l.to_string_lossy().to_string()),
                length_scale: 1.0,
                ..Default::default()
            },
            num_threads: std::thread::available_parallelism().map(|n| (n.get() / 2).clamp(2, 8) as i32).unwrap_or(4),
            debug: false,
            ..Default::default()
        },
        max_num_sentences: 1,
        ..Default::default()
    };
    let tts = if dir.join("model.onnx").exists() { sherpa_onnx::OfflineTts::create(&config) } else { None };
    if tts.is_none() {
        eprintln!("Kokoro: voice model not available in {}", dir.display());
    }
    let kokoro_sr = tts.as_ref().map(|t| t.sample_rate().max(8000) as u32).unwrap_or(24000);
    let http = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(90)).build().ok();

    // Audio output lives on this thread; the sink is shared so Stop works instantly.
    let stream = rodio::OutputStreamBuilder::open_default_stream().ok();
    let sink = stream.as_ref().map(|s| Arc::new(rodio::Sink::connect_new(s.mixer())));
    *sink_slot.lock().unwrap() = sink.clone();

    // Returns (samples, sample rate). Voice Studio first when chosen, Kokoro otherwise or as fallback.
    let gen_audio = |text: &str, v: &VoiceChoice| -> Option<(Vec<f32>, u32)> {
        if let (Some((url, voice)), Some(http)) = (&v.studio, &http) {
            let body = serde_json::json!({"model": "omnivoice", "voice": voice, "input": text, "response_format": "wav", "speed": v.speed});
            let res = http.post(format!("{}/v1/audio/speech", url.trim_end_matches('/'))).json(&body).send();
            match res {
                Ok(r) if r.status().is_success() => {
                    if let Some(a) = r.bytes().ok().and_then(|b| decode_wav(&b)) {
                        return Some(a);
                    }
                }
                Ok(r) => eprintln!("Voice Studio: HTTP {}", r.status()),
                Err(e) => eprintln!("Voice Studio unavailable: {e}"),
            }
        }
        let tts = tts.as_ref()?;
        let cfg = sherpa_onnx::GenerationConfig { sid: v.sid, speed: v.speed, ..Default::default() };
        tts.generate_with_config(text, &cfg, None::<fn(&[f32], f32) -> bool>).map(|a| (a.samples().to_vec(), kokoro_sr))
    };

    // A watcher that keeps `speaking` and `level` honest while audio plays.
    if let Some(sink) = sink.clone() {
        let speaking = speaking.clone();
        let level = level.clone();
        std::thread::spawn(move || loop {
            let busy = !sink.empty();
            speaking.store(busy, Ordering::Relaxed);
            if !busy {
                level.store(0f32.to_bits(), Ordering::Relaxed);
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        });
    }

    while let Ok(job) = rx.recv() {
        match job {
            Job::Speak { text, voice, gen: my_gen } => {
                let Some(sink) = &sink else { continue };
                for sentence in sentences(&clean_for_speech(&text)) {
                    if gen.load(Ordering::SeqCst) != my_gen {
                        break;
                    }
                    let Some((samples, sr)) = gen_audio(&sentence, &voice) else { continue };
                    if gen.load(Ordering::SeqCst) != my_gen {
                        break;
                    }
                    speaking.store(true, Ordering::Relaxed);
                    sink.append(Metered::new(rodio::buffer::SamplesBuffer::new(1, sr, samples), level.clone()));
                }
            }
            Job::Synth { text, voice, reply } => {
                let mut all: Vec<f32> = vec![];
                let mut sr = kokoro_sr;
                for sentence in sentences(&clean_for_speech(&text)) {
                    if let Some((s, rate)) = gen_audio(&sentence, &voice) {
                        let s = if rate != sr && !all.is_empty() { crate::audio::resample(&s, rate, sr) } else { s };
                        if all.is_empty() {
                            sr = rate;
                        }
                        all.extend(s);
                        all.extend(std::iter::repeat(0.0).take((sr / 8) as usize));
                    }
                }
                let _ = reply.send(if all.is_empty() { None } else { Some(wav_bytes(&all, sr)) });
            }
        }
    }
    drop(stream);
}

/// A source that reports its loudness while it plays.
struct Metered<S> {
    inner: S,
    level: Arc<AtomicU32>,
    acc: f32,
    n: u32,
}

impl<S> Metered<S> {
    fn new(inner: S, level: Arc<AtomicU32>) -> Self {
        Metered { inner, level, acc: 0.0, n: 0 }
    }
}

impl<S: Iterator<Item = f32>> Iterator for Metered<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let s = self.inner.next()?;
        self.acc += s * s;
        self.n += 1;
        if self.n >= 600 {
            let rms = (self.acc / self.n as f32).sqrt();
            self.level.store((rms * 4.0).min(1.0).to_bits(), Ordering::Relaxed);
            self.acc = 0.0;
            self.n = 0;
        }
        Some(s)
    }
}

impl<S: rodio::Source<Item = f32>> rodio::Source for Metered<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        self.inner.total_duration()
    }
}

/// Removes things that sound bad read aloud: markdown, code, links, emoji.
pub fn clean_for_speech(text: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if !in_code {
                out.push_str(" I've put the code on screen. ");
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let l = line.trim().trim_start_matches(['#', '>', '-', '*', '+']).trim();
        out.push_str(l);
        out.push(if l.ends_with(['.', '!', '?', ':', ',']) || l.is_empty() { ' ' } else { '.' });
        out.push(' ');
    }
    let mut s = String::new();
    for word in out.split_whitespace() {
        if word.starts_with("http") {
            s.push_str("the link ");
            continue;
        }
        s.push_str(word);
        s.push(' ');
    }
    s.chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '|' | '~'))
        .filter(|c| (*c as u32) < 0x2190 || matches!(c, '’' | '‘' | '“' | '”' | '—' | '–' | '…'))
        .collect::<String>()
        .replace("..", ".")
        .trim()
        .to_string()
}

/// Splits text into sentences, merging tiny ones so speech flows.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        cur.push(*c);
        let end = matches!(c, '.' | '!' | '?' | ';' | '\n') && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if end && cur.trim().len() >= 2 {
            let t = cur.trim().to_string();
            match out.last_mut() {
                Some(prev) if prev.len() < 40 => {
                    prev.push(' ');
                    prev.push_str(&t);
                }
                _ => out.push(t),
            }
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

pub fn wav_bytes(samples: &[f32], sr: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(44 + samples.len() * 2);
    let data_len = (samples.len() * 2) as u32;
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&sr.to_le_bytes());
    v.extend_from_slice(&(sr * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    v
}

/// Reads a PCM16 or float32 WAV into mono samples.
pub fn decode_wav(b: &[u8]) -> Option<(Vec<f32>, u32)> {
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let (mut fmt, mut ch, mut sr, mut bits) = (1u16, 1u16, 24000u32, 16u16);
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            ch = u16::from_le_bytes([body[2], body[3]]).max(1);
            sr = u32::from_le_bytes(body[4..8].try_into().ok()?);
            bits = u16::from_le_bytes([body[14], body[15]]);
            if fmt == 0xFFFE && body.len() >= 26 {
                fmt = u16::from_le_bytes([body[24], body[25]]);
            }
        } else if id == b"data" {
            let ch = ch as usize;
            let frames: Vec<f32> = match (fmt, bits) {
                (1, 16) => body.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
                (3, 32) => body.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
                (1, 32) => body.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2147483648.0).collect(),
                _ => return None,
            };
            let mono = frames.chunks(ch).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
            return Some((mono, sr));
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// Voices saved in Voice Studio: (voice id, display name). Empty when it is not running.
pub async fn studio_voices(http: &reqwest::Client, url: &str) -> Result<Vec<(String, String)>, String> {
    let v: serde_json::Value = http
        .get(format!("{}/v1/audio/voices", url.trim_end_matches('/')))
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .map_err(|_| "Voice Studio is not running. Open it, then try again.".to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let list = v["voices"].as_array().or_else(|| v.as_array()).cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter(|x| x["type"].as_str() != Some("openai_alias"))
        .filter_map(|x| {
            let id = x["voice_id"].as_str().or_else(|| x["id"].as_str())?.to_string();
            let name = x["name"].as_str().unwrap_or(&id).to_string();
            Some((id, name))
        })
        .collect())
}
