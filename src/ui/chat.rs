//! The chat page: conversation, voice orb, microphone and composer.

use std::sync::atomic::Ordering;

use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::set_scroll_offset;
use serde_json::json;

use super::{art, Core, Msg};
use crate::llm::ChatEvent;
use crate::store::{Chat, ChatMsg};

const TEXT: Color = Color::rgb(0.96, 0.94, 0.90);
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
}

impl ChatState {
    pub fn busy(&self) -> bool {
        self.streaming || self.recorder.is_some() || self.transcribing || self.stick_bottom > 0
    }

    pub fn load_latest(&mut self, core: &Core) {
        if let Some(c) = core.state.store.read(|db| db.chats.first().cloned()) {
            self.chat_id = Some(c.id);
            self.msgs = c.messages;
            self.stick_bottom = 8;
        }
    }

    fn new_chat(&mut self, core: &Core) {
        core.state.tts.stop();
        self.chat_id = None;
        self.msgs.clear();
        self.input.clear();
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
        core.state.rt.spawn(crate::llm::chat(core.state.clone(), model, history, tx));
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
                last.content.push_str(&text);
                self.speak_ready(core, false);
                self.stick_bottom = self.stick_bottom.max(4);
            }
            ChatEvent::Think { .. } => self.thinking = true,
            ChatEvent::Tool { name, .. } => last.tools.push(name),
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
        core.state.store.write(|db| {
            db.chats.retain(|c| c.id != id);
            db.chats.insert(0, Chat { id, title, updated: chrono::Local::now().to_rfc3339(), messages: msgs });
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

    pub fn show(&mut self, core: &Core, ctx: &mut Context, area: Rect, appear: f32) {
        if self.transcribing && self.recorder.is_none() {
            // Cleared when the transcript arrives (handled by the window) or a new send starts.
            if self.streaming {
                self.transcribing = false;
            }
        }
        // Enter sends; Shift+Enter makes a new line.
        if self.composer_focused && !ctx.input.modifiers.shift && ctx.input.keys.iter().any(|k| k.0 == Key::Enter) {
            ctx.input.take_key(Key::Enter);
            let text = self.input.trim().to_string();
            if !text.is_empty() && !self.streaming {
                self.input.clear();
                self.send(core, text);
            }
        }

        let level = core.state.tts.level().max(self.recorder.as_ref().map(|r| r.level()).unwrap_or(0.0));
        let mode = if self.recorder.is_some() {
            3
        } else if core.state.tts.speaking.load(Ordering::Relaxed) {
            2
        } else if self.thinking || self.transcribing {
            1
        } else {
            0
        };

        let header = Rect { min: area.min, max: vec2(area.max.x, area.min.y + 58.0) };
        let composer = Rect { min: vec2(area.min.x, area.max.y - 92.0), max: area.max };
        let body = Rect { min: vec2(area.min.x, header.max.y + 6.0), max: vec2(area.max.x, composer.min.y - 8.0) };

        // Header.
        Panel::new("chat-header", header).corner(22.0).padding(10.0).show(ctx, |ui| {
            ui.opacity = appear;
            ui.horizontal(|ui| {
                let (_, r) = ui.scope(|ui| ui.allocate(vec2(38.0, 38.0)));
                let t = ui.ctx.time;
                art::orb(&mut ui.painter(), r.center(), 12.0, level, t, mode);
                let status = match mode {
                    3 => "Listening… click the mic again when you're done".to_string(),
                    2 => "Speaking".to_string(),
                    1 => "Thinking…".to_string(),
                    _ => core.state.store.read(|db| db.settings.default_model.clone()).map(|m| short_model(&m)).unwrap_or_else(|| "No model chosen yet".into()),
                };
                let reserve = if core.state.store.read(|db| db.chats.is_empty()) { 140.0 } else { 330.0 };
                ui.vertical(ui.available_width() - reserve, |ui| {
                    ui.spacing = 0.0;
                    ui.styled_text("Chat", TextStyle::new(17.0).weight(Weight::Semibold), TEXT);
                    ui.caption(&status);
                });
                let chats: Vec<(String, String)> = core.state.store.read(|db| db.chats.iter().map(|c| (c.id.clone(), c.title.clone())).collect());
                if !chats.is_empty() {
                    let names: Vec<String> = std::iter::once("Recent chats".to_string()).chain(chats.iter().map(|c| c.1.clone())).collect();
                    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                    self.history_pick = 0;
                    if ComboBox::new(&mut self.history_pick, &refs).width(180.0).show(ui) && self.history_pick > 0 {
                        let id = chats[self.history_pick - 1].0.clone();
                        if let Some(c) = core.state.store.read(|db| db.chats.iter().find(|c| c.id == id).cloned()) {
                            core.state.tts.stop();
                            self.chat_id = Some(c.id);
                            self.msgs = c.messages;
                            self.stick_bottom = 8;
                        }
                    }
                }
                if ui.add(Button::new("New").icon(Icon::Plus)).clicked() {
                    self.new_chat(core);
                }
                if mode == 2 && ui.add(Button::icon_only(Icon::Pause)).clicked() {
                    core.state.tts.stop();
                }
            });
        });

        // Messages.
        let mut picked: Option<String> = None;
        let mut speak: Option<String> = None;
        let mut copy: Option<String> = None;
        region(ctx, "chat-body", body, |ui| {
            ui.opacity = appear;
            if self.msgs.is_empty() {
                empty_state(ui, level, mode, &mut picked);
                return;
            }
            if self.stick_bottom > 0 {
                let end = (self.content_h + 12.0 + 16.0 - body.height()).max(0.0);
                set_scroll_offset(ui, "chat-scroll", vec2(0.0, end));
                self.stick_bottom -= 1;
            }
            let content_h = &mut self.content_h;
            ScrollArea::new().id("chat-scroll").fade(24.0, 24.0).insets(12.0, 16.0).show(ui, |ui| {
                ui.max_rect.max.x -= 14.0;
                ui.spacing = 10.0;
                let (_, r) = ui.scope(|ui| {
                let n = self.msgs.len();
                for (i, m) in self.msgs.iter().enumerate() {
                    let live = self.streaming && i + 1 == n;
                    if m.role == "user" {
                        user_bubble(ui, &m.content);
                    } else {
                        if !m.tools.is_empty() {
                            ui.caption(&format!("✓ {}", m.tools.iter().map(|t| tool_label(t)).collect::<Vec<_>>().join(" · ")));
                        }
                        let text = if m.content.is_empty() && live { "…" } else { &m.content };
                        assistant_bubble(ui, text);
                        if !live && !m.content.is_empty() {
                            ui.horizontal(|ui| {
                                if ui.add(Button::new("Copy").icon(Icon::Copy).small().plain()).clicked() {
                                    copy = Some(m.content.clone());
                                }
                                if ui.add(Button::new("Read aloud").icon(Icon::Volume).small().plain()).clicked() {
                                    speak = Some(m.content.clone());
                                }
                            });
                        }
                    }
                }
                });
                *content_h = r.height();
            });
        });
        if let Some(t) = copy {
            ctx.copy_text(t);
            ctx.toast(Some(Icon::Copy), "Copied");
        }
        if let Some(t) = speak {
            core.state.tts.speak(&t, core.state.voice());
        }
        if let Some(t) = picked {
            self.send(core, t);
        }

        // Composer.
        let mut mic_clicked = false;
        let mut send_now = false;
        let streaming = self.streaming;
        let recording = self.recorder.is_some();
        Panel::new("composer", composer).corner(26.0).padding(12.0).show(ctx, |ui| {
            ui.opacity = appear;
            ui.horizontal(|ui| {
                // Microphone button, drawn by hand.
                let r = ui.allocate_response(vec2(48.0, 48.0), Sense::Click);
                let hover = r.hovered();
                let mut p = ui.painter();
                let bg = if recording { Color::hex(0xff5a3c).fade(0.85) } else if hover { Color::white(0.16) } else { Color::white(0.08) };
                p.fill(r.rect, 24.0, bg);
                art::mic(&mut p, r.rect.center(), 26.0, if recording { Color::WHITE } else { TEXT });
                if r.clicked() {
                    mic_clicked = true;
                }
                let w = ui.available_width() - 64.0;
                let hint = if recording { "Listening…" } else { "Message Black Mesa  ·  Enter to send, Shift+Enter for a new line" };
                let resp = ui.add(TextEdit::new(&mut self.input).hint(hint).rows(2).width(w));
                self.composer_focused = resp.focused;
                if streaming {
                    if ui.add(Button::icon_only(Icon::Close)).clicked() {
                        core.state.tts.stop();
                    }
                } else if ui.add(Button::icon_only(Icon::ChevronUp).prominent()).clicked() {
                    send_now = true;
                }
            });
        });
        if mic_clicked {
            self.toggle_mic(core, ctx);
        }
        if send_now {
            let text = self.input.trim().to_string();
            if !text.is_empty() {
                self.input.clear();
                self.send(core, text);
            }
        }
    }

    pub fn transcript_done(&mut self) {
        self.transcribing = false;
    }
}

fn short_model(id: &str) -> String {
    match id.split_once("::") {
        Some((p, m)) => format!("{m}  ·  {}", if p == "ollama" { "Ollama" } else { "Magnitude" }),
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

fn empty_state(ui: &mut Ui, level: f32, mode: u8, picked: &mut Option<String>) {
    let area = ui.max_rect;
    let center = vec2(area.center().x, area.min.y + area.height() * 0.36);
    let t = ui.ctx.time;
    art::orb(&mut ui.painter(), center, 46.0, level, t, mode);
    let title = ui.layout_text("How can I help?", &TextStyle::new(26.0).weight(Weight::Bold));
    let title_rect = Rect::from_center_size(center + vec2(0.0, 96.0), title.size);
    ui.painter().text(title_rect.min, &title, TEXT);
    let sub = ui.layout_text("Type, or click the mic and talk. Everything runs on this PC.", &TextStyle::new(14.0));
    let sub_rect = Rect::from_center_size(center + vec2(0.0, 128.0), sub.size);
    ui.painter().text(sub_rect.min, &sub, Color::white(0.62));
    let chips = Rect { min: vec2(area.min.x + 40.0, center.y + 160.0), max: vec2(area.max.x - 40.0, center.y + 210.0) };
    ui.in_rect("chips", chips, |ui| {
        ui.horizontal(|ui| {
            let total: f32 = SUGGESTIONS.iter().map(|s| ui.ctx.measure(s, 14.0, Weight::Regular).x + 40.0).sum::<f32>() + 20.0;
            ui.space(((ui.available_width() - total) / 2.0).max(0.0));
            for s in SUGGESTIONS {
                if ui.add(Button::new(s)).clicked() {
                    *picked = Some(s.to_string());
                }
            }
        });
    });
}

fn user_bubble(ui: &mut Ui, text: &str) {
    let max = ui.available_width() * 0.74;
    let layout = ui.layout_text(text, &TextStyle::new(15.0).wrap(max - 28.0));
    let size = layout.size + vec2(28.0, 20.0);
    let row = ui.allocate(vec2(ui.available_width(), size.y));
    let rect = Rect { min: vec2(row.max.x - size.x, row.min.y), max: row.max };
    let mut p = ui.painter();
    p.gradient(rect, 18.0, Color::hex(0xff9a3c).fade(0.92), Color::hex(0xe0621a).fade(0.92), vec2(0.0, 1.0));
    p.text(rect.min + vec2(14.0, 10.0), &layout, Color::WHITE);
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

fn assistant_bubble(ui: &mut Ui, text: &str) {
    let max = (ui.available_width() * 0.86).min(820.0);
    let inner = max - 32.0;
    let mut layouts = vec![];
    let mut h = 16.0;
    let mut w: f32 = 60.0;
    for b in blocks(text) {
        let (l, code) = match b {
            Block::Prose(s) => (ui.layout_text(&s, &TextStyle::new(15.0).wrap(inner)), false),
            Block::Code(c) => (ui.layout_text(c, &TextStyle::new(13.0).mono().wrap(inner - 24.0)), true),
        };
        let lh = l.size.y + if code { 24.0 } else { 0.0 };
        w = w.max(l.size.x + if code { 24.0 } else { 0.0 });
        layouts.push((l, code, h));
        h += lh + 10.0;
    }
    let size = vec2((w + 32.0).min(max), h + 6.0);
    let row = ui.allocate(vec2(ui.available_width(), size.y));
    let rect = Rect { min: row.min, max: row.min + size };
    let mut p = ui.painter();
    p.fill(rect, 18.0, Color::black(0.38));
    p.stroke(rect, 18.0, 1.0, Color::white(0.10));
    for (l, code, y) in layouts {
        let at = rect.min + vec2(16.0, y);
        if code {
            let box_ = Rect { min: at, max: at + vec2(size.x - 32.0, l.size.y + 24.0) };
            p.fill(box_, 10.0, Color::black(0.45));
            p.text(at + vec2(12.0, 12.0), &l, Color::hex(0xffd7a8));
        } else {
            p.text(at, &l, TEXT);
        }
    }
}
