//! The Black Mesa window, drawn with rust-glass in the style of Ultron's neural interface:
//! a living core in the middle, glass panels for the transcript and the system, a command bar,
//! and glass drawers for brains, history, memory, reminders, Pilot and settings.

mod art;
mod chat;
mod hud;
mod models;
mod pages;
pub mod selftest;

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;

use rust_glass::context::HostCommand;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::Waker;
use serde_json::Value;

use crate::llm::ChatEvent;
use crate::state::{AppState, WindowCmd};
use hud::Palette;

pub const ACCENT: u32 = 0xff8a1f;

/// Results that background work sends back to the window.
pub enum Msg {
    Event(Value),
    Chat(ChatEvent),
    Installed(Vec<crate::models::Installed>),
    Catalog(Result<Vec<crate::models::CatalogItem>, String>),
    Transcript(Result<String, String>),
    StudioVoices(Result<Vec<(String, String)>, String>),
    OpenCodeModels(Vec<String>),
    Toast(String),
    Tray(crate::platform::TrayAction),
}

/// A way for background tasks to reach the window and wake it.
#[derive(Clone)]
pub struct Bus {
    tx: Sender<Msg>,
    waker: Option<Waker>,
}

impl Bus {
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        if let Some(w) = &self.waker {
            w.wake();
        }
    }
}

/// Shared handles every page uses.
pub struct Core {
    pub state: AppState,
    pub bus: Bus,
}

impl Core {
    /// Runs `fut` on the background runtime and delivers its message, if any.
    pub fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = Option<Msg>> + Send + 'static,
    {
        let bus = self.bus.clone();
        self.state.rt.spawn(async move {
            if let Some(m) = fut.await {
                bus.send(m);
            }
        });
    }
}

/// The drawers that slide in over the HUD.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Brains,
    History,
    Memory,
    Reminders,
    Pilot,
    Settings,
}

impl Page {
    pub const ALL: [Page; 6] = [Page::Brains, Page::History, Page::Memory, Page::Reminders, Page::Pilot, Page::Settings];
    fn icon(self) -> Icon {
        match self {
            Page::Brains => Icon::Layers,
            Page::History => Icon::Calendar,
            Page::Memory => Icon::Star,
            Page::Reminders => Icon::Bell,
            Page::Pilot => Icon::Window,
            Page::Settings => Icon::Sliders,
        }
    }
    fn title(self) -> &'static str {
        match self {
            Page::Brains => "Brains",
            Page::History => "History",
            Page::Memory => "Memory",
            Page::Reminders => "Reminders",
            Page::Pilot => "Pilot",
            Page::Settings => "Settings",
        }
    }
}

pub struct BlackMesa {
    core: Core,
    rx: Receiver<Msg>,
    win_rx: Receiver<WindowCmd>,
    win_tx: Sender<WindowCmd>,
    started: bool,
    pub drawer: Option<Page>,
    drawer_t: Spring,
    last_drawer: Page,
    backdrop: Option<(ImageId, u32)>,
    mesh: hud::Mesh,
    stats: crate::stats::Shared,
    born: Instant,
    pub chat: chat::ChatState,
    pub models: models::ModelsState,
    pub pages: pages::PagesState,
    tray: Option<tray_icon::TrayIcon>,
    /// Starts hidden in the tray (launched at sign-in).
    start_hidden: bool,
    told_tray: bool,
    headless: bool,
}

impl BlackMesa {
    pub fn new(state: AppState, start_hidden: bool) -> Self {
        let (tx, rx) = channel();
        let (win_tx, win_rx) = channel();
        BlackMesa {
            core: Core { state, bus: Bus { tx, waker: None } },
            rx,
            win_rx,
            win_tx,
            started: false,
            drawer: None,
            drawer_t: Spring::new(0.0),
            last_drawer: Page::Brains,
            backdrop: None,
            mesh: hud::Mesh::new(),
            stats: crate::stats::start(),
            born: Instant::now(),
            chat: chat::ChatState::default(),
            models: models::ModelsState::default(),
            pages: pages::PagesState::default(),
            tray: None,
            start_hidden,
            told_tray: false,
            headless: false,
        }
    }

    fn palette(&self) -> Palette {
        Palette::new(Color::hex(hud::parse_hex(&self.core.state.store.read(|db| db.settings.accent.clone()))))
    }

    /// Hooks background work up to the window once the window can be woken.
    fn start(&mut self, ctx: &mut Context) {
        let waker = ctx.waker();
        if waker.is_none() && !self.headless {
            return;
        }
        self.started = true;
        self.core.bus.waker = waker.clone();
        if let Some(waker) = waker {
            *self.core.state.window.lock().unwrap() = Some((self.win_tx.clone(), waker));
        }

        // Live events (model downloads, reminders, Pilot, voice install) reach the window.
        let mut events = self.core.state.events.subscribe();
        let bus = self.core.bus.clone();
        self.core.state.rt.spawn(async move {
            loop {
                match events.recv().await {
                    Ok(v) => bus.send(Msg::Event(v)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });

        let bus = self.core.bus.clone();
        if !self.headless {
            self.tray = crate::platform::build_tray(move |a| bus.send(Msg::Tray(a)));
        }
        self.models.refresh(&self.core);
        self.core.spawn(async { Some(Msg::OpenCodeModels(crate::agents::opencode_models().await)) });
        self.chat.load_latest(&self.core);
        self.pages.load(&self.core);
        if self.start_hidden {
            ctx.hide_window();
        }
    }

    fn backdrop(&mut self, ctx: &mut Context, pal: &Palette) {
        let key = hud::parse_hex(&self.core.state.store.read(|db| db.settings.accent.clone()));
        if self.backdrop.map(|b| b.1) != Some(key) {
            if let Some((old, _)) = self.backdrop.take() {
                ctx.remove_image(old);
            }
            let (w, h) = (1600, 1000);
            self.backdrop = Some((ctx.add_image(w, h, hud::backdrop(w, h, pal.acc)), key));
        }
        let Some((image, _)) = self.backdrop else { return };
        let size = ctx.screen.size();
        let aspect = size.x / size.y.max(1.0);
        let img_aspect = 1.6;
        let (u, v) = if aspect > img_aspect { (1.0, img_aspect / aspect) } else { (aspect / img_aspect, 1.0) };
        let uv = Rect::from_center_size(vec2(0.5, 0.5), vec2(u, v));
        let border = vec2(64.0, 64.0);
        let rect = Rect { min: ctx.screen.min, max: ctx.screen.max + border };
        let grow = vec2(uv.width() * border.x / size.x.max(1.0), uv.height() * border.y / size.y.max(1.0));
        let uv = Rect { min: uv.min, max: uv.max + grow };
        ctx.background().image(rect, 0.0, image, uv, Color::WHITE);
    }

    fn handle(&mut self, ctx: &mut Context, m: Msg) {
        match m {
            Msg::Event(v) => {
                let kind = v["type"].as_str().unwrap_or("");
                match kind {
                    "models_changed" => self.models.refresh(&self.core),
                    "model_pull" => self.models.on_pull(&v, ctx),
                    "model_loading" => ctx.toast(Some(Icon::Download), format!("Loading {}…", v["model"].as_str().unwrap_or("model"))),
                    "reminder" => ctx.toast(Some(Icon::Bell), v["text"].as_str().unwrap_or("Reminder").to_string()),
                    _ => {}
                }
                self.pages.on_event(&self.core, ctx, &v);
            }
            Msg::Chat(ev) => self.chat.on_event(&self.core, ev),
            Msg::Installed(list) => self.models.on_installed(list, &self.core.state),
            Msg::Catalog(r) => self.models.on_catalog(r),
            Msg::OpenCodeModels(list) => self.models.opencode_models = list,
            Msg::Transcript(r) => match {
                self.chat.transcript_done();
                r
            } {
                Ok(t) if !t.trim().is_empty() => self.chat.send(&self.core, t.trim().to_string()),
                Ok(_) => ctx.toast(Some(Icon::Info), "I didn't catch that. Try again?"),
                Err(e) => ctx.toast(Some(Icon::Warning), e),
            },
            Msg::StudioVoices(r) => self.pages.on_studio_voices(r),
            Msg::Toast(t) => ctx.toast(Some(Icon::Info), t),
            Msg::Tray(a) => match a {
                crate::platform::TrayAction::Open => ctx.show_window(),
                crate::platform::TrayAction::StopSpeaking => self.core.state.tts.stop(),
                crate::platform::TrayAction::StopPilot => self.core.state.pilot.request_stop(),
                crate::platform::TrayAction::Quit => {
                    self.core.state.tts.stop();
                    self.core.state.pilot.request_stop();
                    ctx.host_commands.push(HostCommand::Close);
                }
            },
        }
    }

    /// Brand on the left; clock and drawer buttons on the right.
    fn top(&mut self, ctx: &mut Context, rect: Rect, pal: &Palette) {
        let mut open: Option<Page> = None;
        let current = self.drawer;
        let online = self.core.state.store.read(|db| db.settings.default_model.is_some());
        region(ctx, "top", rect, |ui| {
            let brand = ui.layout_text("B·L·A·C·K   M·E·S·A", &TextStyle::new(20.0).weight(Weight::Semibold).mono());
            let sub = ui.layout_text(if online { "NEURAL INTERFACE · ONLINE" } else { "NEURAL INTERFACE · NO BRAIN CHOSEN" }, &TextStyle::new(11.5).mono());
            let credit = ui.layout_text("Local AI · Ollama · Magnitude · Claude Code · OpenCode", &TextStyle::new(10.5).mono());
            let now = chrono::Local::now();
            let clock = ui.layout_text(&now.format("%I:%M %P").to_string(), &TextStyle::new(22.0).mono());
            let date = ui.layout_text(&now.format("%a, %d %b").to_string().to_uppercase(), &TextStyle::new(11.0).mono());
            let buttons_w = Page::ALL.len() as f32 * 50.0 - 6.0;
            {
                let mut p = ui.painter();
                let at = rect.min + vec2(0.0, 4.0);
                p.shadow(Rect { min: at, max: at + brand.size }, 6.0, 18.0, pal.acc.fade(0.35));
                p.text(at, &brand, pal.acc);
                p.text(at + vec2(0.0, brand.size.y + 6.0), &sub, pal.muted);
                p.text(at + vec2(0.0, brand.size.y + sub.size.y + 10.0), &credit, pal.muted.fade(0.75));
                let cx = rect.max.x - buttons_w - 14.0;
                p.text(vec2(cx - clock.size.x, rect.min.y + 6.0), &clock, pal.text);
                p.text(vec2(cx - date.size.x, rect.min.y + 8.0 + clock.size.y), &date, pal.muted);
            }
            let row = Rect { min: vec2(rect.max.x - buttons_w, rect.min.y + 6.0), max: vec2(rect.max.x, rect.min.y + 50.0) };
            ui.in_rect("drawer-buttons", row, |ui| {
                ui.spacing = 6.0;
                ui.horizontal(|ui| {
                    ui.spacing = 6.0;
                    for page in Page::ALL {
                        let r = ui.allocate_response(vec2(44.0, 44.0), Sense::Click);
                        let on = current == Some(page);
                        let mut p = ui.painter();
                        if on {
                            p.shadow(r.rect, 10.0, 12.0, pal.acc.fade(0.5));
                            p.fill(r.rect, 10.0, pal.acc);
                        } else {
                            p.fill(r.rect, 10.0, if r.hovered() { pal.acc.fade(0.14) } else { Color::black(0.2) });
                            p.stroke(r.rect, 10.0, 1.0, if r.hovered() { pal.acc } else { pal.acc.fade(0.28) });
                        }
                        p.icon(r.rect.center(), 20.0, page.icon(), if on { Color::hex(0x120404) } else { pal.text });
                        if r.clicked() {
                            open = Some(page);
                        }
                    }
                });
            });
        });
        if let Some(p) = open {
            self.drawer = if self.drawer == Some(p) { None } else { Some(p) };
        }
    }

    /// The SYSTEM panel: live meters, a health ring and what is running.
    fn system(&mut self, ui: &mut Ui, pal: &Palette) {
        let s = self.stats.lock().unwrap().clone();
        let model = self.core.state.store.read(|db| db.settings.default_model.clone());
        let voice = self.core.state.voice();
        let ram_pct = if s.ram_total > 0.0 { (s.ram_used / s.ram_total * 100.0) as f32 } else { 0.0 };
        let vram_pct = if s.vram_total > 0.0 { (s.vram_used / s.vram_total * 100.0) as f32 } else { 0.0 };
        ui.spacing = 9.0;
        hud::heading(ui, "SYSTEM", pal);
        hud::meter(ui, "CPU", &format!("{}%", s.cpu.round() as i32), s.cpu, Some(&s.cpu_hist), true, pal);
        let w = ui.available_width();
        ui.horizontal(|ui| {
            ui.vertical((w - 14.0) / 2.0, |ui| hud::meter(ui, "RAM", &format!("{:.1} / {:.1} GB", s.ram_used, s.ram_total), ram_pct, None, true, pal));
            ui.space(14.0);
            ui.vertical((w - 14.0) / 2.0, |ui| match s.gpu {
                Some(g) => hud::meter(ui, "GPU", &format!("{}%", g.round() as i32), g, None, true, pal),
                None => hud::meter(ui, "GPU", "n/a", 0.0, None, true, pal),
            });
        });
        if s.vram_total > 0.0 {
            let half = (w - 14.0) / 2.0;
            ui.vertical(half, |ui| hud::meter(ui, "VRAM", &format!("{:.1} / {:.0} GB", s.vram_used, s.vram_total), vram_pct, None, true, pal));
        }
        ui.separator();
        // Health: how much room the PC has, plus whether a brain is linked.
        let brain = if model.is_some() { 100.0 } else { 0.0 };
        let mut rows = vec![("CPU HEADROOM", 100.0 - s.cpu), ("MEMORY FREE", 100.0 - ram_pct)];
        if s.gpu.is_some() {
            rows.push(("GPU HEADROOM", 100.0 - s.gpu.unwrap_or(0.0)));
            rows.push(("GPU MEM FREE", 100.0 - vram_pct));
        }
        rows.push(("DISK FREE", s.disk_free));
        if let Some(b) = s.battery {
            rows.push(("BATTERY", b));
        }
        rows.push(("BRAIN LINK", brain));
        let health = rows.iter().map(|r| r.1).sum::<f32>() / rows.len() as f32;
        ui.horizontal(|ui| {
            hud::gauge(ui, 64.0, health, "HEALTH", pal);
            ui.space(12.0);
            let w = ui.available_width();
            ui.vertical(w, |ui| {
                ui.spacing = 3.0;
                for (l, v) in &rows {
                    hud::health_row(ui, l, *v, pal);
                }
            });
        });
        ui.separator();
        ui.spacing = 5.0;
        hud::fact(ui, "BRAIN", &model.as_deref().map(chat::short_model).unwrap_or_else(|| "none chosen".into()), pal);
        if !s.gpu_name.is_empty() {
            hud::fact(ui, "GRAPHICS", &s.gpu_name, pal);
        }
        if let Some(f) = self.chat.first_word {
            hud::fact(ui, "SPEED", &format!("{f:.1} s to first word"), pal);
        }
        hud::fact(ui, "EARS", if crate::voice::installed(&self.core.state) { "Whisper · on this PC" } else { "not installed" }, pal);
        let vname = match &voice.studio {
            Some((_, v)) => format!("{v} · Voice Studio"),
            None => crate::tts::VOICES.iter().find(|v| v.0 == voice.sid).map(|v| format!("{} · Kokoro", v.1)).unwrap_or_else(|| "Kokoro".into()),
        };
        hud::fact(ui, "VOICE", &vname, pal);
        let up = self.born.elapsed().as_secs();
        hud::fact(ui, "UPTIME", &format!("{}h {}m", up / 3600, (up / 60) % 60), pal);
    }

    /// The NOW panel: what is happening and the recent activity feed.
    fn now(&mut self, ui: &mut Ui, pal: &Palette, mode: u8) {
        ui.spacing = 8.0;
        let state = ["Standby", "Thinking", "Speaking", "Listening"][mode as usize];
        ui.horizontal(|ui| {
            hud::heading(ui, "NOW", pal);
            ui.space(8.0);
            let r = ui.allocate(vec2(8.0, 14.0));
            let blink = if mode == 0 { 0.5 } else { 0.65 + 0.35 * (ui.ctx.time as f32 * 5.0).sin() };
            let mut p = ui.painter();
            let dot = Rect::from_center_size(r.center(), vec2(7.0, 7.0));
            if mode != 0 {
                p.shadow(dot, 3.5, 8.0, pal.acc.fade(0.8));
            }
            p.fill(dot, 3.5, if mode == 0 { pal.muted } else { pal.acc.fade(blink) });
            ui.styled_text(state, TextStyle::new(12.5), pal.text);
        });
        if self.chat.feed.is_empty() {
            ui.styled_text("Nothing yet. Tools the brain uses show up here.", TextStyle::new(12.0).wrap(ui.available_width()), pal.muted);
        }
        for (what, detail, time) in self.chat.feed.iter().take(6) {
            let w = ui.available_width();
            let a = ui.layout_text(&what.to_uppercase(), &TextStyle::new(10.5).weight(Weight::Semibold).mono());
            let t = ui.layout_text(time, &TextStyle::new(10.0).mono());
            let d = ui.layout_text(detail, &TextStyle::new(11.5).wrap(w - 12.0));
            let r = ui.allocate(vec2(w, a.size.y + 3.0 + d.size.y.min(32.0)));
            let mut p = ui.painter();
            p.fill(Rect { min: r.min, max: vec2(r.min.x + 1.5, r.max.y) }, 0.0, pal.acc.fade(0.6));
            p.text(r.min + vec2(10.0, 0.0), &a, pal.acc);
            p.text(vec2(r.max.x - t.size.x, r.min.y), &t, pal.muted);
            p.text(r.min + vec2(10.0, a.size.y + 3.0), &d, pal.muted);
        }
    }

    /// A glass drawer sliding in from the right.
    fn drawer(&mut self, ctx: &mut Context, pal: &Palette) {
        if let Some(p) = self.drawer {
            self.last_drawer = p;
        }
        let open = self.drawer.is_some();
        let tuning = ctx.tuning(if open { Tuning::new(0.38, 0.85) } else { Tuning::new(0.26, 1.0) });
        if self.drawer_t.step(open as u32 as f32, tuning, ctx.dt) {
            ctx.request_repaint();
        }
        let k = self.drawer_t.value.clamp(0.0, 1.2);
        if k < 0.004 && !open {
            return;
        }
        let screen = ctx.screen;
        let width = (screen.width() * 0.42).clamp(400.0, 520.0);
        let x = screen.max.x - 16.0 - width * k.min(1.0) + 30.0 * (1.0 - k.min(1.0));
        let rect = Rect { min: vec2(x, 16.0), max: vec2(x + width, screen.max.y - 16.0) };

        // Dim the HUD; a click outside closes the drawer.
        let id = Id::new("drawer-scrim");
        let layer = ctx.layer(id, Order::Modal);
        let resp = ctx.interact(id, screen, Rect::EVERYTHING, layer, Sense::Click);
        ctx.painter(layer, screen.expand(64.0)).fill(screen.expand(64.0), 0.0, Color::black(0.4 * k.min(1.0)));
        if resp.clicked() && open {
            self.drawer = None;
        }
        if open && ctx.input.take_key(Key::Escape) {
            self.drawer = None;
        }

        let page = self.last_drawer;
        let core = &self.core;
        let models = &mut self.models;
        let pages = &mut self.pages;
        let chat = &mut self.chat;
        let mut close = false;
        let mut open_chat: Option<String> = None;
        let mut new_chat = false;
        Panel::new("drawer", rect).corner(18.0).padding(18.0).order(Order::Modal).show(ctx, |ui| {
            ui.opacity = k.min(1.0);
            {
                let mut p = ui.painter();
                hud::wash(&mut p, rect, 18.0, pal);
                hud::brackets(&mut p, rect, 18.0, pal.acc);
            }
            ui.horizontal(|ui| {
                let w = ui.available_width() - 48.0;
                ui.vertical(w, |ui| {
                    let spaced: String = page.title().to_uppercase().chars().flat_map(|c| [c, ' ']).collect();
                    ui.styled_text(spaced.trim_end(), TextStyle::new(14.0).weight(Weight::Semibold).mono(), pal.acc);
                });
                if ui.add(Button::icon_only(Icon::Close)).clicked() {
                    close = true;
                }
            });
            ui.space(6.0);
            ScrollArea::new().id(page.title()).fade(20.0, 20.0).insets(4.0, 20.0).show(ui, |ui| {
                ui.max_rect.max.x -= 12.0;
                ui.spacing = 12.0;
                match page {
                    Page::Brains => models.show(core, ui),
                    Page::History => history(core, ui, pal, &mut open_chat, &mut new_chat),
                    Page::Memory => pages.memory(core, ui),
                    Page::Reminders => pages.reminders(core, ui),
                    Page::Pilot => pages.pilot(core, ui),
                    Page::Settings => pages.settings(core, ui),
                }
            });
        });
        if close {
            self.drawer = None;
        }
        if let Some(id) = open_chat {
            chat.open_chat(core, &id);
            self.drawer = None;
        }
        if new_chat {
            chat.start_new(core);
            self.drawer = None;
        }
    }
}

/// Past conversations.
fn history(core: &Core, ui: &mut Ui, pal: &Palette, open: &mut Option<String>, new_chat: &mut bool) {
    if ui.add(Button::new("New conversation").icon(Icon::Plus).prominent()).clicked() {
        *new_chat = true;
    }
    let chats: Vec<(String, String, String, usize)> = core.state.store.read(|db| {
        db.chats.iter().map(|c| (c.id.clone(), c.title.clone(), c.updated.clone(), c.messages.len())).collect()
    });
    if chats.is_empty() {
        ui.styled_text("No conversations yet.", TextStyle::new(13.0), pal.muted);
    }
    let mut delete: Option<String> = None;
    for (id, title, updated, n) in chats {
        let when = chrono::DateTime::parse_from_rfc3339(&updated).map(|d| d.format("%a %d %b · %H:%M").to_string()).unwrap_or_default();
        SettingsRow::new(&title).icon(Icon::Calendar, pal.acc).show(ui, |ui| {
            ui.caption(&format!("{when} · {n} messages"));
            if ui.add(Button::new("Open").small()).clicked() {
                *open = Some(id.clone());
            }
            if ui.add(Button::icon_only(Icon::Trash).small()).clicked() {
                delete = Some(id.clone());
            }
        });
    }
    if let Some(id) = delete {
        core.state.store.write(|db| db.chats.retain(|c| c.id != id));
    }
}

impl App for BlackMesa {
    fn setup(&mut self, ctx: &mut Context) {
        ctx.theme.dark = true;
        ctx.theme.accent = self.palette().acc;
        ctx.theme.glass_tint = self.core.state.store.read(|db| db.settings.glass_tint);
        self.start(ctx);
    }

    fn update(&mut self, ctx: &mut Context, info: &FrameInfo) {
        let _ = info;
        if !self.started {
            self.start(ctx);
        }
        while let Ok(cmd) = self.win_rx.try_recv() {
            match cmd {
                WindowCmd::Hide => ctx.hide_window(),
                WindowCmd::Show => ctx.show_window(),
            }
        }
        while let Ok(m) = self.rx.try_recv() {
            self.handle(ctx, m);
        }
        let pal = self.palette();
        ctx.theme.accent = pal.acc;
        self.backdrop(ctx, &pal);
        self.chat.keys(&self.core, ctx, self.drawer.is_some());

        let screen = ctx.screen;
        let m = 22.0;
        let top = Rect { min: vec2(m, 14.0), max: vec2(screen.max.x - m, 84.0) };
        let bar_h = 64.0;
        let bar_w = (screen.width() - 2.0 * m).min(860.0);
        let bar = Rect::from_center_size(vec2(screen.center().x, screen.max.y - 18.0 - bar_h / 2.0), vec2(bar_w, bar_h));
        let stage = Rect { min: vec2(m, top.max.y + 6.0), max: vec2(screen.max.x - m, bar.min.y - 12.0) };
        let wide = screen.width() >= 1000.0;
        let side_l = (screen.width() * 0.28).clamp(280.0, 380.0);
        let side_r = (screen.width() * 0.26).clamp(270.0, 330.0);
        let log = Rect { min: stage.min, max: vec2(stage.min.x + side_l, stage.max.y) };
        let right = Rect { min: vec2(stage.max.x - side_r, stage.min.y), max: stage.max };
        let centre_l = log.max.x + 12.0;
        let centre_r = if wide { right.min.x - 12.0 } else { stage.max.x };

        self.top(ctx, top, &pal);

        // The core.
        let mode = self.chat.mode(&self.core);
        let level = self.chat.level(&self.core);
        let cw = centre_r - centre_l;
        let size = (cw * 0.92).min(stage.height() * 0.78).max(160.0);
        let c = vec2((centre_l + centre_r) / 2.0, stage.min.y + (stage.height() - 70.0) / 2.0);
        let t = ctx.time as f32;
        let live = self.chat.live_line();
        let mut core_clicked = false;
        let mesh = &mut self.mesh;
        region(ctx, "stage", Rect { min: vec2(centre_l, stage.min.y), max: vec2(centre_r, stage.max.y) }, |ui| {
            let hit = ui.ctx.interact(Id::new("core-hit"), Rect::from_center_size(c, Vec2::splat(size * 0.7)), Rect::EVERYTHING, ui.layer, Sense::Click);
            if hit.clicked() {
                core_clicked = true;
            }
            let mut p = ui.painter();
            hud::rings(&mut p, c, size, t, mode == 1, mode == 0, pal.acc);
            mesh.draw(&mut p, c, size * 0.26 * if hit.hovered() { 1.03 } else { 1.0 }, t, level, mode, pal.acc);
            // Status under the core.
            let state = ["STANDBY", "THINKING", "SPEAKING", "LISTENING"][mode as usize];
            let spaced: String = state.chars().flat_map(|c| [c, ' ']).collect();
            let st = ui.layout_text(spaced.trim_end(), &TextStyle::new(13.0).weight(Weight::Semibold).mono());
            let y = c.y + size / 2.0 + 6.0;
            let at = vec2(c.x - st.size.x / 2.0 + 9.0, y);
            let mut p = ui.painter();
            let dot = Rect::from_center_size(vec2(at.x - 14.0, y + st.size.y / 2.0), vec2(8.0, 8.0));
            let blink = if mode == 0 { 1.0 } else { 0.6 + 0.4 * (t * 5.0).sin() };
            p.shadow(dot, 4.0, 10.0, pal.acc.fade(0.8));
            p.fill(dot, 4.0, pal.acc.fade(blink));
            p.text(at, &st, pal.acc);
            if !live.is_empty() {
                let l = ui.layout_text(&live, &TextStyle::new(15.0).wrap((cw * 0.9).min(560.0)));
                let at = vec2(c.x - l.size.x / 2.0, y + st.size.y + 12.0);
                let mut p = ui.painter();
                p.fill(Rect { min: at - vec2(12.0, 6.0), max: at + l.size + vec2(12.0, 6.0) }, 10.0, Color::black(0.45));
                p.text(at, &l, pal.text.fade(0.92));
            }
        });
        if core_clicked {
            self.chat.core_clicked(&self.core, ctx);
        }

        // Transcript.
        let core = &self.core;
        let chat = &mut self.chat;
        Panel::new("transcript", log).corner(14.0).padding(16.0).show(ctx, |ui| {
            hud::wash(&mut ui.painter(), log, 14.0, &pal);
                hud::brackets(&mut ui.painter(), log, 14.0, pal.acc);
            ui.horizontal(|ui| {
                let w = ui.available_width() - 40.0;
                ui.vertical(w, |ui| hud::heading(ui, "TRANSCRIPT", &pal));
                if ui.add(Button::icon_only(Icon::Plus).small()).clicked() {
                    chat.start_new(core);
                }
            });
            ui.space(4.0);
            let body = Rect { min: vec2(ui.max_rect.min.x, ui.next_pos().y), max: ui.max_rect.max };
            ui.in_rect("log", body, |ui| chat.transcript(core, ui, &pal));
        });

        // System and now.
        if wide {
            let sys_h = (right.height() * 0.68).max(300.0).min(right.height() - 120.0);
            let sys = Rect { min: right.min, max: vec2(right.max.x, right.min.y + sys_h) };
            let now = Rect { min: vec2(right.min.x, sys.max.y + 12.0), max: right.max };
            Panel::new("system", sys).corner(14.0).padding(16.0).show(ctx, |ui| {
                hud::wash(&mut ui.painter(), sys, 14.0, &pal);
                hud::brackets(&mut ui.painter(), sys, 14.0, pal.acc);
                self.system(ui, &pal);
            });
            Panel::new("now", now).corner(14.0).padding(16.0).show(ctx, |ui| {
                hud::wash(&mut ui.painter(), now, 14.0, &pal);
                hud::brackets(&mut ui.painter(), now, 14.0, pal.acc);
                self.now(ui, &pal, mode);
            });
        }

        // Command bar.
        let core = &self.core;
        let chat = &mut self.chat;
        let models = &mut self.models;
        let mut mic = false;
        Panel::new("bar", bar).corner(16.0).padding(9.0).show(ctx, |ui| {
            hud::wash(&mut ui.painter(), bar, 16.0, &pal);
            mic = chat.bar(core, ui, &pal, models);
        });
        if mic {
            self.chat.mic(&self.core, ctx);
        }

        self.drawer(ctx, &pal);

        // The core is always alive; keep animating.
        ctx.request_repaint();
    }

    fn close_requested(&mut self, ctx: &mut Context) -> bool {
        // Closing keeps Black Mesa in the tray so reminders still fire.
        if self.tray.is_some() {
            ctx.hide_window();
            if !self.told_tray {
                self.told_tray = true;
                crate::platform::notify("Black Mesa is still running", "Reminders and your phone link keep working. Right-click the tray icon to quit.");
            }
            false
        } else {
            true
        }
    }
}

/// Renders the HUD and every drawer to PNG files without a window (for checking the design).
pub fn snapshot(state: AppState, dir: &str) -> Result<(), String> {
    use rust_glass::headless::Headless;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (w, h) = (1280u32, 800u32);
    let mut host = Headless::new(w, h, 1.0)?;
    let mut app = BlackMesa::new(state, false);
    app.headless = true;
    app.setup(&mut host.ctx);
    let settle = |host: &mut Headless, app: &mut BlackMesa, secs: f32| {
        let frames = (secs * 60.0) as usize;
        for _ in 0..frames {
            host.step(app, 1.0 / 60.0, &[]);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    };
    let save = |host: &Headless, name: &str| -> Result<(), String> {
        image::save_buffer(format!("{dir}/{name}.png"), &host.pixels(), w, h, image::ColorType::Rgba8).map_err(|e| e.to_string())
    };
    settle(&mut host, &mut app, 2.5);
    app.chat.msgs.clear();
    app.chat.chat_id = None;
    settle(&mut host, &mut app, 0.6);
    save(&host, "1-hud-empty")?;
    let code = "Here is the simplest way:\n\n```python\nwith open(\"notes.txt\") as f:\n    text = f.read()\nprint(text)\n```\n\nThe **with** block closes the file for you.";
    app.chat.msgs = vec![
        crate::store::ChatMsg { role: "user".into(), content: "Remind me to call my mother at seven tonight, and remember that I like short answers.".into(), tools: vec![] },
        crate::store::ChatMsg { role: "assistant".into(), content: "Done! I will remind you at 7:00 PM to call your mother, and I will keep my answers short from now on.".into(), tools: vec!["set_reminder".into(), "remember".into()] },
        crate::store::ChatMsg { role: "user".into(), content: "Show me a quick Python example that reads a file.".into(), tools: vec![] },
        crate::store::ChatMsg { role: "assistant".into(), content: code.into(), tools: vec![] },
    ];
    app.chat.feed = vec![
        ("Reminder set".into(), "Call my mother · 19:00".into(), "18:02".into()),
        ("Saved to memory".into(), "likes short answers".into(), "18:02".into()),
    ];
    settle(&mut host, &mut app, 1.0);
    save(&host, "2-hud-chat")?;
    for (i, p) in Page::ALL.iter().enumerate() {
        app.drawer = Some(*p);
        settle(&mut host, &mut app, if *p == Page::Brains { 3.0 } else { 1.0 });
        save(&host, &format!("{}-{:?}", i + 3, p).to_lowercase())?;
    }
    app.drawer = None;
    settle(&mut host, &mut app, 1.0);
    Ok(())
}
