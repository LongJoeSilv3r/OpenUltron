//! Model management: what's installed, what can be downloaded, and pull / delete / load.
//!   Ollama:    its HTTP API on 127.0.0.1:11434 (/api/tags, /api/pull, /api/delete)
//!              and the public library at ollama.com for the catalog.
//!   Magnitude: its CLI (`magnitude models list|recommend|pull|rm|load --json`).

use crate::state::AppState;
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const OLLAMA: &str = "http://127.0.0.1:11434";

#[derive(Serialize, Clone, Debug, Default)]
pub struct Installed {
    /// Black Mesa id: "ollama::<name>" or "magnitude::<model id>".
    pub id: String,
    pub provider: String,
    pub name: String,
    pub detail: String,
    pub size_bytes: u64,
    pub vision: bool,
    pub can_delete: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CatalogItem {
    pub provider: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Sizes or variants to pick from (Ollama tags like "8b"), or one Magnitude model id.
    pub variants: Vec<String>,
    pub size_bytes: u64,
    pub note: String,
}

pub fn ollama_base() -> String {
    std::env::var("BLACKMESA_OLLAMA_URL")
        .ok()
        .map(|u| u.trim_end_matches('/').trim_end_matches("/v1").to_string())
        .unwrap_or_else(|| OLLAMA.to_string())
}

pub fn magnitude_cli() -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let p = PathBuf::from(local).join("Programs").join("Magnitude CLI").join("magnitude.exe");
    p.exists().then_some(p)
}

async fn magnitude_json(args: &[&str]) -> Result<Value, String> {
    let cli = magnitude_cli().ok_or("Magnitude is not installed.")?;
    let mut cmd = tokio::process::Command::new(cli);
    cmd.args(args).arg("--json");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| "Magnitude took too long to answer.".to_string())?
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let start = text.find('{').ok_or_else(|| {
        let err = String::from_utf8_lossy(&out.stderr);
        format!("Magnitude: {}", err.lines().last().unwrap_or("no answer"))
    })?;
    serde_json::from_str(&text[start..]).map_err(|e| format!("Magnitude answer unreadable: {e}"))
}

pub async fn installed(s: &AppState) -> Vec<Installed> {
    let mut out = crate::agents::brains();
    // Ollama
    if let Ok(r) = s.http.get(format!("{}/api/tags", ollama_base())).timeout(Duration::from_secs(4)).send().await {
        if let Ok(v) = r.json::<Value>().await {
            for m in v["models"].as_array().cloned().unwrap_or_default() {
                let name = m["name"].as_str().unwrap_or("").to_string();
                if name.is_empty() || name.contains("embed") {
                    continue;
                }
                let d = &m["details"];
                let families = d["families"].as_array().map(|f| f.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default();
                let cloud = name.ends_with(":cloud") || m["remote_host"].is_string();
                out.push(Installed {
                    id: format!("ollama::{name}"),
                    provider: "Ollama".into(),
                    detail: [d["parameter_size"].as_str().unwrap_or(""), d["quantization_level"].as_str().unwrap_or(""), if cloud { "cloud" } else { "" }]
                        .iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · "),
                    size_bytes: m["size"].as_u64().unwrap_or(0),
                    vision: families.contains("clip") || families.contains("mllama") || name.contains("vl") || name.contains("vision") || name.starts_with("gemma3") || name.starts_with("gemma4") || name.starts_with("llava"),
                    can_delete: true,
                    name,
                });
            }
        }
    }
    // Magnitude
    if let Ok(v) = magnitude_json(&["models", "list"]).await {
        for m in v["models"].as_array().cloned().unwrap_or_default() {
            let id = m["modelId"].as_str().unwrap_or("").to_string();
            let bytes = m["storageBytes"].as_u64().unwrap_or(0);
            if id.is_empty() || bytes == 0 {
                continue; // listed but not downloaded
            }
            let p = &m["presentation"];
            out.push(Installed {
                id: format!("magnitude::{id}"),
                provider: "Magnitude".into(),
                name: p["displayName"].as_str().unwrap_or(&id).to_string(),
                detail: p["variantLabel"].as_str().unwrap_or("").to_string(),
                size_bytes: bytes,
                vision: m.to_string().contains("projector"),
                can_delete: true,
            });
        }
    }
    out
}

/// Search Ollama's public library. Empty query = most popular.
pub async fn ollama_catalog(s: &AppState, query: &str) -> Result<Vec<CatalogItem>, String> {
    let url = if query.trim().is_empty() {
        "https://ollama.com/library?sort=popular".to_string()
    } else {
        format!("https://ollama.com/search?q={}", query.trim().replace(' ', "+"))
    };
    let html = s.http.get(url).timeout(Duration::from_secs(15)).send().await.map_err(|e| e.to_string())?.text().await.map_err(|e| e.to_string())?;
    let mut items = vec![];
    for card in html.split("<a href=\"/library/").skip(1) {
        let name: String = card.chars().take_while(|c| *c != '"').collect();
        if name.is_empty() || name.contains('/') || items.iter().any(|i: &CatalogItem| i.name == name) {
            continue;
        }
        let card = card.split("</a>").next().unwrap_or("");
        let description = between(card, "<p", "</p>").and_then(|p| p.split_once('>').map(|x| x.1.trim().to_string())).unwrap_or_default();
        let mut tags = vec![];
        let mut variants = vec![];
        for span in card.split("<span").skip(1) {
            let Some((attrs, rest)) = span.split_once('>') else { continue };
            let text = rest.split('<').next().unwrap_or("").trim().to_string();
            if text.is_empty() || text.len() > 20 {
                continue;
            }
            if attrs.contains("indigo") || attrs.contains("cyan") {
                tags.push(text);
            } else if attrs.contains("ddf4ff") {
                variants.push(text);
            }
        }
        if tags.iter().any(|t| t == "embedding") {
            continue;
        }
        items.push(CatalogItem { provider: "Ollama".into(), name, description: decode(&description), tags, variants, ..Default::default() });
        if items.len() >= 40 {
            break;
        }
    }
    Ok(items)
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)?;
    let rest = &s[i..];
    let j = rest.find(b)?;
    Some(&rest[..j])
}

fn decode(s: &str) -> String {
    s.replace("&amp;", "&").replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">")
}

/// Magnitude's picks for this computer, already sized for its memory.
pub async fn magnitude_catalog() -> Result<Vec<CatalogItem>, String> {
    let v = magnitude_json(&["models", "recommend", "--limit", "12"]).await?;
    let mut items = vec![];
    for r in v["models"].as_array().cloned().unwrap_or_default() {
        let m = &r["model"];
        let id = m["modelId"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let p = &m["presentation"];
        let e = &m["explore"];
        let intel = e["intelligence"].as_i64().map(|i| format!("intelligence {i}%")).unwrap_or_default();
        items.push(CatalogItem {
            provider: "Magnitude".into(),
            name: format!("{} {}", p["displayName"].as_str().unwrap_or(&id), p["variantLabel"].as_str().unwrap_or("")).trim().to_string(),
            description: p["description"].as_str().unwrap_or("").to_string(),
            tags: [p["developer"]["name"].as_str().unwrap_or("").to_string(), intel].into_iter().filter(|x| !x.is_empty()).collect(),
            variants: vec![id],
            size_bytes: e["quant"]["downloadBytes"].as_u64().unwrap_or(0),
            note: if e["projector"].is_object() { "vision".into() } else { String::new() },
        });
    }
    Ok(items)
}

fn progress(s: &AppState, model: &str, status: &str, pct: Option<f64>, done: bool, error: Option<String>) {
    s.emit(json!({"type":"model_pull","model":model,"status":status,"percent":pct,"done":done,"error":error}));
}

/// Downloads a model, reporting progress as `model_pull` events.
pub async fn pull(s: AppState, provider: String, model: String) {
    let res = if provider == "Magnitude" { pull_magnitude(&s, &model).await } else { pull_ollama(&s, &model).await };
    match res {
        Ok(()) => progress(&s, &model, "Installed", Some(100.0), true, None),
        Err(e) => progress(&s, &model, "Failed", None, true, Some(e)),
    }
    s.emit(json!({"type":"models_changed"}));
}

async fn pull_ollama(s: &AppState, model: &str) -> Result<(), String> {
    let r = s
        .http
        .post(format!("{}/api/pull", ollama_base()))
        .json(&json!({"model": model, "stream": true}))
        .send()
        .await
        .map_err(|_| "Ollama is not running. Start Ollama and try again.".to_string())?;
    if !r.status().is_success() {
        return Err(format!("Ollama said {}: {}", r.status(), r.text().await.unwrap_or_default()));
    }
    let mut stream = r.bytes_stream();
    let mut buf = String::new();
    let mut last = std::time::Instant::now() - Duration::from_secs(1);
    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.map_err(|e| e.to_string())?));
        while let Some(i) = buf.find('\n') {
            let line: String = buf.drain(..=i).collect();
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if let Some(e) = v["error"].as_str() {
                return Err(e.to_string());
            }
            let status = v["status"].as_str().unwrap_or("").to_string();
            let pct = match (v["completed"].as_f64(), v["total"].as_f64()) {
                (Some(c), Some(t)) if t > 0.0 => Some(c / t * 100.0),
                _ => None,
            };
            if last.elapsed() > Duration::from_millis(250) || status == "success" {
                last = std::time::Instant::now();
                let label = if status.starts_with("pulling") { "Downloading".to_string() } else { capitalize(&status) };
                progress(s, model, &label, pct, false, None);
            }
        }
    }
    Ok(())
}

async fn pull_magnitude(s: &AppState, model: &str) -> Result<(), String> {
    let cli = magnitude_cli().ok_or("Magnitude is not installed.")?;
    progress(s, model, "Downloading (Magnitude)", None, false, None);
    let mut cmd = tokio::process::Command::new(cli);
    cmd.args(["models", "pull", model]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // Magnitude prints progress lines; pass the percentages on.
    if let Some(out) = child.stdout.take() {
        use tokio::io::AsyncBufReadExt;
        let mut lines = tokio::io::BufReader::new(out).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let pct = line.split_whitespace().find_map(|w| w.strip_suffix('%').and_then(|n| n.parse::<f64>().ok()));
            progress(s, model, "Downloading (Magnitude)", pct, false, None);
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            use tokio::io::AsyncReadExt;
            let _ = e.read_to_string(&mut err).await;
        }
        Err(format!("Magnitude could not download it. {}", err.lines().last().unwrap_or("")))
    }
}

pub async fn delete(s: &AppState, id: &str) -> Result<(), String> {
    let (provider, name) = id.split_once("::").ok_or("Unknown model")?;
    match provider {
        "ollama" => {
            let r = s.http.delete(format!("{}/api/delete", ollama_base())).json(&json!({"model": name})).send().await.map_err(|e| e.to_string())?;
            if !r.status().is_success() {
                return Err(format!("Ollama said {}", r.status()));
            }
        }
        "magnitude" => {
            magnitude_json(&["models", "rm", name]).await?;
        }
        _ => return Err("Unknown provider".into()),
    }
    s.store.write(|db| {
        if db.settings.default_model.as_deref() == Some(id) {
            db.settings.default_model = None;
        }
    });
    s.emit(json!({"type":"models_changed"}));
    Ok(())
}

/// Magnitude serves one model at a time; load it before chatting with it.
pub async fn ensure_loaded(s: &AppState, id: &str) -> Result<(), String> {
    let Some(name) = id.strip_prefix("magnitude::") else { return Ok(()) };
    if let Ok(r) = s.http.get("http://127.0.0.1:10100/inference/v1/models").timeout(Duration::from_secs(3)).send().await {
        if let Ok(v) = r.json::<Value>().await {
            if v["data"].as_array().is_some_and(|d| d.iter().any(|m| m["id"].as_str() == Some(name))) {
                return Ok(());
            }
        }
    }
    s.emit(json!({"type":"model_loading","model":id}));
    magnitude_json(&["models", "load", name]).await.map(|_| ())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn human_size(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{:.0} MB", bytes as f64 / 1e6) }
}
