//! The chat page: conversation, voice orb, microphone and composer.

use std::sync::atomic::Ordering;

use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::set_scroll_offset;
use serde_json::json;

use super::hud::Palette;
use super::{art, Core, Msg};
use crate::llm::ChatEvent;
use crate::store::{Chat, ChatMsg};

const SUGGESTIONS: [&str; 3] = [
    "Remind me to stretch in 30 minutes",
    "What can you do on this PC?",
    "Help me write a short, friendly email",
];

#[derive(Default)]
pub struct ChatState {
    pub chat_id: Option<String>,
    pub msgs: Vec<ChatMsg>,
    input: String,
    streaming: bool,
    thinking: bool,
    /// Bytes of the reply already handed to the voice.
    spoken: usize,
    started_speaking: bool,
    in_code: bool,
    composer_focused: bool,
    stick_bottom: u8,
    recorder: Option<crate::audio::Recorder>,
    transcribing: bool,
    history_pick: usize,
    /// Height of the conversation last frame, for scrolling to the end.
    content_h: f32,
    /// (brain, session) when talking to a coding agent.
    agent_session: Option<(String, String)>,
    model_at_send: String,
    sent_at: Option<std::time::Instant>,
    /// Seconds to the first word of the last reply.
    pub first_word: Option<f32>,
    /// Recent activity for the NOW panel: (what, detail, time).
    pub feed: Vec<(String, String, String)>,
}

impl ChatState {
    pub fn busy(&self) -> bool {
        self.streaming || self.recorder.is_some() || self.transcribing || self.stick_bottom > 0
    }

    pub fn load_latest(&mut self, core: &Core) {
        if let Some(c) = core.state.store.read(|db| db.chats.first().cloned()) {
            self.chat_id = Some(c.id);
            self.msgs = c.messages;
            self.agent_session = c.agent_session;
            self.stick_bottom = 8;
        }
    }

    fn new_chat(&mut self, core: &Core) {
        core.state.tts.stop();
        self.chat_id = None;
        self.msgs.clear();
        self.input.clear();
        self.agent_session = None;
    }

    pub fn send(&mut self, core: &Core, text: String) {
        if self.streaming {
            return;
        }
        core.state.tts.stop();
        if self.chat_id.is_none() {
            self.chat_id = Some(uuid::Uuid::new_v4().to_string());
        }
        self.msgs.push(ChatMsg { role: "user".into(), content: text, tools: vec![] });
        let history: Vec<serde_json::Value> =
            self.msgs.iter().map(|m| json!({"role": m.role, "content": m.content})).collect();
        self.msgs.push(ChatMsg { role: "assistant".into(), content: String::new(), tools: vec![] });
        self.streaming = true;
        self.thinking = true;
        self.spoken = 0;
        self.started_speaking = false;
        self.in_code = false;
        self.stick_bottom = 30;
        let model = core.state.store.read(|db| db.settings.default_model.clone()).unwrap_or_default();
        let (tx, mut rx) = tokio::sync::mpsc::channel(256);
        self.sent_at = Some(std::time::Instant::now());
        self.model_at_send = model.clone();
        if crate::agents::is_agent(&model) {
            let session = self.agent_session.as_ref().filter(|(m, _)| *m == model).map(|(_, s)| s.clone());
            self.log_feed("Agent", &short_model(&model));
            core.state.rt.spawn(crate::agents::chat(core.state.clone(), model, history, session, tx));
        } else {
            core.state.rt.spawn(crate::llm::chat(core.state.clone(), model, history, tx));
        }
        let bus = core.bus.clone();
        core.state.rt.spawn(async move {
            while let Some(ev) = rx.recv().await {
                bus.send(Msg::Chat(ev));
            }
        });
        self.save(core);
    }

    pub fn on_event(&mut self, core: &Core, ev: ChatEvent) {
        let Some(last) = self.msgs.last_mut() else { return };
        match ev {
            ChatEvent::Token { text } => {
                self.thinking = false;
                if let Some(t) = self.sent_at.take() {
                    self.first_word = Some(t.elapsed().as_secs_f32());
                }
                last.content.push_str(&text);
                self.speak_ready(core, false);
                self.stick_bottom = self.stick_bottom.max(4);
            }
            ChatEvent::Think { .. } => self.thinking = true,
            ChatEvent::Tool { name, result } => {
                last.tools.push(name.clone());
                self.log_feed(tool_label(&name), &result);
            }
            ChatEvent::Session { id } => {
                self.agent_session = Some((self.model_at_send.clone(), id));
            }
            ChatEvent::Done => {
                self.speak_ready(core, true);
                self.finish(core);
            }
            ChatEvent::Error { message } => {
                if last.content.is_empty() {
                    last.content = format!("⚠ {message}");
                } else {
                    last.content.push_str(&format!("\n\n⚠ {message}"));
                }
                self.finish(core);
            }
        }
    }

    fn log_feed(&mut self, what: &str, detail: &str) {
        let now = chrono::Local::now().format("%H:%M").to_string();
        self.feed.insert(0, (what.to_string(), detail.chars().take(70).collect(), now));
        self.feed.truncate(12);
    }

    fn finish(&mut self, core: &Core) {
        self.streaming = false;
        self.thinking = false;
        self.stick_bottom = 10;
        self.save(core);
    }

    /// Speaks finished sentences while the reply is still streaming.
    fn speak_ready(&mut self, core: &Core, all: bool) {
        if !core.state.store.read(|db| db.settings.tts) {
            return;
        }
        let Some(last) = self.msgs.last() else { return };
        let rest = &last.content[self.spoken..];
        let end = if all {
            rest.len()
        } else {
            // Up to the last sentence end that is followed by whitespace.
            let b = rest.as_bytes();
            let mut cut = 0;
            for i in 0..b.len().saturating_sub(1) {
                if matches!(b[i], b'.' | b'!' | b'?' | b'\n' | b':') && (b[i + 1] as char).is_whitespace() {
                    cut = i + 1;
                }
            }
            cut
        };
        if end == 0 {
            return;
        }
        let chunk = rest[..end].to_string();
        self.spoken += end;
        let mut say = String::new();
        for (i, part) in chunk.split("```").enumerate() {
            if i > 0 {
                self.in_code = !self.in_code;
                if self.in_code {
                    say.push_str(" I've put the code on screen. ");
                }
            }
            if !self.in_code {
                say.push_str(part);
            }
        }
        let say = crate::tts::clean_for_speech(&say);
        if say.trim().is_empty() {
            return;
        }
        let voice = core.state.voice();
        if self.started_speaking {
            core.state.tts.queue(&say, voice);
        } else {
            self.started_speaking = true;
            core.state.tts.speak(&say, voice);
        }
    }

    fn save(&self, core: &Core) {
        let Some(id) = self.chat_id.clone() else { return };
        let title = self
            .msgs
            .iter()
            .find(|m| m.role == "user")
            .map(|m| m.content.chars().take(48).collect::<String>())
            .unwrap_or_else(|| "New chat".into());
        let msgs = self.msgs.clone();
        let agent_session = self.agent_session.clone();
        core.state.store.write(|db| {
            db.chats.retain(|c| c.id != id);
            db.chats.insert(0, Chat { id, title, updated: chrono::Local::now().to_rfc3339(), messages: msgs, agent_session });
            db.chats.truncate(60);
        });
    }

    fn toggle_mic(&mut self, core: &Core, ctx: &mut Context) {
        if let Some(rec) = self.recorder.take() {
            if rec.seconds() < 0.4 {
                return;
            }
            let wav = rec.finish();
            self.transcribing = true;
            let s = core.state.clone();
            core.spawn(async move { Some(Msg::Transcript(crate::voice::transcribe(&s, wav).await)) });
            return;
        }
        if !crate::voice::installed(&core.state) {
            ctx.toast(Some(Icon::Download), "Install the voice pack first: Settings → Voice.");
            return;
        }
        core.state.tts.stop();
        match crate::audio::Recorder::start() {
            Ok(r) => self.recorder = Some(r),
            Err(e) => ctx.toast(Some(Icon::Warning), e),
        }
    }

    /// 0 idle, 1 thinking, 2 speaking, 3 listening.
    pub fn mode(&self, core: &Core) -> u8 {
        if self.recorder.is_some() {
            3
        } else if core.state.tts.speaking.load(Ordering::Relaxed) {
            2
        } else if self.thinking || self.transcribing || self.streaming {
            1
        } else {
            0
        }
    }

    pub fn level(&self, core: &Core) -> f32 {
        core.state.tts.level().max(self.recorder.as_ref().map(|r| r.level() * 1.5).unwrap_or(0.0)).min(1.0)
    }

    /// The line shown under the core: what is being said right now.
    pub fn live_line(&self) -> String {
        if self.recorder.is_some() {
            return "Listening… tap the core or press Space when you're done".into();
        }
        if self.transcribing {
            return "Catching that…".into();
        }
        let Some(last) = self.msgs.last() else { return String::new() };
        if !self.streaming || last.role != "assistant" {
            return String::new();
        }
        let text = last.content.trim();
        if text.is_empty() {
            return String::new();
        }
        let tail: String = text.chars().rev().take(140).collect::<Vec<_>>().into_iter().rev().collect();
        let tail = tail.replace('\n', " ");
        if text.chars().count() > 140 { format!("…{}", tail.trim_start()) } else { tail }
    }

    /// Keys that work anywhere: Space talks (when not typing), Enter sends.
    pub fn keys(&mut self, core: &Core, ctx: &mut Context, drawer_open: bool) {
        if self.composer_focused && !ctx.input.modifiers.shift && ctx.input.keys.iter().any(|k| k.0 == Key::Enter) {
            ctx.input.take_key(Key::Enter);
            let text = self.input.trim().to_string();
            if !text.is_empty() && !self.streaming {
                self.input.clear();
                self.send(core, text);
            }
        }
        if !self.composer_focused && !drawer_open && ctx.input.keys.iter().any(|k| k.0 == Key::Space) {
            ctx.input.take_key(Key::Space);
            self.toggle_mic(core, ctx);
        }
    }

    pub fn core_clicked(&mut self, core: &Core, ctx: &mut Context) {
        if core.state.tts.speaking.load(Ordering::Relaxed) && self.recorder.is_none() {
            core.state.tts.stop();
            return;
        }
        self.toggle_mic(core, ctx);
    }

    /// The transcript panel: the conversation in Ultron's log style.
    pub fn transcript(&mut self, core: &Core, ui: &mut Ui, pal: &Palette) {
        if self.msgs.is_empty() {
            ui.styled_text("Press Space or tap the core, then speak. You can also type below.", TextStyle::new(13.5).wrap(ui.available_width()), pal.muted);
            ui.space(10.0);
            let mut picked = None;
            for s in SUGGESTIONS {
                if ui.add(Button::new(s).small()).clicked() {
                    picked = Some(s.to_string());
                }
            }
            if let Some(t) = picked {
                self.send(core, t);
            }
            return;
        }
        let height = ui.max_rect.height();
        if self.stick_bottom > 0 {
            let end = (self.content_h + 8.0 - height).max(0.0);
            set_scroll_offset(ui, "log-scroll", vec2(0.0, end));
            self.stick_bottom -= 1;
        }
        let mut speak: Option<String> = None;
        let mut copy: Option<String> = None;
        let content_h = &mut self.content_h;
        let me = "Black Mesa".to_string();
        let streaming = self.streaming;
        let msgs = &self.msgs;
        ScrollArea::new().id("log-scroll").fade(18.0, 18.0).insets(0.0, 8.0).show(ui, |ui| {
            ui.max_rect.max.x -= 10.0;
            ui.spacing = 12.0;
            let (_, r) = ui.scope(|ui| {
                let n = msgs.len();
                for (i, m) in msgs.iter().enumerate() {
                    let live = streaming && i + 1 == n;
                    ui.scope(|ui| {
                        ui.spacing = 3.0;
                        let who = if m.role == "user" { "YOU".to_string() } else { me.to_uppercase() };
                        let spaced: String = who.chars().flat_map(|c| [c, ' ']).collect();
                        ui.styled_text(spaced.trim_end(), TextStyle::new(10.0).weight(Weight::Semibold).mono(), if m.role == "user" { pal.muted } else { pal.acc });
                        if !m.tools.is_empty() {
                            ui.styled_text(&format!("✓ {}", m.tools.iter().map(|t| tool_label(t)).collect::<Vec<_>>().join(" · ")), TextStyle::new(11.0).wrap(ui.available_width()), pal.muted);
                        }
                        let text = if m.content.is_empty() && live { "…" } else { &m.content };
                        log_text(ui, text, pal);
                        if m.role != "user" && !live && !m.content.is_empty() && i + 1 == n {
                            ui.horizontal(|ui| {
                                if ui.add(Button::new("Copy").icon(Icon::Copy).small().plain()).clicked() {
                                    copy = Some(m.content.clone());
                                }
                                if ui.add(Button::new("Read aloud").icon(Icon::Volume).small().plain()).clicked() {
                                    speak = Some(m.content.clone());
                                }
                            });
                        }
                    });
                }
            });
            *content_h = r.height();
        });
        if let Some(t) = copy {
            ui.ctx.copy_text(t);
            ui.ctx.toast(Some(Icon::Copy), "Copied");
        }
        if let Some(t) = speak {
            core.state.tts.speak(&t, core.state.voice());
        }
    }

    /// The command bar: microphone, what to say, which brain, send.
    pub fn bar(&mut self, core: &Core, ui: &mut Ui, pal: &Palette, models: &mut super::models::ModelsState) -> bool {
        let mut mic_clicked = false;
        let mut send_now = false;
        let streaming = self.streaming;
        let recording = self.recorder.is_some();
        ui.horizontal(|ui| {
            let r = ui.allocate_response(vec2(46.0, 46.0), Sense::Click);
            let hover = r.hovered();
            let mut p = ui.painter();
            if recording {
                p.shadow(r.rect, 12.0, 14.0, pal.acc.fade(0.6));
                p.fill(r.rect, 12.0, pal.acc);
            } else {
                p.fill(r.rect, 12.0, if hover { pal.acc.fade(0.16) } else { Color::black(0.15) });
                p.stroke(r.rect, 12.0, 1.0, pal.acc.fade(if hover { 0.9 } else { 0.3 }));
            }
            art::mic(&mut p, r.rect.center(), 24.0, if recording { Color::hex(0x100404) } else { pal.muted });
            if r.clicked() {
                mic_clicked = true;
            }
            let w = ui.available_width() - 54.0 - 230.0;
            let hint = if recording { "Listening…" } else { "Type a command…" };
            let resp = ui.add(TextEdit::new(&mut self.input).hint(hint).width(w));
            self.composer_focused = resp.focused;
            ui.vertical(220.0, |ui| {
                ui.space(5.0);
                models.compact_picker(ui, &core.state);
            });
            if streaming {
                if ui.add(Button::icon_only(Icon::Close)).clicked() {
                    core.state.tts.stop();
                }
            } else if ui.add(Button::icon_only(Icon::ChevronRight).prominent()).clicked() {
                send_now = true;
            }
        });
        if send_now {
            let text = self.input.trim().to_string();
            if !text.is_empty() {
                self.input.clear();
                self.send(core, text);
            }
        }
        mic_clicked
    }

    pub fn mic(&mut self, core: &Core, ctx: &mut Context) {
        self.toggle_mic(core, ctx);
    }

    pub fn open_chat(&mut self, core: &Core, id: &str) {
        if let Some(c) = core.state.store.read(|db| db.chats.iter().find(|c| c.id == id).cloned()) {
            core.state.tts.stop();
            self.chat_id = Some(c.id);
            self.msgs = c.messages;
            self.agent_session = c.agent_session;
            self.stick_bottom = 8;
        }
    }

    pub fn start_new(&mut self, core: &Core) {
        self.new_chat(core);
    }

    pub fn transcript_done(&mut self) {
        self.transcribing = false;
    }
}

pub fn short_model(id: &str) -> String {
    match id.split_once("::") {
        Some(("claude", v)) => if v == "default" { "Claude Code".into() } else { format!("Claude Code · {v}") },
        Some(("opencode", _)) => "OpenCode".into(),
        Some((p, m)) => format!("{m} · {}", if p == "ollama" { "Ollama" } else { "Magnitude" }),
        None => id.to_string(),
    }
}

fn tool_label(t: &str) -> &str {
    match t {
        "remember" => "Saved to memory",
        "set_reminder" => "Reminder set",
        "list_reminders" => "Checked reminders",
        other => other,
    }
}

/// One block of a reply: prose or code.
enum Block<'a> {
    Prose(String),
    Code(&'a str),
}

fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = vec![];
    for (i, part) in text.split("```").enumerate() {
        if i % 2 == 1 {
            // Drop the language tag on the first line.
            let code = part.split_once('\n').map(|(_, c)| c).unwrap_or(part);
            out.push(Block::Code(code.trim_end()));
        } else if !part.trim().is_empty() {
            let prose: Vec<String> = part
                .trim()
                .lines()
                .map(|l| {
                    let t = l.trim_start();
                    if let Some(h) = t.strip_prefix("### ").or(t.strip_prefix("## ")).or(t.strip_prefix("# ")) {
                        h.to_string()
                    } else if let Some(b) = t.strip_prefix("- ").or(t.strip_prefix("* ")) {
                        format!("  •  {b}")
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            out.push(Block::Prose(prose.join("\n").replace("**", "").replace('`', "")));
        }
    }
    out
}

fn log_text(ui: &mut Ui, text: &str, pal: &Palette) {
    let w = ui.available_width();
    for b in blocks(text) {
        match b {
            Block::Prose(s) => {
                ui.styled_text(&s, TextStyle::new(14.0).wrap(w), pal.text);
            }
            Block::Code(c) => {
                let l = ui.layout_text(c, &TextStyle::new(12.0).mono().wrap(w - 20.0));
                let r = ui.allocate(vec2(w, l.size.y + 18.0));
                let mut p = ui.painter();
                p.fill(r, 8.0, Color::black(0.45));
                p.fill(Rect { min: r.min, max: vec2(r.min.x + 2.0, r.max.y) }, 1.0, pal.acc);
                p.text(r.min + vec2(12.0, 9.0), &l, pal.text.lerp(pal.acc, 0.25));
            }
        }
    }
}
