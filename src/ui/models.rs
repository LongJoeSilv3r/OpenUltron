//! The Models page: pick the model that answers, download new ones, remove old ones.

use std::collections::{BTreeMap, HashMap};

use rust_glass::input::Key;
use rust_glass::prelude::*;
use serde_json::Value;

use super::{Core, Msg};
use crate::models::{human_size, CatalogItem, Installed};
use crate::state::AppState;

#[derive(Default)]
pub struct ModelsState {
    installed: Vec<Installed>,
    loaded: bool,
    loading: bool,
    source: usize,
    query: String,
    results: Vec<CatalogItem>,
    searching: bool,
    searched: bool,
    error: Option<String>,
    variant: HashMap<String, usize>,
    /// Downloads in progress: model → (status, percent, done, error).
    pulls: BTreeMap<String, (String, f32, bool, Option<String>)>,
    confirm_delete: Option<String>,
    picker: usize,
    /// Models OpenCode can use.
    pub opencode_models: Vec<String>,
    folder: Option<String>,
}

impl ModelsState {
    pub fn busy(&self) -> bool {
        self.loading || self.searching || self.pulls.values().any(|p| !p.2)
    }

    pub fn refresh(&mut self, core: &Core) {
        self.loading = true;
        let s = core.state.clone();
        core.spawn(async move { Some(Msg::Installed(crate::models::installed(&s).await)) });
    }

    pub fn on_installed(&mut self, list: Vec<Installed>, state: &AppState) {
        // With no model chosen yet, use the first one available (a stopped server must not reset a choice).
        let current = state.store.read(|db| db.settings.default_model.clone());
        if let Some(first) = list.first() {
            if current.is_none() {
                let id = first.id.clone();
                state.store.write(|db| db.settings.default_model = Some(id));
            }
        }
        self.installed = list;
        self.loaded = true;
        self.loading = false;
    }

    pub fn on_catalog(&mut self, r: Result<Vec<CatalogItem>, String>) {
        self.searching = false;
        self.searched = true;
        match r {
            Ok(v) => {
                self.results = v;
                self.error = None;
            }
            Err(e) => {
                self.results.clear();
                self.error = Some(e);
            }
        }
    }

    pub fn on_pull(&mut self, v: &Value, ctx: &mut Context) {
        let model = v["model"].as_str().unwrap_or("").to_string();
        let status = v["status"].as_str().unwrap_or("").to_string();
        let pct = v["percent"].as_f64().unwrap_or(0.0) as f32;
        let done = v["done"].as_bool().unwrap_or(false);
        let err = v["error"].as_str().map(|s| s.to_string());
        if done {
            match &err {
                Some(e) => ctx.toast(Some(Icon::Warning), format!("{model}: {e}")),
                None => ctx.toast(Some(Icon::Check), format!("{model} is ready")),
            }
        }
        self.pulls.insert(model, (status, pct, done, err));
    }

    fn search(&mut self, core: &Core) {
        self.searching = true;
        self.error = None;
        let s = core.state.clone();
        let q = self.query.clone();
        if self.source == 0 {
            core.spawn(async move { Some(Msg::Catalog(crate::models::ollama_catalog(&s, &q).await)) });
        } else {
            core.spawn(async move { Some(Msg::Catalog(crate::models::magnitude_catalog().await)) });
        }
    }

    /// The model picker in the sidebar.
    pub fn model_picker(&mut self, ui: &mut Ui, state: &AppState) {
        self.picker_inner(ui, state, true);
    }

    /// The picker without captions, for the command bar.
    pub fn compact_picker(&mut self, ui: &mut Ui, state: &AppState) {
        self.picker_inner(ui, state, false);
    }

    fn picker_inner(&mut self, ui: &mut Ui, state: &AppState, captions: bool) {
        let current = state.store.read(|db| db.settings.default_model.clone()).unwrap_or_default();
        if self.installed.is_empty() && !captions {
            ui.caption("No brains found");
            return;
        }
        if self.installed.is_empty() {
            ui.caption(if self.loaded { "No models yet: open Models" } else { "Looking for models…" });
            return;
        }
        let names: Vec<String> = self.installed.iter().map(|m| m.name.clone()).collect();
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        self.picker = self.installed.iter().position(|m| m.id == current).unwrap_or(usize::MAX);
        let mut pick = self.picker.min(refs.len().saturating_sub(1));
        let width = ui.available_width();
        if self.picker == usize::MAX && captions {
            ui.caption("Pick one:");
        }
        if ComboBox::new(&mut pick, &refs).width(width).show(ui) {
            if let Some(m) = self.installed.get(pick) {
                let id = m.id.clone();
                state.store.write(|db| db.settings.default_model = Some(id));
            }
        }
    }

    /// Settings for the coding agents: where they work and what they may do.
    fn agents(&mut self, core: &Core, ui: &mut Ui) {
        let st = core.state.store.read(|db| db.settings.clone());
        let folder = self.folder.get_or_insert_with(|| if st.agent_folder.is_empty() { crate::agents::default_folder() } else { st.agent_folder.clone() });
        let has_claude = crate::agents::claude_exe().is_some();
        let has_opencode = crate::agents::opencode_exe().is_some();
        let mut edits = st.agent_edits;
        let mut oc_pick = self.opencode_models.iter().position(|m| *m == st.opencode_model).map(|i| i + 1).unwrap_or(0);
        let oc_names: Vec<String> = std::iter::once("OpenCode's default".to_string()).chain(self.opencode_models.iter().cloned()).collect();
        let mut save_folder = false;
        let mut oc_changed = false;
        section(ui, "Coding agents", |ui| {
            ui.spacing = 8.0;
            SettingsRow::new("Claude Code").icon(Icon::Flash, Color::hex(0xd97757)).show(ui, |ui| {
                ui.caption(if has_claude { "installed · uses your Claude sign-in" } else { "not found on this PC" });
            });
            SettingsRow::new("OpenCode").icon(Icon::Flash, Color::hex(0x9aa4ff)).show(ui, |ui| {
                ui.caption(if has_opencode { "installed" } else { "not found on this PC" });
            });
            ui.caption("Working folder: the agents read and change files only inside this folder.");
            ui.horizontal(|ui| {
                let w = ui.available_width() - 70.0;
                let r = ui.add(TextEdit::new(folder).width(w));
                if r.focused && ui.ctx.input.keys.iter().any(|k| k.0 == Key::Enter) {
                    save_folder = true;
                }
                if ui.add(Button::new("Save").small()).clicked() {
                    save_folder = true;
                }
            });
            ui.add(Toggle::new(&mut edits).label("Let agents change files without asking"));
            ui.caption("Off: they can read and suggest, but edits need your say-so. On: Claude Code may edit files and OpenCode runs with --auto.");
            if has_opencode {
                ui.caption("Model OpenCode uses");
                let refs: Vec<&str> = oc_names.iter().map(|s| s.as_str()).collect();
                let w = ui.available_width();
                if ComboBox::new(&mut oc_pick, &refs).width(w).show(ui) {
                    oc_changed = true;
                }
            }
        });
        if save_folder {
            let f = folder.trim().to_string();
            if std::path::Path::new(&f).is_dir() {
                core.state.store.write(|db| db.settings.agent_folder = f);
                ui.ctx.toast(Some(Icon::Check), "Working folder saved");
            } else {
                ui.ctx.toast(Some(Icon::Warning), "That folder doesn't exist");
            }
        }
        if edits != st.agent_edits {
            core.state.store.write(|db| db.settings.agent_edits = edits);
        }
        if oc_changed {
            let m = if oc_pick == 0 { String::new() } else { self.opencode_models[oc_pick - 1].clone() };
            core.state.store.write(|db| db.settings.opencode_model = m);
        }
    }

    pub fn show(&mut self, core: &Core, ui: &mut Ui) {
        let current = core.state.store.read(|db| db.settings.default_model.clone()).unwrap_or_default();
        ui.caption("Choose the brain that answers you. Ollama and Magnitude models run on this PC; Claude Code and OpenCode are coding agents that can also work on files in a folder you choose.");

        let mut make_default: Option<String> = None;
        let mut delete: Option<String> = None;
        let mut load: Option<String> = None;
        let confirm = self.confirm_delete.clone();
        let installed = &self.installed;
        let loaded = self.loaded;
        section(ui, "On this PC", |ui| {
            ui.spacing = 6.0;
            if installed.is_empty() {
                ui.label(if loaded {
                    "No models found. Make sure Ollama or Magnitude is running, or download one below."
                } else {
                    "Looking…"
                });
            }
            for (i, m) in installed.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                let is_default = m.id == current;
                let icon_color = match m.provider.as_str() {
                    "Ollama" => Color::hex(0xff8a1f),
                    "Claude" => Color::hex(0xd97757),
                    "OpenCode" => Color::hex(0x9aa4ff),
                    _ => Color::TEAL,
                };
                let label = if is_default { format!("{}   ✓ in use", m.name) } else { m.name.clone() };
                SettingsRow::new(&label).icon(if m.vision { Icon::Eye } else { Icon::Layers }, icon_color).show(ui, |ui| {
                    let size = if m.size_bytes > 1_000_000 { human_size(m.size_bytes) } else { String::new() };
                    let provider = &m.provider;
                    ui.caption(&if size.is_empty() { provider.to_string() } else { format!("{provider} · {size}") });
                    if !is_default && ui.add(Button::new("Use").small()).clicked() {
                        make_default = Some(m.id.clone());
                    }
                    if m.provider == "Magnitude" && ui.add(Button::new("Load").small().plain()).clicked() {
                        load = Some(m.id.clone());
                    }
                    if m.can_delete {
                        let armed = confirm.as_deref() == Some(m.id.as_str());
                        let b = if armed { Button::new("Delete?").small().tinted(Color::RED) } else { Button::icon_only(Icon::Trash).small().plain() };
                        if ui.add(b).clicked() {
                            delete = Some(m.id.clone());
                        }
                    }
                });
                if !m.detail.is_empty() {
                    ui.caption(&m.detail);
                }
            }
            ui.horizontal(|ui| {
                if ui.add(Button::new("Refresh").icon(Icon::Forward).small().plain()).clicked() {
                    make_default = Some(String::new());
                }
            });
        });
        self.agents(core, ui);
        match make_default {
            Some(id) if id.is_empty() => self.refresh(core),
            Some(id) => {
                core.state.store.write(|db| db.settings.default_model = Some(id.clone()));
                ui.ctx.toast(Some(Icon::Check), "Model changed");
            }
            None => {}
        }
        if let Some(id) = load {
            let s = core.state.clone();
            core.spawn(async move {
                Some(Msg::Toast(match crate::models::ensure_loaded(&s, &id).await {
                    Ok(()) => "Model loaded".into(),
                    Err(e) => e,
                }))
            });
        }
        if let Some(id) = delete {
            if self.confirm_delete.as_deref() == Some(id.as_str()) {
                self.confirm_delete = None;
                let s = core.state.clone();
                core.spawn(async move {
                    Some(Msg::Toast(match crate::models::delete(&s, &id).await {
                        Ok(()) => {
                            s.emit(serde_json::json!({"type":"models_changed"}));
                            "Model removed".into()
                        }
                        Err(e) => e,
                    }))
                });
            } else {
                self.confirm_delete = Some(id);
            }
        }

        // Downloads in progress.
        if !self.pulls.is_empty() {
            let mut clear = false;
            section(ui, "Downloads", |ui| {
                for (model, (status, pct, done, err)) in &self.pulls {
                    ui.horizontal(|ui| {
                        ui.vertical(220.0, |ui| ui.label(model));
                        match (done, err) {
                            (true, Some(e)) => {
                                ui.caption(&format!("Failed: {e}"));
                            }
                            (true, None) => {
                                ui.caption("Done");
                            }
                            _ => {
                                ui.vertical(220.0, |ui| ui.add(ProgressBar::new(pct / 100.0)));
                                ui.caption(&format!("{:.0}%  {status}", pct));
                            }
                        }
                    });
                }
                if self.pulls.values().all(|p| p.2) && ui.add(Button::new("Clear").small().plain()).clicked() {
                    clear = true;
                }
            });
            if clear {
                self.pulls.clear();
            }
        }

        // Catalog.
        let mut do_search = false;
        let mut download: Option<(String, String)> = None;
        section(ui, "Get more models", |ui| {
            let w = ui.available_width();
            if ui.add(Segmented::new(&mut self.source, &["Ollama library", "Magnitude picks"]).width(w.min(420.0))).changed() {
                self.results.clear();
                self.searched = false;
                if self.source == 1 {
                    do_search = true;
                }
            }
            if self.source == 0 {
                ui.horizontal(|ui| {
                    let r = ui.add(TextEdit::new(&mut self.query).hint("Search, e.g. llama, gemma, mistral, coder…").search().width(w - 120.0));
                    if r.focused && ui.ctx.input.keys.iter().any(|k| k.0 == Key::Enter) {
                        do_search = true;
                    }
                    if ui.add(Button::new("Search").prominent()).clicked() {
                        do_search = true;
                    }
                });
                if !self.searched && !self.searching {
                    ui.caption("Leave it empty and press Search to see the most popular models.");
                }
            } else {
                ui.caption("Magnitude suggests models that fit this PC. Its downloads go to its own model folder, which is on C: by default; you can add a folder on another drive in Magnitude.");
                if !self.searched && !self.searching && ui.add(Button::new("Show suggestions").prominent()).clicked() {
                    do_search = true;
                }
            }
            if self.searching {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.caption("Searching…");
                });
            }
            if let Some(e) = &self.error {
                ui.caption(&format!("⚠ {e}"));
            }
            for (i, item) in self.results.iter().enumerate() {
                ui.separator();
                ui.styled_text(&item.name, TextStyle::new(16.0).weight(Weight::Semibold), ui.surface.text_color());
                if !item.description.is_empty() {
                    ui.caption(&item.description);
                }
                let mut meta: Vec<String> = item.tags.clone();
                if item.size_bytes > 0 {
                    meta.push(human_size(item.size_bytes));
                }
                if !item.note.is_empty() {
                    meta.push(item.note.clone());
                }
                if !meta.is_empty() {
                    ui.caption(&meta.join("  ·  "));
                }
                ui.horizontal(|ui| {
                    let key = format!("{}:{}", item.provider, item.name);
                    let mut sel = *self.variant.get(&key).unwrap_or(&0);
                    let choice = if item.variants.len() > 1 {
                        let refs: Vec<&str> = item.variants.iter().map(|s| s.as_str()).collect();
                        ComboBox::new(&mut sel, &refs).width(150.0).show(ui);
                        self.variant.insert(key, sel);
                        item.variants.get(sel).cloned()
                    } else {
                        item.variants.first().cloned()
                    };
                    let target = match (&item.provider[..], choice) {
                        ("Ollama", Some(v)) if v != "latest" && !v.is_empty() => format!("{}:{}", item.name, v),
                        ("Ollama", _) => item.name.clone(),
                        (_, Some(v)) => v,
                        (_, None) => item.name.clone(),
                    };
                    let busy = self.pulls.get(&target).is_some_and(|p| !p.2);
                    let _ = i;
                    if busy {
                        ui.spinner();
                    } else if ui.add(Button::new("Download").icon(Icon::Download)).clicked() {
                        download = Some((item.provider.clone(), target));
                    }
                });
            }
        });
        if do_search {
            self.search(core);
        }
        if let Some((provider, model)) = download {
            self.pulls.insert(model.clone(), ("Starting".into(), 0.0, false, None));
            core.state.rt.spawn(crate::models::pull(core.state.clone(), provider, model));
        }
    }
}
