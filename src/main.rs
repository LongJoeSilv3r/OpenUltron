//! Black Mesa: a local AI assistant for Windows. Chat, voice, Pilot (PC control),
//! memory, reminders and phone access, all running on this PC with Ollama or Magnitude.
//!
//! black-mesa.exe                 open the app
//! black-mesa.exe --hidden        start in the tray
//! black-mesa.exe --install DIR   copy to DIR and add shortcuts
//! black-mesa.exe --uninstall     remove shortcuts and the program (keeps data)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agents;
mod audio;
mod stats;
mod llm;
mod models;
mod pilot;
mod platform;
mod server;
mod state;
mod store;
mod tts;
mod ui;
mod voice;

use std::io::{Read, Write};

/// A local port only one Black Mesa can hold; a second launch asks the first to show itself.
const INSTANCE_PORT: u16 = 47802;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);

    if has("--install") {
        let dir = args
            .iter()
            .position(|a| a == "--install")
            .and_then(|i| args.get(i + 1))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"E:\BlackMesa"));
        match platform::install(&dir) {
            Ok(exe) => {
                platform::notify("Black Mesa installed", &format!("Installed to {}.", dir.display()));
                if !has("--no-launch") {
                    let _ = std::process::Command::new(exe).spawn();
                }
            }
            Err(e) => platform::notify("Black Mesa could not install", &e),
        }
        std::thread::sleep(std::time::Duration::from_millis(800));
        return;
    }
    if has("--uninstall") {
        let _ = platform::uninstall(has("--purge"));
        platform::notify("Black Mesa removed", "Your data folder was kept unless you chose to remove it.");
        std::thread::sleep(std::time::Duration::from_millis(800));
        return;
    }

    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| "snapshots".into());
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        if let Err(e) = ui::snapshot(state, &dir) {
            eprintln!("snapshot: {e}");
        }
        return;
    }

    if let Some(i) = args.iter().position(|a| a == "--selftest") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| "selftest".into());
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        if let Err(e) = ui::selftest::run(state, &dir) {
            eprintln!("selftest: {e}");
            std::process::exit(1);
        }
        return;
    }

    if let Some(i) = args.iter().position(|a| a == "--check-pull") {
        let model = args.get(i + 1).cloned().unwrap_or_default();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        rt.block_on(async {
            let mut ev = state.events.subscribe();
            let s2 = state.clone();
            let m2 = model.clone();
            let job = tokio::spawn(async move { models::pull(s2, "Ollama".into(), m2).await });
            let mut last = -10.0;
            while let Ok(v) = ev.recv().await {
                if v["type"] == "model_pull" {
                    let p = v["percent"].as_f64().unwrap_or(0.0);
                    if p - last >= 25.0 || v["done"] == true {
                        println!("pull {p:.0}% {} done={} err={}", v["status"], v["done"], v["error"]);
                        last = p;
                    }
                    if v["done"] == true {
                        break;
                    }
                }
            }
            let _ = job.await;
            let id = format!("ollama::{model}");
            println!("listed after pull: {}", models::installed(&state).await.iter().any(|m| m.id == id));
            println!("delete: {:?}", models::delete(&state, &id).await);
            println!("listed after delete: {}", models::installed(&state).await.iter().any(|m| m.id == id));
        });
        return;
    }
    if has("--check-server") {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind(("127.0.0.1", 47811)).await.expect("bind");
            println!("serving on 127.0.0.1:47811");
            axum::serve(l, server::router(state, false)).await.ok();
        });
        return;
    }
    if has("--check-agent") {
        // --check-agent claude::sonnet  : one turn, then a follow-up in the same session.
        let model = args.iter().skip_while(|a| *a != "--check-agent").nth(1).cloned().unwrap_or("claude::default".into());
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        rt.block_on(async {
            let mut session = None;
            for prompt in ["My secret word is pelican. Reply with just: noted.", "What is my secret word? One word."] {
                let (tx, mut rx) = tokio::sync::mpsc::channel(256);
                let h = vec![serde_json::json!({"role":"user","content":prompt})];
                let t = std::time::Instant::now();
                tokio::spawn(agents::chat(state.clone(), model.clone(), h, session.clone(), tx));
                let mut text = String::new();
                while let Some(ev) = rx.recv().await {
                    match ev {
                        llm::ChatEvent::Token { text: t } => text.push_str(&t),
                        llm::ChatEvent::Session { id } => session = Some(id),
                        llm::ChatEvent::Tool { name, result } => println!("  tool: {name} {result}"),
                        llm::ChatEvent::Error { message } => println!("  ERROR: {message}"),
                        _ => {}
                    }
                }
                println!("[{:.1}s] {prompt}\n  -> {}  (session {:?})", t.elapsed().as_secs_f32(), text.trim(), session.as_deref().map(|s| &s[..8.min(s.len())]));
            }
        });
        return;
    }
    if has("--check-models") {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
        let state = state::AppState::new(state::data_dir(), rt.handle().clone());
        rt.block_on(async {
            for m in models::installed(&state).await {
                println!("installed: {} [{}] {} {}", m.id, m.provider, m.detail, models::human_size(m.size_bytes));
            }
            match models::ollama_catalog(&state, "").await {
                Ok(v) => println!("ollama popular: {} e.g. {:?}", v.len(), v.iter().take(4).map(|i| (&i.name, &i.variants)).collect::<Vec<_>>()),
                Err(e) => println!("ollama catalog error: {e}"),
            }
            match models::ollama_catalog(&state, "gemma").await {
                Ok(v) => println!("ollama gemma: {} e.g. {:?}", v.len(), v.iter().take(3).map(|i| (&i.name, &i.description)).collect::<Vec<_>>()),
                Err(e) => println!("ollama search error: {e}"),
            }
            match models::magnitude_catalog().await {
                Ok(v) => println!("magnitude picks: {} e.g. {:?}", v.len(), v.iter().take(3).map(|i| (&i.name, &i.variants, models::human_size(i.size_bytes))).collect::<Vec<_>>()),
                Err(e) => println!("magnitude catalog error: {e}"),
            }
        });
        return;
    }

    // One window at a time.
    let listener = match std::net::TcpListener::bind(("127.0.0.1", INSTANCE_PORT)) {
        Ok(l) => l,
        Err(_) => {
            if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", INSTANCE_PORT)) {
                let _ = s.write_all(b"show\n");
            }
            return;
        }
    };

    platform::set_app_id();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).build().expect("runtime");
    let state = state::AppState::new(state::data_dir(), rt.handle().clone());

    {
        let s = state.clone();
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                let mut buf = [0u8; 16];
                let _ = conn.read(&mut buf);
                if buf.starts_with(b"show") {
                    s.window(state::WindowCmd::Show);
                }
            }
        });
    }
    rt.spawn(server::reminder_loop(state.clone()));
    {
        let s = state.clone();
        rt.spawn(async move {
            if let Err(e) = server::apply_lan(&s).await {
                eprintln!("phone access: {e}");
            }
        });
    }

    let (rgba, w, h) = platform::icon_rgba(64);
    let options = rust_glass::Options {
        title: "Black Mesa".into(),
        size: (1180.0, 780.0),
        min_size: (860.0, 560.0),
        icon: Some(rust_glass::WindowIcon { width: w, height: h, rgba }),
        title_bar_follows_theme: true,
        ..Default::default()
    };
    let app = ui::BlackMesa::new(state.clone(), has("--hidden"));
    if let Err(e) = rust_glass::run(options, app) {
        platform::notify("Black Mesa could not start", &e.to_string());
    }
    state.tts.stop();
    state.pilot.request_stop();
    rt.shutdown_timeout(std::time::Duration::from_millis(500));
}
