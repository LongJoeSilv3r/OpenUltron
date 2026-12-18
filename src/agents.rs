//! Coding agents as brains: Claude Code (`claude`) and OpenCode (`opencode`).
//! Black Mesa runs them in a working folder you choose and streams what they say and do.
//! Each conversation keeps its own agent session, so follow-ups have context.

use std::path::PathBuf;
use std::process::Stdio;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use crate::llm::ChatEvent;
use crate::state::AppState;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn is_agent(model: &str) -> bool {
    model.starts_with("claude::") || model.starts_with("opencode::")
}

fn find(names: &[PathBuf], exe: &str) -> Option<PathBuf> {
    if let Some(p) = names.iter().find(|p| p.exists()) {
        return Some(p.clone());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.exists())
}

pub fn claude_exe() -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    let home = std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    find(
        &[
            local.join(r"Microsoft\WinGet\Packages\Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe\claude.exe"),
            home.join(r".local\bin\claude.exe"),
        ],
        "claude.exe",
    )
}

pub fn opencode_exe() -> Option<PathBuf> {
    let roaming = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_default();
    find(&[roaming.join(r"npm\node_modules\@opencode\cli\bin\opencode.exe")], "opencode.exe")
}

/// The brains offered in the model picker.
pub fn brains() -> Vec<crate::models::Installed> {
    let mut out = vec![];
    let mk = |id: &str, provider: &str, name: &str, detail: &str| crate::models::Installed {
        id: id.into(),
        provider: provider.into(),
        name: name.into(),
        detail: detail.into(),
        size_bytes: 0,
        vision: false,
        can_delete: false,
    };
    if claude_exe().is_some() {
        out.push(mk("claude::default", "Claude", "Claude Code", "your Claude subscription · can read and change files in the working folder"));
        out.push(mk("claude::sonnet", "Claude", "Claude Code · Sonnet", "faster"));
        out.push(mk("claude::opus", "Claude", "Claude Code · Opus", "strongest"));
    }
    if opencode_exe().is_some() {
        out.push(mk("opencode::default", "OpenCode", "OpenCode", "uses the model chosen in Agents settings"));
    }
    out
}

/// Models OpenCode can use (`opencode models`).
pub async fn opencode_models() -> Vec<String> {
    let Some(exe) = opencode_exe() else { return vec![] };
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg("models").stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    match tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).filter(|l| l.contains('/')).collect(),
        _ => vec![],
    }
}

pub fn default_folder() -> String {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into());
    for p in [r"E:\Projects".to_string(), format!(r"{home}\Projects"), home.clone()] {
        if std::path::Path::new(&p).is_dir() {
            return p;
        }
    }
    home
}

/// Runs one turn with a coding agent. `session` continues an earlier conversation with it.
pub async fn chat(state: AppState, model: String, history: Vec<Value>, session: Option<String>, tx: mpsc::Sender<ChatEvent>) {
    let st = state.store.read(|db| db.settings.clone());
    let folder = if st.agent_folder.trim().is_empty() { default_folder() } else { st.agent_folder.clone() };
    if !std::path::Path::new(&folder).is_dir() {
        let _ = tx.send(ChatEvent::Error { message: format!("The agents' working folder doesn't exist: {folder}. Change it in Agents.") }).await;
        return;
    }
    let last = history.iter().rev().find(|m| m["role"] == "user").and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
    // Without a session, give the agent the conversation so far.
    let prompt = if session.is_some() || history.len() <= 1 {
        last
    } else {
        let mut p = String::from("Conversation so far:\n");
        for m in &history[..history.len() - 1] {
            p.push_str(&format!("{}: {}\n", m["role"].as_str().unwrap_or(""), m["content"].as_str().unwrap_or("")));
        }
        p.push_str(&format!("\nNow answer the user's latest message:\n{last}"));
        p
    };
    let spoken_hint = "You are speaking through Black Mesa, a voice assistant. Keep replies short and conversational; summarise code changes in plain words.";

    let (exe, args): (Option<PathBuf>, Vec<String>) = match model.split_once("::") {
        Some(("claude", variant)) => {
            // Project settings only: your personal Claude hooks and reply formats stay out of the voice assistant.
            let mut a = vec!["-p".into(), prompt, "--output-format".into(), "stream-json".into(), "--verbose".into(), "--setting-sources".into(), "project,local".into()];
            a.extend(["--append-system-prompt".into(), spoken_hint.into()]);
            if variant != "default" {
                a.extend(["--model".into(), variant.into()]);
            }
            if st.agent_edits {
                a.extend(["--permission-mode".into(), "acceptEdits".into()]);
            }
            if let Some(s) = &session {
                a.extend(["--resume".into(), s.clone()]);
            }
            (claude_exe(), a)
        }
        Some(("opencode", _)) => {
            let mut a = vec!["run".into(), "--format".into(), "json".into()];
            if !st.opencode_model.is_empty() {
                a.extend(["-m".into(), st.opencode_model.clone()]);
            }
            if st.agent_edits {
                a.push("--auto".into());
            }
            if let Some(s) = &session {
                a.extend(["--session".into(), s.clone()]);
            }
            a.push(format!("{spoken_hint}\n\n{prompt}"));
            (opencode_exe(), a)
        }
        _ => (None, vec![]),
    };
    let Some(exe) = exe else {
        let _ = tx.send(ChatEvent::Error { message: "That agent isn't installed on this PC.".into() }).await;
        return;
    };

    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(&args).current_dir(&folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(ChatEvent::Error { message: format!("Could not start the agent: {e}") }).await;
            return;
        }
    };
    let stdout = child.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    let mut said_anything = false;
    let mut error: Option<String> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if tx.is_closed() {
            let _ = child.kill().await;
            return;
        }
        match v["type"].as_str().unwrap_or("") {
            // Claude Code
            "system" if v["subtype"] == "init" => {
                if let Some(id) = v["session_id"].as_str() {
                    let _ = tx.send(ChatEvent::Session { id: id.into() }).await;
                }
            }
            "assistant" => {
                for block in v["message"]["content"].as_array().cloned().unwrap_or_default() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let t = block["text"].as_str().unwrap_or("");
                            if !t.is_empty() {
                                let sep = if said_anything { "\n\n" } else { "" };
                                said_anything = true;
                                let _ = tx.send(ChatEvent::Token { text: format!("{sep}{t}") }).await;
                            }
                        }
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or("tool").to_string();
                            let input = &block["input"];
                            let what = input["file_path"].as_str().or(input["command"].as_str()).or(input["pattern"].as_str()).unwrap_or("");
                            let _ = tx.send(ChatEvent::Tool { name, result: what.chars().take(80).collect() }).await;
                        }
                        _ => {}
                    }
                }
            }
            "result" => {
                if v["is_error"] == true {
                    error = v["result"].as_str().map(|s| s.to_string()).or(Some("The agent stopped with an error.".into()));
                }
            }
            // OpenCode
            "text" => {
                let t = v["part"]["text"].as_str().unwrap_or("");
                if !t.is_empty() {
                    let sep = if said_anything { "\n\n" } else { "" };
                    said_anything = true;
                    let _ = tx.send(ChatEvent::Token { text: format!("{sep}{t}") }).await;
                }
            }
            "tool_use" | "tool" => {
                let p = &v["part"];
                let name = p["tool"].as_str().unwrap_or("tool").to_string();
                let input = &p["state"]["input"];
                let what = input["filePath"].as_str().or(input["command"].as_str()).or(input["pattern"].as_str()).unwrap_or("");
                let _ = tx.send(ChatEvent::Tool { name, result: what.chars().take(80).collect() }).await;
            }
            "step_start" => {
                if session.is_none() {
                    if let Some(id) = v["sessionID"].as_str() {
                        let _ = tx.send(ChatEvent::Session { id: id.into() }).await;
                    }
                }
            }
            "error" => {
                error = Some(v["error"]["data"]["message"].as_str().or(v["error"]["message"].as_str()).unwrap_or("The agent reported an error.").to_string());
            }
            _ => {}
        }
    }
    let status = child.wait().await;
    if !said_anything && error.is_none() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            use tokio::io::AsyncReadExt;
            let _ = e.read_to_string(&mut err).await;
        }
        let tail: String = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(300).collect();
        error = Some(if tail.is_empty() { format!("The agent finished without a reply ({:?}).", status.ok()) } else { tail });
    }
    match error {
        Some(message) => {
            let _ = tx.send(ChatEvent::Error { message }).await;
        }
        None => {
            let _ = tx.send(ChatEvent::Done).await;
        }
    }
}
