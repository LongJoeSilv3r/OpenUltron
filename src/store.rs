//! Everything Black Mesa keeps between runs: settings, memories and reminders.
//! One JSON file in the data folder next to the app (E:\BlackMesa\data when installed).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub pilot_model: Option<String>,
    #[serde(default)]
    pub lan_enabled: bool,
    #[serde(default)]
    pub lan_key: String,
    #[serde(default = "yes")]
    pub tts: bool,
    #[serde(default)]
    pub voice_name: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Kokoro speaker id (see tts::VOICES). 3 = Heart.
    #[serde(default = "default_voice")]
    pub voice_sid: i32,
    #[serde(default = "one")]
    pub voice_speed: f32,
    /// 0 = clear glass, 1 = frosted.
    #[serde(default = "default_tint")]
    pub glass_tint: f32,
    /// "kokoro" (built in) or "studio" (Voice Studio).
    #[serde(default = "default_engine")]
    pub voice_engine: String,
    #[serde(default)]
    pub studio_voice: String,
    #[serde(default = "default_studio_url")]
    pub studio_url: String,
    /// Colour of the interface (hex like #ff8a1f).
    #[serde(default = "default_accent")]
    pub accent: String,
    /// Folder the coding agents (Claude Code, OpenCode) work in.
    #[serde(default)]
    pub agent_folder: String,
    /// Let agents change files without asking.
    #[serde(default)]
    pub agent_edits: bool,
    /// OpenCode model, like "opencode/big-pickle". Empty = its default.
    #[serde(default)]
    pub opencode_model: String,
}

fn default_accent() -> String {
    "#ff8a1f".into()
}

fn default_engine() -> String {
    "kokoro".into()
}
fn default_studio_url() -> String {
    "http://127.0.0.1:3900".into()
}

fn default_voice() -> i32 {
    3
}
fn one() -> f32 {
    1.0
}
fn default_tint() -> f32 {
    0.35
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_model: None,
            pilot_model: None,
            lan_enabled: false,
            lan_key: String::new(),
            tts: true,
            voice_name: None,
            system_prompt: None,
            voice_sid: 3,
            voice_speed: 1.0,
            glass_tint: 0.35,
            voice_engine: "kokoro".into(),
            studio_voice: String::new(),
            studio_url: default_studio_url(),
            accent: default_accent(),
            agent_folder: String::new(),
            agent_edits: false,
            opencode_model: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Memory {
    pub id: String,
    pub text: String,
    pub created: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Reminder {
    pub id: String,
    pub text: String,
    /// RFC 3339 with the local offset.
    pub due: String,
    #[serde(default)]
    pub fired: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct ChatMsg {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub tools: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub updated: String,
    pub messages: Vec<ChatMsg>,
    /// (brain, session id) when this chat is with a coding agent.
    #[serde(default)]
    pub agent_session: Option<(String, String)>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Db {
    #[serde(default)]
    pub chats: Vec<Chat>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub memories: Vec<Memory>,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
}

pub struct Store {
    path: PathBuf,
    db: Mutex<Db>,
}

impl Store {
    pub fn load(dir: &std::path::Path) -> Store {
        let path = dir.join("blackmesa.json");
        let mut db: Db = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if db.settings.lan_key.is_empty() {
            db.settings.lan_key = new_key();
        }
        let store = Store { path, db: Mutex::new(db) };
        store.save();
        store
    }

    pub fn read<T>(&self, f: impl FnOnce(&Db) -> T) -> T {
        f(&self.db.lock().unwrap())
    }

    /// Change the data and write it to disk.
    pub fn write<T>(&self, f: impl FnOnce(&mut Db) -> T) -> T {
        let out = f(&mut self.db.lock().unwrap());
        self.save();
        out
    }

    fn save(&self) {
        let json = serde_json::to_string_pretty(&*self.db.lock().unwrap()).unwrap_or_default();
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}

pub fn new_key() -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    (0..10).map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char).collect()
}
