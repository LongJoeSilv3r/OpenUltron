//! The Black Mesa window, drawn with rust-glass: liquid glass over a desert-mesa wallpaper.

mod art;
mod chat;
mod models;
mod pages;
pub mod selftest;

use std::sync::mpsc::{channel, Receiver, Sender};

use rust_glass::context::HostCommand;
use rust_glass::prelude::*;
use rust_glass::Waker;
use serde_json::Value;

use crate::llm::ChatEvent;
use crate::state::{AppState, WindowCmd};

pub const ACCENT: u32 = 0xff8a1f;
const SIDEBAR_WIDTH: f32 = 236.0;
const MARGIN: f32 = 14.0;

/// Results that background work sends back to the window.
pub enum Msg {
    Event(Value),
    Chat(ChatEvent),
    Installed(Vec<crate::models::Installed>),
    Catalog(Result<Vec<crate::models::CatalogItem>, String>),
    Transcript(Result<String, String>),
    StudioVoices(Result<Vec<(String, String)>, String>),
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Chat,
    Pilot,
    Models,
    Memory,
    Reminders,
    Settings,
}

impl Page {
    const ALL: [Page; 6] = [Page::Chat, Page::Pilot, Page::Models, Page::Memory, Page::Reminders, Page::Settings];
    const NAV: [(Icon, &'static str); 6] = [
        (Icon::Home, "Chat"),
        (Icon::Window, "Pilot"),
        (Icon::Layers, "Models"),
        (Icon::Star, "Memory"),
        (Icon::Bell, "Reminders"),
        (Icon::Gear, "Settings"),
    ];
}

pub struct BlackMesa {
    core: Core,
    rx: Receiver<Msg>,
    win_rx: Receiver<WindowCmd>,
    win_tx: Sender<WindowCmd>,
    started: bool,
    pub page: Page,
    wallpaper: Option<ImageId>,
    appear: Spring,
    shown: Option<Page>,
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
            page: Page::Chat,
            wallpaper: None,
            appear: Spring::new(1.0),
            shown: None,
            chat: chat::ChatState::default(),
            models: models::ModelsState::default(),
            pages: pages::PagesState::default(),
            tray: None,
            start_hidden,
            told_tray: false,
            headless: false,
        }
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
        self.chat.load_latest(&self.core);
        self.pages.load(&self.core);
        if self.start_hidden {
            ctx.hide_window();
        }
    }

    fn wallpaper(&mut self, ctx: &mut Context) {
        if self.wallpaper.is_none() {
            let (w, h) = (1920, 1200);
            self.wallpaper = Some(ctx.add_image(w, h, art::wallpaper(w, h)));
        }
        let Some(image) = self.wallpaper else { return };
        let size = ctx.screen.size();
        let aspect = size.x / size.y.max(1.0);
        let img_aspect = 1920.0 / 1200.0;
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
            Msg::Transcript(r) => match { self.chat.transcript_done(); r } {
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

    fn sidebar(&mut self, ctx: &mut Context, rect: Rect) {
        let state = self.core.state.clone();
        let models = &mut self.models;
        let page = &mut self.page;
        Panel::new("sidebar", rect).corner(26.0).padding(12.0).show(ctx, |ui| {
            // Brand.
            ui.horizontal(|ui| {
                let (_, r) = ui.scope(|ui| ui.allocate(vec2(34.0, 34.0)));
                let t = ui.ctx.time;
                art::orb(&mut ui.painter(), r.center(), 11.0, 0.0, t, 0);
                ui.vertical(150.0, |ui| {
                    ui.spacing = 0.0;
                    ui.styled_text("Black Mesa", TextStyle::new(17.0).weight(Weight::Bold), Color::rgb(0.98, 0.95, 0.9));
                    ui.caption("Local AI assistant");
                });
            });
            ui.space(10.0);
            let mut index = Page::ALL.iter().position(|p| p == page).unwrap_or(0);
            if nav_list(ui, &mut index, &Page::NAV) {
                *page = Page::ALL[index];
            }
            // Footer: which model answers.
            let footer = Rect { min: vec2(ui.max_rect.min.x, ui.max_rect.max.y - 96.0), max: ui.max_rect.max };
            ui.in_rect("footer", footer, |ui| {
                ui.spacing = 6.0;
                ui.separator();
                ui.caption("Model");
                models.model_picker(ui, &state);
            });
        });
    }
}

impl App for BlackMesa {
    fn setup(&mut self, ctx: &mut Context) {
        ctx.theme.dark = true;
        ctx.theme.accent = Color::hex(ACCENT);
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

        self.wallpaper(ctx);
        let screen = ctx.screen;
        let sidebar = Rect { min: vec2(MARGIN, MARGIN), max: vec2(MARGIN + SIDEBAR_WIDTH, screen.max.y - MARGIN) };
        let area = Rect { min: vec2(sidebar.max.x + MARGIN, MARGIN), max: screen.max - vec2(MARGIN, MARGIN) };

        // A new page slides up a little and fades in.
        if self.shown != Some(self.page) {
            self.shown = Some(self.page);
            self.appear = Spring::new(0.0);
        }
        let tuning = ctx.tuning(Tuning::new(0.42, 1.0));
        if self.appear.step(1.0, tuning, ctx.dt) {
            ctx.request_repaint();
        }
        let appear = self.appear.value;
        let area = area.translate(vec2(0.0, 10.0 * (1.0 - appear)));

        match self.page {
            Page::Chat => self.chat.show(&self.core, ctx, area, appear),
            Page::Models => {
                let core = &self.core;
                let m = &mut self.models;
                pages::scrolling(ctx, "models", area, appear, "Models", |ui| m.show(core, ui));
            }
            p => {
                let core = &self.core;
                let st = &mut self.pages;
                let title = Page::NAV[Page::ALL.iter().position(|x| *x == p).unwrap_or(0)].1;
                pages::scrolling(ctx, title, area, appear, title, |ui| match p {
                    Page::Pilot => st.pilot(core, ui),
                    Page::Memory => st.memory(core, ui),
                    Page::Reminders => st.reminders(core, ui),
                    _ => st.settings(core, ui),
                });
            }
        }
        self.sidebar(ctx, sidebar);

        // Keep animating while something is alive.
        let tts = &self.core.state.tts;
        if tts.speaking.load(std::sync::atomic::Ordering::Relaxed) || self.chat.busy() || self.models.busy() {
            ctx.request_repaint();
        }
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

/// Renders every page to PNG files without a window (for checking the design).
pub fn snapshot(state: AppState, dir: &str) -> Result<(), String> {
    use rust_glass::headless::Headless;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut host = Headless::new(1180, 780, 1.0)?;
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
        image::save_buffer(format!("{dir}/{name}.png"), &host.pixels(), 1180, 780, image::ColorType::Rgba8)
            .map_err(|e| e.to_string())
    };
    settle(&mut host, &mut app, 2.0);
    app.chat.msgs.clear();
    app.chat.chat_id = None;
    settle(&mut host, &mut app, 0.6);
    save(&host, "1-chat-empty")?;
    let code = "Here is the simplest way:\n\n```python\nwith open(\"notes.txt\") as f:\n    text = f.read()\nprint(text)\n```\n\nThe **with** block closes the file for you.";
    app.chat.msgs = vec![
        crate::store::ChatMsg { role: "user".into(), content: "Remind me to call my mother at seven tonight, and remember that I like short answers.".into(), tools: vec![] },
        crate::store::ChatMsg { role: "assistant".into(), content: "Done! I will remind you at 7:00 PM to call your mother, and I will keep my answers short from now on.".into(), tools: vec!["set_reminder".into(), "remember".into()] },
        crate::store::ChatMsg { role: "user".into(), content: "Show me a quick Python example that reads a file.".into(), tools: vec![] },
        crate::store::ChatMsg { role: "assistant".into(), content: code.into(), tools: vec![] },
    ];
    settle(&mut host, &mut app, 1.0);
    save(&host, "2-chat")?;
    for (i, p) in Page::ALL.iter().enumerate().skip(1) {
        app.page = *p;
        settle(&mut host, &mut app, if *p == Page::Models { 3.0 } else { 1.0 });
        save(&host, &format!("{}-{:?}", i + 2, p).to_lowercase())?;
    }
    Ok(())
}
