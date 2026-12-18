//! `black-mesa.exe --selftest DIR`: drives the real interface without a window and checks
//! that chatting, saving, and both voices work. Writes screenshots and a WAV to DIR.

use rust_glass::headless::Headless;
use rust_glass::input::{Event, Key};
use rust_glass::prelude::*;

use super::{BlackMesa, Page};
use crate::state::AppState;

pub fn run(state: AppState, dir: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut fails = vec![];
    let mut check = |ok: bool, what: &str| {
        println!("{} {what}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            fails.push(what.to_string());
        }
    };

    let mut host = Headless::new(1180, 780, 1.0)?;
    let mut app = BlackMesa::new(state.clone(), false);
    app.headless = true;
    app.setup(&mut host.ctx);
    let step = |host: &mut Headless, app: &mut BlackMesa, events: &[Event]| {
        host.step(app, 1.0 / 60.0, events);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    for _ in 0..90 {
        step(&mut host, &mut app, &[]);
    }
    app.chat.msgs.clear();
    app.chat.chat_id = None;
    state.store.write(|db| db.settings.default_model = Some("ollama::mock-model".into()));
    for _ in 0..10 {
        step(&mut host, &mut app, &[]);
    }

    // Click the composer, type, press Enter.
    let composer = vec2(420.0, 730.0);
    step(&mut host, &mut app, &[Event::PointerMoved(composer)]);
    step(&mut host, &mut app, &[Event::PointerDown]);
    step(&mut host, &mut app, &[Event::PointerUp]);
    step(&mut host, &mut app, &[Event::Text("Please remember that my favourite colour is amber.".into())]);
    step(&mut host, &mut app, &[]);
    step(&mut host, &mut app, &[Event::Key(Key::Enter)]);
    check(app.chat.msgs.len() == 2, "Enter sends the message");

    let t0 = std::time::Instant::now();
    while app.chat.busy() && t0.elapsed().as_secs() < 30 {
        step(&mut host, &mut app, &[]);
    }
    let reply = app.chat.msgs.last().map(|m| m.content.clone()).unwrap_or_default();
    println!("     reply: {}", reply.chars().take(120).collect::<String>());
    check(!reply.is_empty() && !reply.starts_with('⚠'), "a streamed reply arrives");
    check(app.chat.msgs.last().is_some_and(|m| !m.tools.is_empty()), "tool calls are shown");
    let saved = state.store.read(|db| db.chats.first().map(|c| c.messages.len()).unwrap_or(0));
    check(saved == 2, "the chat is saved");
    let remembered = state.store.read(|db| db.memories.iter().any(|m| m.text.to_lowercase().contains("amber")));
    check(remembered, "memory tool stored the fact");
    image::save_buffer(format!("{dir}/live-chat.png"), &host.pixels(), 1180, 780, image::ColorType::Rgba8).map_err(|e| e.to_string())?;

    // Models page lists the mock model.
    app.drawer = Some(Page::Brains);
    for _ in 0..120 {
        step(&mut host, &mut app, &[]);
    }
    image::save_buffer(format!("{dir}/live-models.png"), &host.pixels(), 1180, 780, image::ColorType::Rgba8).map_err(|e| e.to_string())?;

    // Voices.
    let mut voice = state.voice();
    voice.studio = None;
    let t1 = std::time::Instant::now();
    let wav = state.tts.synth_wav("Hello! I'm Black Mesa. Your reminder is set for seven tonight.", voice.clone());
    let secs = t1.elapsed().as_secs_f32();
    check(wav.as_ref().is_some_and(|w| w.len() > 50_000), &format!("Kokoro speaks ({secs:.1}s incl. model load)"));
    if let Some(w) = &wav {
        std::fs::write(format!("{dir}/kokoro.wav"), w).map_err(|e| e.to_string())?;
    }
    voice.studio = Some(("http://127.0.0.1:3900".into(), "default".into()));
    let wav2 = state.tts.synth_wav("Falling back works.", voice);
    check(wav2.is_some(), "Voice Studio choice falls back to Kokoro when Voice Studio is closed");

    if fails.is_empty() {
        println!("ALL PASSED");
        Ok(())
    } else {
        Err(format!("{} failed: {}", fails.len(), fails.join("; ")))
    }
}
