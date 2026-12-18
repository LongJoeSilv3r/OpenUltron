//! Pilot: the model looks at the screen and drives the mouse and keyboard, one step at a time.
//!
//! Safety rules, enforced here and not left to the model:
//! - Only the PC itself can start Pilot (never a phone on the network).
//! - By default every action waits for the user's OK. "Auto" still stops and asks before
//!   anything that looks like sending, buying, deleting, installing or posting.
//! - It refuses to type passwords or card numbers.
//! - Pressing Esc twice, or the Stop button, ends the run. At most 30 steps.

use crate::llm;
use crate::state::AppState;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

const MAX_STEPS: usize = 30;
const SHOT_WIDTH: u32 = 1280;

#[derive(Default)]
pub struct Pilot {
    pub running: AtomicBool,
    stop: Arc<AtomicBool>,
    approval: Mutex<Option<oneshot::Sender<bool>>>,
}

impl Pilot {
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(tx) = self.approval.lock().unwrap().take() {
            let _ = tx.send(false);
        }
    }
    pub fn approve(&self, ok: bool) -> bool {
        if let Some(tx) = self.approval.lock().unwrap().take() {
            let _ = tx.send(ok);
            true
        } else {
            false
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
struct Action {
    #[serde(default)]
    thought: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    keys: Option<String>,
    #[serde(default)]
    amount: Option<i32>,
    #[serde(default)]
    summary: Option<String>,
}

const PROMPT: &str = r#"You control a Windows PC to complete the user's goal. Each turn you get a screenshot of the screen.
Reply with ONE JSON object and nothing else:
{"thought": "<what you see and why this step>", "action": "<one of: click, double_click, right_click, type, key, scroll, wait, done>",
 "x": <pixel x in the screenshot, for clicks>, "y": <pixel y>, "text": "<text to type>", "keys": "<keys like enter, ctrl+l, alt+tab, win>",
 "amount": <scroll steps, negative = up>, "summary": "<when done: what you achieved>"}
Rules: one small action per turn. Click a text field before typing into it. Use "done" when the goal is reached or impossible.
Never type passwords, card numbers or other secrets: use "done" and ask the user to do that part."#;

fn emit(s: &AppState, v: Value) {
    let mut v = v;
    v["type"] = json!("pilot");
    s.emit(v);
}

fn set_window_visible(s: &AppState, visible: bool) {
    s.window(if visible { crate::state::WindowCmd::Show } else { crate::state::WindowCmd::Hide });
}

fn capture() -> Result<(String, f64, f64, f64, u32, u32), String> {
    let monitors = xcap::Monitor::all().map_err(|e| e.to_string())?;
    let m = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or(monitors.first())
        .ok_or("No screen found")?;
    let img = m.capture_image().map_err(|e| e.to_string())?;
    let (w, h) = (img.width(), img.height());
    let scale = if w > SHOT_WIDTH { SHOT_WIDTH as f64 / w as f64 } else { 1.0 };
    let (sw, sh) = (((w as f64) * scale) as u32, ((h as f64) * scale) as u32);
    let small = image::imageops::resize(&img, sw, sh, image::imageops::FilterType::Triangle);
    let rgb = image::DynamicImage::ImageRgba8(small).to_rgb8();
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 70)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let ox = m.x().unwrap_or(0) as f64;
    let oy = m.y().unwrap_or(0) as f64;
    // Image, factor back to real pixels, screen origin, screenshot size.
    Ok((b64, 1.0 / scale, ox, oy, sw, sh))
}

fn looks_secret(text: &str) -> bool {
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    let compact: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (13..=19).contains(&digits.len()) && digits.len() == compact.len()
}

fn looks_risky(a: &Action) -> bool {
    let blob = format!("{} {} {}", a.thought, a.text.clone().unwrap_or_default(), a.keys.clone().unwrap_or_default()).to_lowercase();
    ["send", "buy", "pay", "purchase", "checkout", "order", "delete", "remove", "uninstall", "install", "format", "post", "publish", "submit", "transfer", "sign out", "shutdown", "shut down"]
        .iter()
        .any(|w| blob.contains(w))
}

fn parse_action(reply: &str) -> Option<Action> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    serde_json::from_str(&reply[start..=end]).ok()
}

fn parse_key(k: &str) -> Option<enigo::Key> {
    use enigo::Key::*;
    let k = k.trim().to_lowercase();
    Some(match k.as_str() {
        "ctrl" | "control" => Control,
        "alt" => Alt,
        "shift" => Shift,
        "win" | "windows" | "meta" | "super" | "cmd" => Meta,
        "enter" | "return" => Return,
        "tab" => Tab,
        "esc" | "escape" => Escape,
        "backspace" => Backspace,
        "delete" | "del" => Delete,
        "space" => Space,
        "up" => UpArrow,
        "down" => DownArrow,
        "left" => LeftArrow,
        "right" => RightArrow,
        "pageup" => PageUp,
        "pagedown" => PageDown,
        "home" => Home,
        "end" => End,
        "f1" => F1, "f2" => F2, "f3" => F3, "f4" => F4, "f5" => F5, "f6" => F6,
        "f7" => F7, "f8" => F8, "f9" => F9, "f10" => F10, "f11" => F11, "f12" => F12,
        s if s.chars().count() == 1 => Unicode(s.chars().next().unwrap()),
        _ => return std::option::Option::None,
    })
}

fn perform(a: &Action, scale: f64, ox: f64, oy: f64) -> Result<(), String> {
    use enigo::{Axis, Button, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};
    let mut e = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;
    let at = |e: &mut Enigo| -> Result<(), String> {
        let (x, y) = (a.x.ok_or("missing x")?, a.y.ok_or("missing y")?);
        let (rx, ry) = ((x * scale + ox).round() as i32, (y * scale + oy).round() as i32);
        e.move_mouse(rx, ry, Coordinate::Abs).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(80));
        Ok(())
    };
    match a.action.as_str() {
        "click" => {
            at(&mut e)?;
            e.button(Button::Left, Direction::Click).map_err(|e| e.to_string())
        }
        "double_click" => {
            at(&mut e)?;
            e.button(Button::Left, Direction::Click).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(60));
            e.button(Button::Left, Direction::Click).map_err(|e| e.to_string())
        }
        "right_click" => {
            at(&mut e)?;
            e.button(Button::Right, Direction::Click).map_err(|e| e.to_string())
        }
        "type" => e.text(a.text.as_deref().unwrap_or("")).map_err(|e| e.to_string()),
        "key" => {
            let combo = a.keys.clone().unwrap_or_default();
            let keys: Vec<enigo::Key> = combo.split('+').filter_map(parse_key).collect();
            if keys.is_empty() {
                return Err(format!("Unknown keys '{combo}'"));
            }
            for k in &keys[..keys.len() - 1] {
                e.key(*k, Direction::Press).map_err(|e| e.to_string())?;
            }
            e.key(keys[keys.len() - 1], Direction::Click).map_err(|e| e.to_string())?;
            for k in keys[..keys.len() - 1].iter().rev() {
                e.key(*k, Direction::Release).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        "scroll" => {
            if a.x.is_some() && a.y.is_some() {
                at(&mut e)?;
            }
            e.scroll(a.amount.unwrap_or(3), Axis::Vertical).map_err(|e| e.to_string())
        }
        "wait" => {
            std::thread::sleep(Duration::from_secs(2));
            Ok(())
        }
        other => Err(format!("Unknown action '{other}'")),
    }
}

/// Watches for Esc pressed twice within a second, and stops the run.
fn spawn_esc_watch(stop: Arc<AtomicBool>, running: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
        let mut was_down = false;
        let mut last_press: Option<std::time::Instant> = None;
        while running.load(Ordering::SeqCst) {
            let down = unsafe { (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 };
            if down && !was_down {
                let now = std::time::Instant::now();
                if let Some(t) = last_press {
                    if now.duration_since(t) < Duration::from_millis(1000) {
                        stop.store(true, Ordering::SeqCst);
                    }
                }
                last_press = Some(now);
            }
            was_down = down;
            std::thread::sleep(Duration::from_millis(30));
        }
    });
}

pub async fn run(s: AppState, goal: String, model: String, auto: bool) {
    let p = &s.pilot;
    p.stop.store(false, Ordering::SeqCst);
    let alive = Arc::new(AtomicBool::new(true));
    spawn_esc_watch(p.stop.clone(), alive.clone());
    emit(&s, json!({"event":"started","goal":goal,"auto":auto}));

    let mut history: Vec<String> = vec![];
    let mut outcome = json!({"event":"finished","summary":"Stopped after the step limit."});

    for step in 1..=MAX_STEPS {
        if p.stop.load(Ordering::SeqCst) {
            outcome = json!({"event":"stopped","summary":"Stopped."});
            break;
        }
        // Hide Black Mesa so the screenshot shows the user's screen, not this app.
        set_window_visible(&s, false);
        tokio::time::sleep(Duration::from_millis(350)).await;
        let shot = tokio::task::spawn_blocking(capture).await.map_err(|e| e.to_string()).and_then(|r| r);
        set_window_visible(&s, true);
        let (b64, scale, ox, oy, sw, sh) = match shot {
            Ok(v) => v,
            Err(e) => {
                outcome = json!({"event":"error","summary":format!("Could not capture the screen: {e}")});
                break;
            }
        };
        emit(&s, json!({"event":"thinking","step":step}));

        let recent = history.iter().rev().take(8).rev().cloned().collect::<Vec<_>>().join("\n");
        let user_text = format!(
            "Goal: {goal}\nScreenshot size: {sw}x{sh} pixels.\nSteps so far:\n{}",
            if recent.is_empty() { "(none)".to_string() } else { recent }
        );
        let messages = vec![
            json!({"role":"system","content":PROMPT}),
            json!({"role":"user","content":[
                {"type":"text","text":user_text},
                {"type":"image_url","image_url":{"url":format!("data:image/jpeg;base64,{b64}")}}
            ]}),
        ];
        if step == 1 {
            if let Err(e) = crate::models::ensure_loaded(&s, &model).await {
                outcome = json!({"event":"error","summary":format!("Could not load the model: {e}")});
                break;
            }
        }
        let reply = match llm::complete(&s.http, &model, messages).await {
            Ok(r) => r,
            Err(e) => {
                outcome = json!({"event":"error","summary":e});
                break;
            }
        };
        if p.stop.load(Ordering::SeqCst) {
            outcome = json!({"event":"stopped","summary":"Stopped."});
            break;
        }
        let Some(a) = parse_action(&reply) else {
            history.push(format!("{step}. (reply was not valid JSON)"));
            emit(&s, json!({"event":"note","step":step,"text":"The model's reply wasn't a valid action; asking again."}));
            continue;
        };
        emit(&s, json!({"event":"step","step":step,"thought":a.thought,"action":a.action,"x":a.x,"y":a.y,"text":a.text,"keys":a.keys}));

        if a.action == "done" {
            outcome = json!({"event":"finished","summary":a.summary.clone().unwrap_or(a.thought.clone())});
            break;
        }
        if a.action == "type" && looks_secret(a.text.as_deref().unwrap_or("")) {
            outcome = json!({"event":"error","summary":"Pilot refused to type what looks like a card number. Please do that part yourself."});
            break;
        }
        if a.thought.to_lowercase().contains("password") && a.action == "type" {
            outcome = json!({"event":"error","summary":"Pilot refused to type a password. Please do that part yourself."});
            break;
        }

        let needs_ok = !auto || looks_risky(&a);
        if needs_ok {
            let (tx, rx) = oneshot::channel();
            *p.approval.lock().unwrap() = Some(tx);
            emit(&s, json!({"event":"approve","step":step,"risky":looks_risky(&a)}));
            let ok = rx.await.unwrap_or(false);
            if !ok || p.stop.load(Ordering::SeqCst) {
                outcome = json!({"event":"stopped","summary":"You declined that step, so Pilot stopped."});
                break;
            }
        }

        set_window_visible(&s, false);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let act = a.clone();
        let res = tokio::task::spawn_blocking(move || perform(&act, scale, ox, oy)).await.map_err(|e| e.to_string()).and_then(|r| r);
        tokio::time::sleep(Duration::from_millis(700)).await;
        let desc = match &a.action[..] {
            "type" => format!("typed \"{}\"", a.text.clone().unwrap_or_default()),
            "key" => format!("pressed {}", a.keys.clone().unwrap_or_default()),
            "click" | "double_click" | "right_click" => format!("{} at ({}, {})", a.action, a.x.unwrap_or(0.0), a.y.unwrap_or(0.0)),
            other => other.to_string(),
        };
        match res {
            Ok(()) => history.push(format!("{step}. {desc} - {}", a.thought)),
            Err(e) => {
                history.push(format!("{step}. FAILED {desc}: {e}"));
                emit(&s, json!({"event":"note","step":step,"text":format!("That action failed: {e}")}));
            }
        }
    }

    alive.store(false, Ordering::SeqCst);
    set_window_visible(&s, true);
    p.running.store(false, Ordering::SeqCst);
    *p.approval.lock().unwrap() = None;
    emit(&s, outcome);
}
