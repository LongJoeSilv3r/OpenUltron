//! Windows integration: app identity, notifications, shortcuts, the tray and install/uninstall.
//! Black Mesa is one .exe; `black-mesa.exe --install E:\BlackMesa` sets it up.

use std::path::{Path, PathBuf};

pub const APP_ID: &str = "BlackMesa.Assistant";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BlackMesa";

pub fn set_app_id() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&windows::core::HSTRING::from(APP_ID));
    }
}

/// A Windows notification with the Black Mesa name and icon.
pub fn notify(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let _ = tauri_winrt_notification::Toast::new(APP_ID).title(&title).text1(&body).show();
    });
}

fn known_folder(var: &str, tail: &[&str]) -> Option<PathBuf> {
    let mut p = PathBuf::from(std::env::var(var).ok()?);
    for t in tail {
        p.push(t);
    }
    Some(p)
}

pub fn start_menu_link() -> Option<PathBuf> {
    known_folder("APPDATA", &["Microsoft", "Windows", "Start Menu", "Programs", "Black Mesa.lnk"])
}
pub fn desktop_link() -> Option<PathBuf> {
    // The real Desktop folder can be redirected (OneDrive); ask the shell.
    let desktop = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "[Environment]::GetFolderPath('Desktop')"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| known_folder("USERPROFILE", &["Desktop"]))?;
    Some(desktop.join("Black Mesa.lnk"))
}

/// Creates a shortcut that carries the app id, which Windows needs to show our notifications.
#[cfg(windows)]
pub fn create_shortcut(link: &Path, target: &Path) -> Result<(), String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        sl.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(dir) = target.parent() {
            sl.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(|e| e.to_string())?;
        }
        sl.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(|e| e.to_string())?;
        sl.SetDescription(&HSTRING::from("Black Mesa: your local AI assistant")).map_err(|e| e.to_string())?;
        let store: IPropertyStore = sl.cast().map_err(|e| e.to_string())?;
        store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(APP_ID)).map_err(|e| e.to_string())?;
        store.Commit().map_err(|e| e.to_string())?;
        if let Some(dir) = link.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let pf: IPersistFile = sl.cast().map_err(|e| e.to_string())?;
        pf.Save(&HSTRING::from(link.as_os_str()), true).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Copies this program to `dir`, adds shortcuts and an entry in Settings → Apps.
pub fn install(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = dir.join("black-mesa.exe");
    if me != target {
        // Replace a running copy: rename it out of the way first.
        if target.exists() {
            let old = dir.join("black-mesa.old.exe");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&target, &old);
        }
        std::fs::copy(&me, &target).map_err(|e| format!("Cannot copy the program: {e}"))?;
    }
    for link in [start_menu_link(), desktop_link()].into_iter().flatten() {
        create_shortcut(&link, &target)?;
    }
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(UNINSTALL_KEY).map_err(|e| e.to_string())?;
    let t = target.to_string_lossy().to_string();
    let _ = key.set_value("DisplayName", &"Black Mesa");
    let _ = key.set_value("DisplayVersion", &env!("CARGO_PKG_VERSION"));
    let _ = key.set_value("Publisher", &"Black Mesa");
    let _ = key.set_value("DisplayIcon", &t);
    let _ = key.set_value("InstallLocation", &dir.to_string_lossy().to_string());
    let _ = key.set_value("UninstallString", &format!("\"{t}\" --uninstall"));
    let _ = key.set_value("NoModify", &1u32);
    let _ = key.set_value("NoRepair", &1u32);
    let size_kb = std::fs::metadata(&target).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    let _ = key.set_value("EstimatedSize", &size_kb);
    Ok(target)
}

/// Removes shortcuts, the Settings entry and the program. Data in `data\` is kept unless `purge`.
pub fn uninstall(purge: bool) -> Result<(), String> {
    for link in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(link);
    }
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(UNINSTALL_KEY);
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = me.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    // A running program cannot delete itself; ask cmd to do it a moment after we exit.
    let what = if purge { format!("rmdir /s /q \"{}\"", dir.display()) } else { format!("del /f /q \"{}\"", me.display()) };
    let _ = std::process::Command::new("cmd").args(["/c", &format!("timeout /t 2 /nobreak >nul & {what}")]).spawn();
    Ok(())
}

pub fn icon_rgba(size: u32) -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("icon");
    let img = img.resize_exact(size, size, image::imageops::FilterType::Lanczos3).to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

pub enum TrayAction {
    Open,
    StopPilot,
    StopSpeaking,
    Quit,
}

/// Builds the tray icon. Must run on the window's thread.
pub fn build_tray(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Option<tray_icon::TrayIcon> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let menu = Menu::new();
    let open = MenuItem::with_id("open", "Open Black Mesa", true, None);
    let hush = MenuItem::with_id("hush", "Stop speaking", true, None);
    let stop = MenuItem::with_id("stop", "Stop Pilot", true, None);
    let quit = MenuItem::with_id("quit", "Quit", true, None);
    let _ = menu.append_items(&[&open, &hush, &stop, &PredefinedMenuItem::separator(), &quit]);
    let (rgba, w, h) = icon_rgba(32);
    let icon = tray_icon::Icon::from_rgba(rgba, w, h).ok()?;
    let on_action = std::sync::Arc::new(on_action);
    let a = on_action.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        a(match e.id.as_ref() {
            "open" => TrayAction::Open,
            "hush" => TrayAction::StopSpeaking,
            "stop" => TrayAction::StopPilot,
            _ => TrayAction::Quit,
        })
    }));
    let a = on_action.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            a(TrayAction::Open);
        }
    }));
    TrayIconBuilder::new().with_icon(icon).with_tooltip("Black Mesa").with_menu(Box::new(menu)).build().ok()
}
