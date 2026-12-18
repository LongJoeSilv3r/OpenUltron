//! Pilot, Memory, Reminders and Settings pages.

use rust_glass::input::Key;
use rust_glass::prelude::*;
use serde_json::{json, Value};

use super::{Core, Msg};
use crate::tts::VOICES;

/// A page with a title and a scrolling column of sections.
pub fn scrolling(ctx: &mut Context, id: &str, area: Rect, appear: f32, title: &str, f: impl FnOnce(&mut Ui)) {
    region(ctx, ("page", id), area, |ui| {
        ui.opacity = appear;
        ScrollArea::new().fade(30.0, 30.0).insets(18.0, 30.0).show(ui, |ui| {
            ui.max_rect.max.x -= 18.0;
            ui.spacing = 14.0;
            let style = TextStyle::new(ui.ctx.theme.title_size + 6.0).weight(Weight::Bold);
            let layout = ui.layout_text(title, &style);
            let rect = ui.allocate(layout.size);
            let mut p = ui.painter();
            p.shadow(rect.expand2(vec2(12.0, 4.0)), 14.0, 18.0, Color::black(0.35));
            p.text(rect.min, &layout, Color::rgb(0.98, 0.95, 0.90));
            f(ui);
        });
    });
}

#[derive(Default)]
pub struct PagesState {
    loaded: bool,
    // Pilot
    goal: String,
    auto: bool,
    log: Vec<(String, String)>,
    waiting: bool,
    risky: bool,
    // Memory
    mem_input: String,
    // Reminders
    rem_text: String,
    rem_when: String,
    // Settings
    prompt: String,
    studio_url: String,
    studio_voices: Vec<(String, String)>,
    studio_error: Option<String>,
    studio_loading: bool,
    voice_install: Option<(String, f32)>,
    qr: Option<(String, ImageId)>,
}

impl PagesState {
    pub fn load(&mut self, core: &Core) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let st = core.state.store.read(|db| db.settings.clone());
        self.prompt = st.system_prompt.unwrap_or_default();
        self.studio_url = st.studio_url;
        if st.voice_engine == "studio" {
            self.refresh_studio(core);
        }
    }

    fn refresh_studio(&mut self, core: &Core) {
        self.studio_loading = true;
        let s = core.state.clone();
        let url = self.studio_url.clone();
        core.spawn(async move { Some(Msg::StudioVoices(crate::tts::studio_voices(&s.http, &url).await)) });
    }

    pub fn on_studio_voices(&mut self, r: Result<Vec<(String, String)>, String>) {
        self.studio_loading = false;
        match r {
            Ok(v) => {
                self.studio_voices = v;
                self.studio_error = None;
            }
            Err(e) => self.studio_error = Some(e),
        }
    }

    pub fn on_event(&mut self, _core: &Core, ctx: &mut Context, v: &Value) {
        match v["type"].as_str().unwrap_or("") {
            "pilot" => {
                let ev = v["event"].as_str().unwrap_or("");
                match ev {
                    "started" => {
                        self.log.clear();
                        self.log.push(("Goal".into(), v["goal"].as_str().unwrap_or("").into()));
                    }
                    "thinking" => {}
                    "step" => {
                        let action = v["action"].as_str().unwrap_or("");
                        let detail = match action {
                            "click" | "double_click" | "right_click" => format!("{action} at {}, {}", v["x"], v["y"]),
                            "type" => format!("type “{}”", v["text"].as_str().unwrap_or("")),
                            "key" => format!("press {}", v["keys"].as_str().unwrap_or("")),
                            other => other.to_string(),
                        };
                        self.log.push((format!("Step {}", v["step"]), format!("{} → {detail}", v["thought"].as_str().unwrap_or(""))));
                    }
                    "note" => self.log.push(("Note".into(), v["text"].as_str().unwrap_or("").into())),
                    "approve" => {
                        self.waiting = true;
                        self.risky = v["risky"].as_bool().unwrap_or(false);
                    }
                    "finished" | "stopped" | "error" => {
                        self.waiting = false;
                        let s = v["summary"].as_str().unwrap_or("").to_string();
                        self.log.push((if ev == "error" { "Problem".into() } else { "Done".into() }, s.clone()));
                        ctx.toast(Some(if ev == "error" { Icon::Warning } else { Icon::Check }), s);
                    }
                    _ => {}
                }
            }
            "voice_install" => {
                if let Some(e) = v["error"].as_str() {
                    self.voice_install = None;
                    ctx.toast(Some(Icon::Warning), format!("Voice pack: {e}"));
                } else if v["done"].as_bool() == Some(true) {
                    self.voice_install = None;
                    ctx.toast(Some(Icon::Check), "Voice pack installed");
                } else {
                    let label = v["label"].as_str().unwrap_or("Downloading").to_string();
                    self.voice_install = Some((label, v["percent"].as_f64().unwrap_or(0.0) as f32));
                }
            }
            _ => {}
        }
    }

    pub fn pilot(&mut self, core: &Core, ui: &mut Ui) {
        ui.caption("Pilot looks at your screen and uses the mouse and keyboard to do a task for you. It asks before each step unless you turn on Auto, and it always asks before anything risky. Press Esc twice to stop it at any time.");
        let running = core.state.pilot.running.load(std::sync::atomic::Ordering::Relaxed);
        let mut start = false;
        let mut stop = false;
        let mut answer: Option<bool> = None;
        section(ui, "Task", |ui| {
            let w = ui.available_width();
            ui.add(TextEdit::new(&mut self.goal).hint("e.g. Open Notepad and write a shopping list: eggs, milk, bread").rows(2).width(w));
            ui.horizontal(|ui| {
                ui.add(Toggle::new(&mut self.auto).label("Auto (don't ask for safe steps)"));
                if running {
                    if ui.add(Button::new("Stop").icon(Icon::Close).tinted(Color::RED)).clicked() {
                        stop = true;
                    }
                } else if ui.add(Button::new("Start").icon(Icon::Play).prominent()).clicked() {
                    start = true;
                }
            });
            let model = core.state.store.read(|db| db.settings.pilot_model.clone().or(db.settings.default_model.clone()));
            ui.caption(&format!(
                "Uses {}. Pilot works best with a vision model (marked with an eye on the Models page).",
                model.as_deref().unwrap_or("the model chosen in the sidebar")
            ));
        });
        if self.waiting {
            section(ui, if self.risky { "This step looks risky. Allow it?" } else { "Allow the next step?" }, |ui| {
                if let Some((_, last)) = self.log.last() {
                    ui.label(last);
                }
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Allow").icon(Icon::Check).prominent()).clicked() {
                        answer = Some(true);
                    }
                    if ui.add(Button::new("Stop here").icon(Icon::Close)).clicked() {
                        answer = Some(false);
                    }
                });
            });
        }
        if !self.log.is_empty() {
            section(ui, "What Pilot did", |ui| {
                ui.spacing = 6.0;
                for (k, v) in &self.log {
                    ui.horizontal(|ui| {
                        ui.vertical(80.0, |ui| ui.caption(k));
                        ui.label(v);
                    });
                }
            });
        }
        if start && !self.goal.trim().is_empty() {
            let model = core.state.store.read(|db| db.settings.pilot_model.clone().or(db.settings.default_model.clone()));
            match model {
                Some(m) => {
                    core.state.rt.spawn(crate::pilot::run(core.state.clone(), self.goal.trim().to_string(), m, self.auto));
                }
                None => ui.ctx.toast(Some(Icon::Warning), "Pick a model first."),
            }
        }
        if stop {
            core.state.pilot.request_stop();
        }
        if let Some(ok) = answer {
            self.waiting = false;
            core.state.pilot.approve(ok);
        }
    }

    pub fn memory(&mut self, core: &Core, ui: &mut Ui) {
        ui.caption("Things Black Mesa remembers about you. It adds to this when you say “remember…”, and uses it in every chat.");
        let mems = core.state.store.read(|db| db.memories.clone());
        let mut remove: Option<String> = None;
        let mut add = false;
        section(ui, "Add something", |ui| {
            ui.horizontal(|ui| {
                let w = ui.available_width() - 90.0;
                let r = ui.add(TextEdit::new(&mut self.mem_input).hint("e.g. I prefer short answers").width(w));
                if r.focused && ui.ctx.input.keys.iter().any(|k| k.0 == Key::Enter) {
                    add = true;
                }
                if ui.add(Button::new("Add").prominent()).clicked() {
                    add = true;
                }
            });
        });
        section(ui, &format!("Remembered ({})", mems.len()), |ui| {
            ui.spacing = 4.0;
            if mems.is_empty() {
                ui.caption("Nothing yet.");
            }
            for (i, m) in mems.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                SettingsRow::new(&m.text).show(ui, |ui| {
                    if ui.add(Button::icon_only(Icon::Trash).small().plain()).clicked() {
                        remove = Some(m.id.clone());
                    }
                });
            }
        });
        if add && !self.mem_input.trim().is_empty() {
            crate::llm::add_memory(&core.state, self.mem_input.trim());
            self.mem_input.clear();
        }
        if let Some(id) = remove {
            core.state.store.write(|db| db.memories.retain(|m| m.id != id));
        }
    }

    pub fn reminders(&mut self, core: &Core, ui: &mut Ui) {
        ui.caption("Reminders pop up on this PC and are read aloud, even when the window is closed (Black Mesa keeps running in the tray). You can also just say “remind me to … at …” in chat.");
        let mut list = core.state.store.read(|db| db.reminders.clone());
        list.sort_by(|a, b| a.due.cmp(&b.due));
        let mut remove: Option<String> = None;
        let mut add = false;
        section(ui, "New reminder", |ui| {
            let w = ui.available_width();
            ui.add(TextEdit::new(&mut self.rem_text).hint("What to remind you about").width(w));
            ui.horizontal(|ui| {
                ui.add(TextEdit::new(&mut self.rem_when).hint("When: 2026-12-19 09:00, or 18:30").width(w - 110.0));
                if ui.add(Button::new("Add").prominent()).clicked() {
                    add = true;
                }
            });
        });
        section(ui, "Upcoming", |ui| {
            ui.spacing = 4.0;
            let upcoming: Vec<_> = list.iter().filter(|r| !r.fired).collect();
            if upcoming.is_empty() {
                ui.caption("Nothing scheduled.");
            }
            for (i, r) in upcoming.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                SettingsRow::new(&r.text).icon(Icon::Bell, Color::hex(0xff8a1f)).show(ui, |ui| {
                    ui.caption(&pretty_time(&r.due));
                    if ui.add(Button::icon_only(Icon::Trash).small().plain()).clicked() {
                        remove = Some(r.id.clone());
                    }
                });
            }
        });
        let past: Vec<_> = list.iter().filter(|r| r.fired).collect();
        if !past.is_empty() {
            section(ui, "Done", |ui| {
                ui.spacing = 4.0;
                for r in past.iter().rev().take(20) {
                    SettingsRow::new(&r.text).show(ui, |ui| {
                        ui.caption(&pretty_time(&r.due));
                        if ui.add(Button::icon_only(Icon::Trash).small().plain()).clicked() {
                            remove = Some(r.id.clone());
                        }
                    });
                }
            });
        }
        if add && !self.rem_text.trim().is_empty() {
            match crate::llm::add_reminder(&core.state, self.rem_text.trim(), self.rem_when.trim()) {
                Ok(r) => {
                    ui.ctx.toast(Some(Icon::Bell), format!("Reminder set for {}", pretty_time(&r.due)));
                    self.rem_text.clear();
                    self.rem_when.clear();
                }
                Err(e) => ui.ctx.toast(Some(Icon::Warning), e),
            }
        }
        if let Some(id) = remove {
            core.state.store.write(|db| db.reminders.retain(|r| r.id != id));
        }
    }

    pub fn settings(&mut self, core: &Core, ui: &mut Ui) {
        let mut st = core.state.store.read(|db| db.settings.clone());
        let before = serde_json::to_string(&st).unwrap_or_default();
        let mut test_voice = false;
        let mut install_voice = false;
        let mut refresh_studio = false;

        section(ui, "Voice", |ui| {
            ui.spacing = 6.0;
            SettingsRow::new("Speak replies aloud").icon(Icon::Volume, Color::hex(0xff8a1f)).show(ui, |ui| {
                ui.add(Toggle::new(&mut st.tts));
            });
            ui.separator();
            let mut engine = if st.voice_engine == "studio" { 1 } else { 0 };
            SettingsRow::new("Voice engine").icon(Icon::Music, Color::PINK).show(ui, |_| {});
            let w = ui.available_width().min(420.0);
            if ui.add(Segmented::new(&mut engine, &["Built-in natural voice (Kokoro)", "Voice Studio"]).width(w)).changed() && engine == 1 {
                refresh_studio = true;
            }
            st.voice_engine = if engine == 1 { "studio".into() } else { "kokoro".into() };
            ui.separator();
            if engine == 0 {
                let names: Vec<String> = VOICES.iter().map(|v| format!("{} · {}", v.1, v.2)).collect();
                let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                let mut idx = VOICES.iter().position(|v| v.0 == st.voice_sid).unwrap_or(0);
                SettingsRow::new("Voice").icon(Icon::User, Color::INDIGO).show(ui, |ui| {
                    if ComboBox::new(&mut idx, &refs).width(300.0).show(ui) {
                        test_voice = true;
                    }
                });
                st.voice_sid = VOICES[idx].0;
                if !core.state.tts.installed() {
                    ui.caption("The natural voice isn't installed yet. Install the voice pack below (about 510 MB, kept on this drive).");
                }
            } else {
                ui.caption("Uses the voices you cloned or designed in Voice Studio. Keep Voice Studio open while you use Black Mesa; if it's closed, Black Mesa uses its built-in voice instead.");
                let names: Vec<String> = self.studio_voices.iter().map(|v| v.1.clone()).collect();
                let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                SettingsRow::new("Voice Studio voice").icon(Icon::User, Color::INDIGO).show(ui, |ui| {
                    if self.studio_loading {
                        ui.spinner();
                    } else if refs.is_empty() {
                        ui.caption("No voices found");
                    } else {
                        let mut idx = self.studio_voices.iter().position(|v| v.0 == st.studio_voice).unwrap_or(0);
                        if ComboBox::new(&mut idx, &refs).width(260.0).show(ui) {
                            test_voice = true;
                        }
                        st.studio_voice = self.studio_voices[idx].0.clone();
                    }
                    if ui.add(Button::icon_only(Icon::Forward).small().plain()).clicked() {
                        refresh_studio = true;
                    }
                });
                if let Some(e) = &self.studio_error {
                    ui.caption(&format!("⚠ {e}"));
                }
                ui.horizontal(|ui| {
                    ui.caption("Address");
                    let r = ui.add(TextEdit::new(&mut self.studio_url).width(240.0));
                    if r.changed {
                        st.studio_url = self.studio_url.clone();
                    }
                });
            }
            ui.separator();
            SettingsRow::new("Speed").icon(Icon::Forward, Color::GREEN).show(ui, |ui| {
                ui.add(Slider::new(&mut st.voice_speed, 0.7..=1.4).width(200.0));
                ui.caption(&format!("{:.2}×", st.voice_speed));
            });
            ui.horizontal(|ui| {
                if ui.add(Button::new("Test voice").icon(Icon::Play)).clicked() {
                    test_voice = true;
                }
                let ready = crate::voice::installed(&core.state) && core.state.tts.installed();
                match &self.voice_install {
                    Some((label, pct)) => {
                        ui.vertical(180.0, |ui| ui.add(ProgressBar::new(pct / 100.0)));
                        ui.caption(&format!("{label} {:.0}%", pct));
                    }
                    None if !ready => {
                        if ui.add(Button::new("Install voice pack").icon(Icon::Download).prominent()).clicked() {
                            install_voice = true;
                        }
                    }
                    None => {
                        ui.caption("✓ Voice pack installed (speech recognition + natural voice)");
                    }
                }
            });
        });

        section(ui, "Look", |ui| {
            SettingsRow::new("Glass: clear to frosted").icon(Icon::Drop, Color::TEAL).show(ui, |ui| {
                if ui.add(Slider::new(&mut st.glass_tint, 0.0..=1.0).width(200.0)).changed() {
                    ui.ctx.theme.glass_tint = st.glass_tint;
                }
            });
            ui.caption("Interface colour");
            ui.horizontal(|ui| {
                for (name, hex) in super::hud::ACCENTS {
                    let r = ui.allocate_response(vec2(34.0, 34.0), Sense::Click);
                    let c = Color::hex(hex);
                    let on = super::hud::parse_hex(&st.accent) == hex;
                    let mut p = ui.painter();
                    p.shadow(r.rect.shrink(4.0), 13.0, 10.0, c.fade(0.5));
                    p.fill(r.rect.shrink(4.0), 13.0, c);
                    if on || r.hovered() {
                        p.stroke(r.rect, 17.0, 2.0, Color::WHITE.fade(if on { 1.0 } else { 0.5 }));
                    }
                    if r.clicked() {
                        st.accent = format!("#{hex:06x}");
                        ui.ctx.toast(Some(Icon::Check), name.to_string());
                    }
                    ui.space(4.0);
                }
            });
        });

        let mut lan_toggle: Option<bool> = None;
        section(ui, "Phone and other devices", |ui| {
            ui.spacing = 6.0;
            let mut on = st.lan_enabled;
            SettingsRow::new("Allow devices on my Wi-Fi").icon(Icon::Phone, Color::GREEN).show(ui, |ui| {
                if ui.add(Toggle::new(&mut on)).changed() {
                    lan_toggle = Some(on);
                }
            });
            if st.lan_enabled {
                if let Some(url) = crate::server::lan_url(&core.state) {
                    if self.qr.as_ref().map(|q| &q.0) != Some(&url) {
                        if let Some((rgba, n)) = qr_rgba(&url) {
                            if let Some((_, old)) = self.qr.take() {
                                ui.ctx.remove_image(old);
                            }
                            let id = ui.ctx.add_image(n, n, rgba);
                            self.qr = Some((url.clone(), id));
                        }
                    }
                    ui.caption("Scan with your phone's camera, or open this link on a device on the same Wi-Fi:");
                    ui.horizontal(|ui| {
                        if let Some((_, id)) = &self.qr {
                            ui.image(*id, vec2(170.0, 170.0), 12.0);
                        }
                        ui.vertical(300.0, |ui| {
                            ui.label(&url);
                            if ui.add(Button::new("Copy link").icon(Icon::Copy).small()).clicked() {
                                ui.ctx.copy_text(url.clone());
                                ui.ctx.toast(Some(Icon::Copy), "Link copied");
                            }
                            ui.caption("The link carries a private key. Pilot and settings stay PC-only.");
                        });
                    });
                }
            }
        });

        let mut save_prompt = false;
        section(ui, "Assistant", |ui| {
            ui.caption("Extra instructions for every chat (optional).");
            let w = ui.available_width();
            ui.add(TextEdit::new(&mut self.prompt).hint("e.g. Answer briefly. Call me Joe.").rows(4).width(w));
            if ui.add(Button::new("Save instructions")).clicked() {
                save_prompt = true;
            }
        });
        section(ui, "About", |ui| {
            ui.caption(&format!(
                "Black Mesa {} · data in {}",
                env!("CARGO_PKG_VERSION"),
                core.state.data_dir.display()
            ));
        });

        if save_prompt {
            st.system_prompt = Some(self.prompt.trim().to_string()).filter(|s| !s.is_empty());
            ui.ctx.toast(Some(Icon::Check), "Saved");
        }
        if serde_json::to_string(&st).unwrap_or_default() != before {
            core.state.store.write(|db| db.settings = st.clone());
        }
        if let Some(on) = lan_toggle {
            core.state.store.write(|db| db.settings.lan_enabled = on);
            let s = core.state.clone();
            core.spawn(async move {
                crate::server::apply_lan(&s).await.err().map(|e| Msg::Toast(format!("Phone access: {e}")))
            });
        }
        if refresh_studio {
            self.refresh_studio(core);
        }
        if test_voice {
            core.state.tts.speak("Hi! This is how I'll sound when I talk to you.", core.state.voice());
        }
        if install_voice {
            self.voice_install = Some(("Starting".into(), 0.0));
            let s = core.state.clone();
            core.spawn(async move {
                crate::voice::install(s.clone()).await.err().map(|e| {
                    s.emit(json!({"type":"voice_install","error":e}));
                    Msg::Toast("Voice pack install failed".into())
                })
            });
        }
    }
}

fn pretty_time(rfc: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc)
        .map(|d| d.with_timezone(&chrono::Local).format("%a %d %b, %H:%M").to_string())
        .unwrap_or_else(|_| rfc.to_string())
}

/// A QR code as RGBA pixels on a light background.
fn qr_rgba(url: &str) -> Option<(Vec<u8>, u32)> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let img = code.render::<image::Luma<u8>>().quiet_zone(true).min_dimensions(340, 340).build();
    let n = img.width().min(img.height());
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let v = img.get_pixel(x, y).0[0];
            let (r, g, b) = if v < 128 { (11, 11, 12) } else { (243, 239, 230) };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Some((rgba, n))
}
