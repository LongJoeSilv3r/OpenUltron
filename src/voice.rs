//! Offline speech-to-text with whisper.cpp. The voice pack (about 157 MB) is
//! downloaded on first use into data\voice, so the installer stays small.

use crate::state::AppState;
use futures_util::StreamExt;
use serde_json::json;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

const WHISPER_ZIP: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const WHISPER_MODEL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";

fn voice_dir(s: &AppState) -> PathBuf {
    s.data_dir.join("voice")
}
fn cli_path(s: &AppState) -> PathBuf {
    voice_dir(s).join("bin").join("whisper-cli.exe")
}
fn model_path(s: &AppState) -> PathBuf {
    voice_dir(s).join("ggml-base.bin")
}

const KOKORO: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2";

/// Speech recognition (whisper) is ready.
pub fn installed(s: &AppState) -> bool {
    cli_path(s).exists() && model_path(s).exists()
}

async fn download(s: &AppState, url: &str, dest: &PathBuf, label: &str) -> Result<(), String> {
    let resp = s.http.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("{label}: download failed ({})", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let tmp = dest.with_extension("part");
    let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
    let mut got: u64 = 0;
    let mut last_pct = -1i64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        f.write_all(&chunk).await.map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        let pct = if total > 0 { (got * 100 / total) as i64 } else { 0 };
        if pct != last_pct {
            last_pct = pct;
            s.emit(json!({"type":"voice_install","label":label,"percent":pct}));
        }
    }
    f.flush().await.map_err(|e| e.to_string())?;
    drop(f);
    tokio::fs::rename(&tmp, dest).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Installs whatever is missing: the speech engine, the speech model and the Kokoro voice.
pub async fn install(s: AppState) -> Result<(), String> {
    install_stt(&s).await?;
    install_tts(&s).await?;
    s.tts.reset();
    s.emit(json!({"type":"voice_install","label":"Done","percent":100,"done":true}));
    Ok(())
}

/// Kokoro, the natural voice (about 350 MB download, 340 MB on disk).
pub async fn install_tts(s: &AppState) -> Result<(), String> {
    if s.tts.installed() {
        return Ok(());
    }
    let dir = voice_dir(s);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let archive = dir.join("kokoro.tar.bz2");
    download(s, KOKORO, &archive, "Natural voice").await?;
    s.emit(json!({"type":"voice_install","label":"Unpacking voice","percent":100}));
    let (a, d) = (archive.clone(), dir.clone());
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let f = std::fs::File::open(&a).map_err(|e| e.to_string())?;
        let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(f)));
        let keep = ["model.onnx", "voices.bin", "tokens.txt", "lexicon-us-en.txt", "lexicon-gb-en.txt", "LICENSE"];
        for entry in tar.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path().map_err(|e| e.to_string())?.to_path_buf();
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if path.components().count() == 2 && keep.contains(&name.as_str()) {
                let out = d.join(&path);
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                entry.unpack(&out).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = tokio::fs::remove_file(&archive).await;
    Ok(())
}

/// whisper.cpp and its model, for understanding speech.
async fn install_stt(s: &AppState) -> Result<(), String> {
    let s = s.clone();
    let dir = voice_dir(&s);
    let bin = dir.join("bin");
    tokio::fs::create_dir_all(&bin).await.map_err(|e| e.to_string())?;

    if !cli_path(&s).exists() {
        let zip_path = dir.join("whisper.zip");
        download(&s, WHISPER_ZIP, &zip_path, "Speech engine").await?;
        let bin2 = bin.clone();
        let zp = zip_path.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let file = std::fs::File::open(&zp).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let name = entry.name().replace('\\', "/");
                // Only the files the speech engine needs, flattened into bin\.
                let Some(file_name) = name.rsplit('/').next() else { continue };
                let keep = file_name == "whisper-cli.exe" || file_name.ends_with(".dll");
                if !keep || entry.is_dir() {
                    continue;
                }
                let mut out = std::fs::File::create(bin2.join(file_name)).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;
        let _ = tokio::fs::remove_file(&zip_path).await;
    }
    if !model_path(&s).exists() {
        download(&s, WHISPER_MODEL, &model_path(&s), "Speech model").await?;
    }
    Ok(())
}

/// Turns a 16 kHz mono WAV into text.
pub async fn transcribe(s: &AppState, wav: Vec<u8>) -> Result<String, String> {
    if !installed(s) {
        return Err("The voice pack is not installed yet. Open Settings and install it.".into());
    }
    let tmp = voice_dir(s).join(format!("rec-{}.wav", uuid::Uuid::new_v4()));
    tokio::fs::write(&tmp, &wav).await.map_err(|e| e.to_string())?;
    let threads = std::thread::available_parallelism().map(|n| n.get().min(8)).unwrap_or(4);
    let mut cmd = tokio::process::Command::new(cli_path(s));
    cmd.arg("-m")
        .arg(model_path(s))
        .arg("-f")
        .arg(&tmp)
        .args(["-l", "auto", "-nt", "-np", "-t", &threads.to_string()])
        .current_dir(voice_dir(s).join("bin"));
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    let out = cmd.output().await.map_err(|e| format!("Could not start the speech engine: {e}"));
    let _ = tokio::fs::remove_file(&tmp).await;
    let out = out?;
    if !out.status.success() {
        return Err(format!("Speech engine failed: {}", String::from_utf8_lossy(&out.stderr).chars().take(300).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('['))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(text.trim().to_string())
}
