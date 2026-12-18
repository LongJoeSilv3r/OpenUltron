//! The local web server. The PC window and phones on the Wi-Fi both use it.
//!   127.0.0.1:47800  this PC only, full access (including Pilot)
//!   0.0.0.0:47801    phones and other devices, only when turned on, needs the pairing key,
//!                    and can never start Pilot or change network settings

use crate::state::{AppState, LAN_PORT};
use crate::{llm, pilot, voice};
use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use futures_util::Stream;
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use tokio_stream::wrappers::{BroadcastStream, ReceiverStream};
use tokio_stream::StreamExt;

#[derive(RustEmbed)]
#[folder = "web/"]
struct Ui;

#[derive(Clone, Copy)]
pub struct Remote(pub bool);

type Res = Result<Response, (StatusCode, String)>;

fn bad(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}
fn forbidden() -> (StatusCode, String) {
    (StatusCode::FORBIDDEN, "This works only on the PC itself.".into())
}

pub fn router(state: AppState, remote: bool) -> Router {
    let api = Router::new()
        .route("/api/status", get(status))
        .route("/api/models", get(models))
        .route("/api/chat", post(chat))
        .route("/api/events", get(events))
        .route("/api/settings", get(get_settings).post(set_settings))
        .route("/api/memory", get(list_memory).post(add_memory))
        .route("/api/memory/{id}", delete(del_memory))
        .route("/api/reminders", get(list_reminders).post(add_reminder))
        .route("/api/reminders/{id}", delete(del_reminder))
        .route("/api/voice/install", post(voice_install))
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/tts", post(tts_wav))
        .route("/api/pilot/start", post(pilot_start))
        .route("/api/pilot/approve", post(pilot_approve))
        .route("/api/pilot/stop", post(pilot_stop))
        .route("/api/lan", get(lan_info).post(lan_set));
    let mut app = api.fallback(static_file).layer(Extension(Remote(remote))).with_state(state.clone());
    if remote {
        app = app.layer(middleware::from_fn_with_state(state, lan_auth));
    }
    app.layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024))
}

/// Phones must present the pairing key once (?key=...), then a cookie remembers them.
async fn lan_auth(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let key = s.store.read(|db| db.settings.lan_key.clone());
    let from_query = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("key=")))
        .map(|k| k.to_string());
    let from_cookie = req
        .headers()
        .get(header::COOKIE)
        .and_then(|c| c.to_str().ok())
        .and_then(|c| c.split(';').find_map(|kv| kv.trim().strip_prefix("bm_key=")))
        .map(|k| k.to_string());
    if from_cookie.as_deref() == Some(key.as_str()) {
        return next.run(req).await;
    }
    if from_query.as_deref() == Some(key.as_str()) {
        let mut res = next.run(req).await;
        let cookie = format!("bm_key={key}; Path=/; Max-Age=31536000; SameSite=Strict; HttpOnly");
        if let Ok(v) = cookie.parse() {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
        return res;
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<body style='background:#0b0b0c;color:#ddd;font:16px system-ui;padding:2rem'><h2>Black Mesa</h2><p>Scan the QR code in Black Mesa → Settings → Phone access on your PC to connect.</p></body>",
    )
        .into_response()
}

async fn static_file(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Ui::get(path).or_else(|| Ui::get("index.html")) {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or(mime_guess::mime::TEXT_HTML);
            ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, "no-cache".to_string())], f.data.into_owned()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn status(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>) -> Json<Value> {
    let (_, providers) = llm::list_models(&s.http).await;
    Json(json!({
        "providers": providers,
        "voice_installed": voice::installed(&s),
        "tts_installed": s.tts.installed(),
        "remote": remote,
        "pilot_running": s.pilot.running.load(Ordering::SeqCst),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn models(State(s): State<AppState>) -> Json<Value> {
    let (models, providers) = llm::list_models(&s.http).await;
    Json(json!({"models": models, "providers": providers}))
}

#[derive(Deserialize)]
struct ChatReq {
    model: String,
    messages: Vec<Value>,
}

async fn chat(State(s): State<AppState>, Json(req): Json<ChatReq>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    // Only plain user/assistant text comes from the browser; tool plumbing stays server-side.
    let history: Vec<Value> = req
        .messages
        .into_iter()
        .filter(|m| matches!(m["role"].as_str(), Some("user") | Some("assistant")))
        .map(|m| json!({"role": m["role"], "content": m["content"].as_str().unwrap_or("")}))
        .collect();
    tokio::spawn(llm::chat(s, req.model, history, tx));
    let stream = ReceiverStream::new(rx).map(|ev| Ok(Event::default().data(serde_json::to_string(&ev).unwrap_or_default())));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn events(State(s): State<AppState>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = s.events.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|r| r.ok()).map(|v| Ok(Event::default().data(v.to_string())));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn get_settings(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>) -> Json<Value> {
    let mut v = s.store.read(|db| serde_json::to_value(&db.settings).unwrap_or(json!({})));
    if let Some(o) = v.as_object_mut() {
        o.remove("lan_key");
    }
    v["remote"] = json!(remote);
    Json(v)
}

async fn set_settings(State(s): State<AppState>, Json(v): Json<Value>) -> Json<Value> {
    s.store.write(|db| {
        let st = &mut db.settings;
        if let Some(x) = v.get("default_model") {
            st.default_model = x.as_str().map(String::from);
        }
        if let Some(x) = v.get("pilot_model") {
            st.pilot_model = x.as_str().map(String::from);
        }
        if let Some(x) = v.get("tts").and_then(|x| x.as_bool()) {
            st.tts = x;
        }
        if let Some(x) = v.get("voice_name") {
            st.voice_name = x.as_str().map(String::from);
        }
        if let Some(x) = v.get("system_prompt") {
            st.system_prompt = x.as_str().map(String::from);
        }
    });
    Json(json!({"ok": true}))
}

async fn list_memory(State(s): State<AppState>) -> Json<Value> {
    Json(json!(s.store.read(|db| db.memories.clone())))
}
async fn add_memory(State(s): State<AppState>, Json(v): Json<Value>) -> Res {
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Err(bad("Write something to remember."));
    }
    Ok(Json(json!(llm::add_memory(&s, &text))).into_response())
}
async fn del_memory(State(s): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    s.store.write(|db| db.memories.retain(|m| m.id != id));
    s.emit(json!({"type":"memory_changed"}));
    Json(json!({"ok": true}))
}

async fn list_reminders(State(s): State<AppState>) -> Json<Value> {
    let mut list = s.store.read(|db| db.reminders.clone());
    list.sort_by(|a, b| a.due.cmp(&b.due));
    Json(json!(list))
}
async fn add_reminder(State(s): State<AppState>, Json(v): Json<Value>) -> Res {
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    let when = v["when"].as_str().unwrap_or("");
    if text.is_empty() {
        return Err(bad("Write what to be reminded about."));
    }
    llm::add_reminder(&s, &text, when).map(|r| Json(json!(r)).into_response()).map_err(bad)
}
async fn del_reminder(State(s): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    s.store.write(|db| db.reminders.retain(|r| r.id != id));
    s.emit(json!({"type":"reminders_changed"}));
    Json(json!({"ok": true}))
}

async fn voice_install(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>) -> Res {
    if remote {
        return Err(forbidden());
    }
    tokio::spawn(async move {
        if let Err(e) = voice::install(s.clone()).await {
            s.emit(json!({"type":"voice_install","error":e}));
        }
    });
    Ok(Json(json!({"started": true})).into_response())
}

async fn voice_transcribe(State(s): State<AppState>, body: Bytes) -> Res {
    if body.len() < 100 {
        return Err(bad("No audio received."));
    }
    let text = voice::transcribe(&s, body.to_vec()).await.map_err(bad)?;
    Ok(Json(json!({"text": text})).into_response())
}

/// Natural Kokoro speech as a WAV file, so phones sound the same as the PC.
async fn tts_wav(State(s): State<AppState>, Json(v): Json<Value>) -> Res {
    let text = v["text"].as_str().unwrap_or("").chars().take(2000).collect::<String>();
    if text.trim().is_empty() {
        return Err(bad("Nothing to say."));
    }
    let voice = s.voice();
    let s2 = s.clone();
    let wav = tokio::task::spawn_blocking(move || s2.tts.synth_wav(&text, voice))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| bad("The natural voice is not installed yet."))?;
    Ok(([(header::CONTENT_TYPE, "audio/wav")], wav).into_response())
}

#[derive(Deserialize)]
struct PilotReq {
    goal: String,
    model: String,
    #[serde(default)]
    auto: bool,
}

async fn pilot_start(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>, Json(req): Json<PilotReq>) -> Res {
    if remote {
        return Err(forbidden());
    }
    if req.goal.trim().is_empty() {
        return Err(bad("Tell Pilot what to do."));
    }
    if s.pilot.running.swap(true, Ordering::SeqCst) {
        return Err(bad("Pilot is already running."));
    }
    s.store.write(|db| db.settings.pilot_model = Some(req.model.clone()));
    tokio::spawn(pilot::run(s.clone(), req.goal, req.model, req.auto));
    Ok(Json(json!({"started": true})).into_response())
}

async fn pilot_approve(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>, Json(v): Json<Value>) -> Res {
    if remote {
        return Err(forbidden());
    }
    let ok = v["ok"].as_bool().unwrap_or(false);
    Ok(Json(json!({"delivered": s.pilot.approve(ok)})).into_response())
}

// Stopping is allowed from anywhere: a phone can always pull the brake.
async fn pilot_stop(State(s): State<AppState>) -> Json<Value> {
    s.pilot.request_stop();
    Json(json!({"ok": true}))
}

pub fn lan_url(s: &AppState) -> Option<String> {
    let ip = local_ip_address::local_ip().ok()?;
    let key = s.store.read(|db| db.settings.lan_key.clone());
    Some(format!("http://{ip}:{LAN_PORT}/?key={key}"))
}

async fn lan_info(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>) -> Res {
    if remote {
        return Err(forbidden());
    }
    let enabled = s.store.read(|db| db.settings.lan_enabled);
    let url = lan_url(&s);
    let qr = url.as_ref().and_then(|u| {
        qrcode::QrCode::new(u.as_bytes()).ok().map(|c| {
            c.render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .dark_color(qrcode::render::svg::Color("#0b0b0c"))
                .light_color(qrcode::render::svg::Color("#f3efe6"))
                .build()
        })
    });
    Ok(Json(json!({"enabled": enabled, "url": url, "qr_svg": qr})).into_response())
}

async fn lan_set(State(s): State<AppState>, Extension(Remote(remote)): Extension<Remote>, Json(v): Json<Value>) -> Res {
    if remote {
        return Err(forbidden());
    }
    let enable = v["enabled"].as_bool().unwrap_or(false);
    if v["new_key"].as_bool().unwrap_or(false) {
        s.store.write(|db| db.settings.lan_key = crate::store::new_key());
    }
    s.store.write(|db| db.settings.lan_enabled = enable);
    apply_lan(&s).await.map_err(bad)?;
    lan_info(State(s), Extension(Remote(false))).await
}

/// Starts or stops the network listener to match the setting.
pub async fn apply_lan(s: &AppState) -> Result<(), String> {
    if let Some(h) = s.lan_task.lock().unwrap().take() {
        h.abort();
    }
    if !s.store.read(|db| db.settings.lan_enabled) {
        return Ok(());
    }
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", LAN_PORT))
        .await
        .map_err(|e| format!("Could not open port {LAN_PORT} for phones: {e}"))?;
    let app = router(s.clone(), true);
    let h = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    *s.lan_task.lock().unwrap() = Some(h);
    Ok(())
}

/// Fires due reminders: a Windows notification plus a live event (spoken by open screens).
pub async fn reminder_loop(s: AppState) {
    loop {
        let now = chrono::Local::now();
        let due: Vec<crate::store::Reminder> = s.store.write(|db| {
            let mut out = vec![];
            for r in db.reminders.iter_mut().filter(|r| !r.fired) {
                if llm::parse_when(&r.due).map(|d| d <= now).unwrap_or(false) {
                    r.fired = true;
                    out.push(r.clone());
                }
            }
            out
        });
        for r in due {
            s.emit(json!({"type":"reminder","text":r.text,"id":r.id}));
            s.emit(json!({"type":"reminders_changed"}));
            crate::platform::notify("Black Mesa reminder", &r.text);
            s.say(&format!("Reminder: {}", r.text));
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

