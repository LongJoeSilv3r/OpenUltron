//! Talks to the local model servers. Both speak the OpenAI Chat Completions format:
//!   Ollama     http://127.0.0.1:11434/v1
//!   Magnitude  http://127.0.0.1:10100/inference/v1
//! A model id in Black Mesa is "<provider>::<model name>", e.g. "ollama::llama3.2:3b".

use crate::state::AppState;
use crate::store::{Memory, Reminder};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::mpsc;

pub const PROVIDERS: &[(&str, &str, &str)] = &[
    ("ollama", "Ollama", "http://127.0.0.1:11434/v1"),
    ("magnitude", "Magnitude", "http://127.0.0.1:10100/inference/v1"),
];

#[derive(Serialize, Clone)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct ProviderStatus {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub models: usize,
}

/// Server address for a provider. Override with BLACKMESA_OLLAMA_URL or BLACKMESA_MAGNITUDE_URL,
/// e.g. to use Ollama running on another computer.
fn base_url(provider: &str) -> Option<String> {
    let default = PROVIDERS.iter().find(|p| p.0 == provider).map(|p| p.2)?;
    let var = format!("BLACKMESA_{}_URL", provider.to_uppercase());
    Some(std::env::var(var).ok().filter(|v| !v.trim().is_empty()).map(|v| v.trim_end_matches('/').to_string()).unwrap_or_else(|| default.to_string()))
}

pub fn split_model(id: &str) -> Option<(String, String)> {
    let (p, name) = id.split_once("::")?;
    Some((base_url(p)?, name.to_string()))
}

/// Lists models from every provider that answers. Offline providers are reported, not fatal.
pub async fn list_models(http: &reqwest::Client) -> (Vec<ModelInfo>, Vec<ProviderStatus>) {
    let mut models = vec![];
    let mut status = vec![];
    for (id, name, _) in PROVIDERS {
        let base = base_url(id).unwrap_or_default();
        let res = http
            .get(format!("{base}/models"))
            .timeout(Duration::from_secs(3))
            .send()
            .await;
        let mut found = 0;
        let mut online = false;
        if let Ok(r) = res {
            if r.status().is_success() {
                if let Ok(v) = r.json::<Value>().await {
                    online = true;
                    for m in v["data"].as_array().cloned().unwrap_or_default() {
                        if let Some(mid) = m["id"].as_str() {
                            if mid.contains("embed") {
                                continue;
                            }
                            found += 1;
                            models.push(ModelInfo {
                                id: format!("{id}::{mid}"),
                                provider: name.to_string(),
                                name: mid.to_string(),
                            });
                        }
                    }
                }
            }
        }
        status.push(ProviderStatus { id: id.to_string(), name: name.to_string(), online, models: found });
    }
    (models, status)
}

/// Events streamed to the chat UI.
#[derive(Serialize, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ChatEvent {
    Token { text: String },
    Think { text: String },
    Tool { name: String, result: String },
    /// A coding agent started or continued this session.
    Session { id: String },
    Done,
    Error { message: String },
}

fn tools() -> Value {
    json!([
        {"type":"function","function":{
            "name":"remember",
            "description":"Save a lasting fact about the user or their preferences, so you know it in future chats.",
            "parameters":{"type":"object","properties":{"fact":{"type":"string","description":"The fact, as one short sentence."}},"required":["fact"]}}},
        {"type":"function","function":{
            "name":"set_reminder",
            "description":"Remind the user about something at a specific local date and time. The app shows a notification and speaks it.",
            "parameters":{"type":"object","properties":{
                "text":{"type":"string","description":"What to remind them about."},
                "when":{"type":"string","description":"Local date and time, format YYYY-MM-DDTHH:MM"}},
                "required":["text","when"]}}},
        {"type":"function","function":{
            "name":"list_reminders",
            "description":"List the user's upcoming reminders.",
            "parameters":{"type":"object","properties":{}}}}
    ])
}

fn system_prompt(state: &AppState) -> String {
    let (custom, memories) = state.store.read(|db| (db.settings.system_prompt.clone(), db.memories.clone()));
    let now = chrono::Local::now();
    let mut s = custom.filter(|c| !c.trim().is_empty()).unwrap_or_else(|| {
        "You are Black Mesa, a helpful personal assistant running locally on the user's own computer. \
         Answer clearly and briefly; replies may be read aloud, so prefer plain sentences over long lists."
            .to_string()
    });
    s.push_str(&format!(
        "\n\nCurrent local time: {} ({}).",
        now.format("%A %Y-%m-%d %H:%M"),
        now.format("%:z")
    ));
    s.push_str("\nYou can call tools: `remember` to save a lasting fact the user shares about themselves, `set_reminder` when they ask to be reminded, `list_reminders` to see what is scheduled. Only use them when the user's request calls for it.");
    if !memories.is_empty() {
        s.push_str("\n\nWhat you remember about the user:");
        for m in memories.iter().rev().take(50) {
            s.push_str(&format!("\n- {}", m.text));
        }
    }
    s
}

pub fn parse_when(when: &str) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::{Local, NaiveDateTime, TimeZone};
    let w = when.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(w) {
        return Some(dt.with_timezone(&Local));
    }
    for fmt in ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(w, fmt) {
            return Local.from_local_datetime(&n).single();
        }
    }
    None
}

pub fn add_reminder(state: &AppState, text: &str, when: &str) -> Result<Reminder, String> {
    let due = parse_when(when).ok_or_else(|| format!("Could not read the time '{when}'"))?;
    let r = Reminder {
        id: uuid::Uuid::new_v4().to_string(),
        text: text.trim().to_string(),
        due: due.to_rfc3339(),
        fired: false,
    };
    state.store.write(|db| db.reminders.push(r.clone()));
    state.emit(json!({"type":"reminders_changed"}));
    Ok(r)
}

pub fn add_memory(state: &AppState, text: &str) -> Memory {
    let m = Memory {
        id: uuid::Uuid::new_v4().to_string(),
        text: text.trim().to_string(),
        created: chrono::Local::now().to_rfc3339(),
    };
    state.store.write(|db| db.memories.push(m.clone()));
    state.emit(json!({"type":"memory_changed"}));
    m
}

fn run_tool(state: &AppState, name: &str, args: &str) -> String {
    let a: Value = serde_json::from_str(args).unwrap_or(json!({}));
    match name {
        "remember" => {
            let fact = a["fact"].as_str().unwrap_or("").trim();
            if fact.is_empty() {
                return "No fact given.".into();
            }
            add_memory(state, fact);
            format!("Saved: {fact}")
        }
        "set_reminder" => {
            let text = a["text"].as_str().unwrap_or("Reminder");
            let when = a["when"].as_str().unwrap_or("");
            match add_reminder(state, text, when) {
                Ok(r) => {
                    let due = parse_when(&r.due).map(|d| d.format("%a %d %b %H:%M").to_string()).unwrap_or(r.due);
                    format!("Reminder set for {due}: {}", r.text)
                }
                Err(e) => e,
            }
        }
        "list_reminders" => {
            let list = state.store.read(|db| db.reminders.iter().filter(|r| !r.fired).cloned().collect::<Vec<_>>());
            if list.is_empty() {
                "No upcoming reminders.".into()
            } else {
                list.iter().map(|r| format!("{} - {}", r.due, r.text)).collect::<Vec<_>>().join("\n")
            }
        }
        _ => format!("Unknown tool {name}"),
    }
}

#[derive(Default)]
struct PendingCall {
    id: String,
    name: String,
    args: String,
}

/// Runs one chat turn, streaming tokens to `tx`, executing tool calls along the way.
pub async fn chat(state: AppState, model: String, history: Vec<Value>, tx: mpsc::Sender<ChatEvent>) {
    if crate::agents::is_agent(&model) {
        return crate::agents::chat(state, model, history, None, tx).await;
    }
    let Some((base, name)) = split_model(&model) else {
        let _ = tx.send(ChatEvent::Error { message: "Pick a model first: open Models and choose or download one.".into() }).await;
        return;
    };
    if let Err(e) = crate::models::ensure_loaded(&state, &model).await {
        let _ = tx.send(ChatEvent::Error { message: format!("Could not load the model: {e}") }).await;
        return;
    }
    let mut messages = vec![json!({"role":"system","content": system_prompt(&state)})];
    messages.extend(history);
    let mut use_tools = true;

    for _round in 0..5 {
        let mut body = json!({"model": name, "messages": messages, "stream": true});
        if use_tools {
            body["tools"] = tools();
        }
        let resp = match state.http.post(format!("{base}/chat/completions")).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(ChatEvent::Error { message: format!("Could not reach the model server: {e}") }).await;
                return;
            }
        };
        if !resp.status().is_success() {
            let code = resp.status();
            let text = resp.text().await.unwrap_or_default();
            // Models without tool support reject the request; retry once without tools.
            if use_tools && (text.to_lowercase().contains("tool") || code.as_u16() == 400) {
                use_tools = false;
                continue;
            }
            let _ = tx.send(ChatEvent::Error { message: format!("Model server said {code}: {}", text.chars().take(300).collect::<String>()) }).await;
            return;
        }

        let mut content = String::new();
        let mut calls: BTreeMap<u64, PendingCall> = BTreeMap::new();
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else { break };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let data = data.trim();
                if data == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                let delta = &v["choices"][0]["delta"];
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(t) = delta[key].as_str() {
                        if !t.is_empty() {
                            let _ = tx.send(ChatEvent::Think { text: t.to_string() }).await;
                        }
                    }
                }
                if let Some(t) = delta["content"].as_str() {
                    if !t.is_empty() {
                        content.push_str(t);
                        let _ = tx.send(ChatEvent::Token { text: t.to_string() }).await;
                    }
                }
                if let Some(tcs) = delta["tool_calls"].as_array() {
                    for (i, tc) in tcs.iter().enumerate() {
                        let idx = tc["index"].as_u64().unwrap_or(i as u64);
                        let p = calls.entry(idx).or_default();
                        if let Some(id) = tc["id"].as_str() {
                            p.id = id.to_string();
                        }
                        if let Some(n) = tc["function"]["name"].as_str() {
                            p.name.push_str(n);
                        }
                        match &tc["function"]["arguments"] {
                            Value::String(s) => p.args.push_str(s),
                            Value::Object(_) => p.args = tc["function"]["arguments"].to_string(),
                            _ => {}
                        }
                    }
                }
            }
        }

        if calls.is_empty() {
            let _ = tx.send(ChatEvent::Done).await;
            return;
        }

        let tool_calls: Vec<Value> = calls
            .values()
            .enumerate()
            .map(|(i, c)| {
                let id = if c.id.is_empty() { format!("call_{i}") } else { c.id.clone() };
                json!({"id": id, "type":"function", "function": {"name": c.name, "arguments": if c.args.is_empty() {"{}".to_string()} else {c.args.clone()}}})
            })
            .collect();
        messages.push(json!({"role":"assistant","content": content, "tool_calls": tool_calls}));
        for tc in &tool_calls {
            let name = tc["function"]["name"].as_str().unwrap_or("");
            let args = tc["function"]["arguments"].as_str().unwrap_or("{}");
            let result = run_tool(&state, name, args);
            let _ = tx.send(ChatEvent::Tool { name: name.to_string(), result: result.clone() }).await;
            messages.push(json!({"role":"tool","tool_call_id": tc["id"], "content": result}));
        }
    }
    let _ = tx.send(ChatEvent::Done).await;
}

/// One non-streaming completion, used by Pilot. Returns the reply text.
pub async fn complete(http: &reqwest::Client, model: &str, messages: Vec<Value>) -> Result<String, String> {
    let (base, name) = split_model(model).ok_or("Pick a model for Pilot first.")?;
    let body = json!({"model": name, "messages": messages, "stream": false, "temperature": 0.2});
    let r = http
        .post(format!("{base}/chat/completions"))
        .json(&body)
        .timeout(Duration::from_secs(180))
        .send()
        .await
        .map_err(|e| format!("Could not reach the model server: {e}"))?;
    let code = r.status();
    let v: Value = r.json().await.map_err(|e| format!("Bad reply from model server: {e}"))?;
    if !code.is_success() {
        return Err(format!("Model server said {code}: {}", v));
    }
    Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
}
