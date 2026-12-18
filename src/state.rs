use crate::pilot::Pilot;
use crate::store::Store;
use crate::tts::Tts;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const LAN_PORT: u16 = 47801;

/// Things only the window can do (it lives on the main thread).
#[derive(Debug, Clone, Copy)]
pub enum WindowCmd {
    Hide,
    Show,
}

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

pub struct Inner {
    pub data_dir: PathBuf,
    pub store: Store,
    pub http: reqwest::Client,
    /// Live events for every open screen: the PC window and phones.
    pub events: broadcast::Sender<Value>,
    pub pilot: Pilot,
    pub tts: Tts,
    pub lan_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub window: Mutex<Option<(std::sync::mpsc::Sender<WindowCmd>, rust_glass::Waker)>>,
    pub rt: tokio::runtime::Handle,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(data_dir: PathBuf, rt: tokio::runtime::Handle) -> AppState {
        let _ = std::fs::create_dir_all(&data_dir);
        let (events, _) = broadcast::channel(512);
        let tts = Tts::new(data_dir.join("voice"));
        AppState(Arc::new(Inner {
            store: Store::load(&data_dir),
            data_dir,
            http: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(5))
                .user_agent("BlackMesa/0.2")
                .build()
                .expect("http client"),
            events,
            pilot: Pilot::default(),
            tts,
            lan_task: Mutex::new(None),
            window: Mutex::new(None),
            rt,
        }))
    }

    pub fn emit(&self, v: Value) {
        let _ = self.events.send(v);
    }

    /// Asks the window to hide or show itself (used by Pilot, the tray and reminders).
    pub fn window(&self, cmd: WindowCmd) {
        if let Some((tx, waker)) = &*self.window.lock().unwrap() {
            let _ = tx.send(cmd);
            waker.wake();
        }
    }

    /// The voice chosen in Settings.
    pub fn voice(&self) -> crate::tts::VoiceChoice {
        self.store.read(|db| {
            let st = &db.settings;
            let studio = (st.voice_engine == "studio" && !st.studio_voice.is_empty())
                .then(|| (st.studio_url.clone(), st.studio_voice.clone()));
            crate::tts::VoiceChoice { sid: st.voice_sid, speed: st.voice_speed, studio }
        })
    }

    /// Speaks aloud if voice replies are on.
    pub fn say(&self, text: &str) {
        if self.store.read(|db| db.settings.tts) {
            self.tts.speak(text, self.voice());
        }
    }
}

/// Where Black Mesa keeps its data: a "data" folder next to the program,
/// so an install on E:\BlackMesa keeps everything on E:.
pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BLACKMESA_DATA") {
        return PathBuf::from(d);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    exe_dir.join("data")
}
