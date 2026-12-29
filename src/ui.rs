//! TrimRAM main window: menu bar, header, target process, optimization rules,
//! footer actions, status bar and dialogs. Backend modules are used as-is.

use crate::autostart;
use crate::config::{Config, ProcessPriority};
use crate::exe_info::{self, ExeMetadata};
use crate::i18n::{self, Strings};
use crate::icons::{IconCache, UiIcon};
use crate::memory::{
    self, DiskSpaceInfo, MemoryStatus, MemoryWorker, RunningApp, SystemMemoryInfo, TrimTrigger,
};
use crate::single_instance::SingleInstanceGuard;
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_PANEL, ThemeMode};
use crate::toast::{ToastAction, ToastManager};
use crate::tray::{TrayAction, TrayManager};
use crate::update::{self, UpdateStatus};
use eframe::egui::{
    self, Align, Align2, Button, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Id,
    Key, Label, Layout, Margin, Modifiers, Response, RichText, Sense, Shape, Stroke, StrokeKind,
    TextEdit, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const INTERVAL_OPTIONS: [u64; 22] = [
    500, 1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000, 9000, 10000, 15000, 30000, 45000, 60000,
    300000, 600000, 900000, 1800000, 2700000, 3600000, 7200000,
];
const THRESHOLD_OPTIONS: [u64; 26] = [
    50, 100, 200, 300, 400, 500, 600, 700, 800, 900, 1000, 1200, 1400, 1600, 1800, 2000, 2300,
    2600, 2900, 3200, 3500, 3800, 4100, 4400, 4700, 5000,
];
const SYSTEM_RAM_PCT_OPTIONS: [u32; 7] = [50, 60, 70, 75, 80, 85, 90];
const UI_PREFS_KEY: &str = "ui";
const ROW_HEIGHT: f32 = 30.0;
const STAT_HEIGHT: f32 = 46.0;
const CARD_PADDING_X: i8 = 12;

/// (native_label, latin_fallback_label, bcp47_code)
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("English", "English", "en"),
    ("Bahasa Indonesia", "Bahasa Indonesia", "id"),
    ("Deutsch (German)", "Deutsch (German)", "de"),
    ("Español (Spanish)", "Español (Spanish)", "es"),
    ("Français (French)", "Français (French)", "fr"),
    ("日本語 (Japanese)", "Japanese", "ja"),
    ("한국어 (Korean)", "Korean", "ko"),
    ("Português (Brazil)", "Português (Brazil)", "pt-BR"),
    ("简体中文 (Simplified Chinese)", "Simplified Chinese", "zh-CN"),
    ("正體中文 (Traditional Chinese)", "Traditional Chinese", "zh-TW"),
];

fn language_display_name<'a>(
    native: &'a str,
    latin: &'a str,
    code: &str,
    loaded_cjk_group: Option<&'static str>,
) -> &'a str {
    match theme::cjk_group(code) {
        Some(group) if loaded_cjk_group != Some(group) => latin,
        _ => native,
    }
}

// ---------------------------------------------------------------------------
// UI preferences (stored under the "ui" key of trimram.json, next to the exe)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct UiPrefs {
    theme: ThemeMode,
    minimize_to_tray: bool,
    auto_trim: bool,
    extended_enabled: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            minimize_to_tray: true,
            auto_trim: true,
            extended_enabled: true,
        }
    }
}

impl UiPrefs {
    fn read_root() -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(Config::config_path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn load() -> Self {
        Self::read_root()
            .and_then(|root| root.get(UI_PREFS_KEY).cloned())
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default()
    }

    /// Merges the preferences into trimram.json without touching the config fields.
    fn persist(&self) -> Result<(), String> {
        let mut root = Self::read_root()
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| serde_json::Value::Object(Default::default()));
        let value = serde_json::to_value(self).map_err(|e| format!("Could not save preferences: {e}"))?;
        if let Some(map) = root.as_object_mut() {
            map.insert(UI_PREFS_KEY.to_owned(), value);
        }
        let text = serde_json::to_string_pretty(&root)
            .map_err(|e| format!("Could not save preferences: {e}"))?;
        std::fs::write(Config::config_path(), text)
            .map_err(|e| format!("Could not save preferences: {e}"))
    }
}

// ---------------------------------------------------------------------------
// Read-only live statistics (target vs. extended split) using memory.rs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct LiveStats {
    target_mb: f64,
    target_count: usize,
    extended_mb: f64,
    extended_count: usize,
}

struct SamplerShared {
    config: Config,
    stats: LiveStats,
    shutdown: bool,
}

/// Samples working sets once per second with `memory::scan_and_trim(.., false)`,
/// which only queries processes and never trims them.
struct StatsSampler {
    shared: Arc<(Mutex<SamplerShared>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl StatsSampler {
    const PERIOD: Duration = Duration::from_millis(1000);

    fn spawn(config: Config, window_visible: Arc<AtomicBool>, ctx: egui::Context) -> Self {
        let shared = Arc::new((
            Mutex::new(SamplerShared {
                config,
                stats: LiveStats::default(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let thread_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("trimram-ui-sampler".to_owned())
            .spawn(move || {
                let (lock, cvar) = &*thread_shared;
                loop {
                    // Sleep quietly while hidden in system tray (zero wasted polling/repaints).
                    if !window_visible.load(Ordering::Acquire) {
                        let Ok(state) = lock.lock() else { break };
                        if state.shutdown {
                            break;
                        }
                        match cvar.wait_timeout(state, Duration::from_secs(60)) {
                            Ok((state, _)) if !state.shutdown => continue,
                            _ => break,
                        }
                    }

                    let config = match lock.lock() {
                        Ok(state) if !state.shutdown => state.config.clone(),
                        _ => break,
                    };
                    let target_name = Path::new(config.target_exe.trim())
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty());
                    let target_only = Config {
                        extended_processes: Vec::new(),
                        ..config.clone()
                    };
                    let extended_only = Config {
                        target_exe: String::new(),
                        extended_processes: config
                            .extended_processes
                            .into_iter()
                            .filter(|p| {
                                target_name
                                    .as_deref()
                                    .map(|t| !p.trim().eq_ignore_ascii_case(t))
                                    .unwrap_or(true)
                            })
                            .collect(),
                        ..target_only.clone()
                    };
                    let target_res = memory::scan_and_trim(&target_only, false, false);
                    let extended_res = memory::scan_and_trim(&extended_only, false, false);

                    let Ok(mut state) = lock.lock() else { break };
                    state.stats = LiveStats {
                        target_mb: target_res.after_mb,
                        target_count: target_res.process_count,
                        extended_mb: extended_res.after_mb,
                        extended_count: extended_res.process_count,
                    };
                    if window_visible.load(Ordering::Acquire) {
                        ctx.request_repaint();
                    }
                    if state.shutdown {
                        break;
                    }
                    match cvar.wait_timeout(state, Self::PERIOD) {
                        Ok((state, _)) if !state.shutdown => {}
                        _ => break,
                    }
                }
            })
            .ok();
        Self { shared, handle }
    }

    fn wake(&self) {
        let (_, cvar) = &*self.shared;
        cvar.notify_all();
    }

    fn stats(&self) -> LiveStats {
        self.shared.0.lock().map(|s| s.stats).unwrap_or_default()
    }

    fn update_config(&self, config: Config) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.config = config;
            cvar.notify_all();
        }
    }
}

impl Drop for StatsSampler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    #[allow(dead_code)]
    ExtendedProcesses,
    Preferences,
    QuickPick,
    ActivityLog,
    ProcessBreakdown,
    UpdateCheck,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuickPickTab {
    InstalledBrowsers,
    RunningApps,
}

struct AboutState {
    ram: Option<SystemMemoryInfo>,
    disk: Option<DiskSpaceInfo>,
    lifetime_freed_bytes: u64,
    lifetime_trim_count: u64,
    copied_until: Option<Instant>,
}

struct QuickPickBrowser {
    name: String,
    path: String,
    icon_texture: Option<TextureHandle>,
}

struct QuickPickState {
    tab: QuickPickTab,
    browsers: Vec<QuickPickBrowser>,
    running_apps: Vec<RunningApp>,
    search: String,
}

impl QuickPickState {
    fn load(ctx: &egui::Context) -> Self {
        let browsers = exe_info::detect_installed_browsers()
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let icon_texture = b.icon_rgba.map(|(rgba, w, h)| {
                    let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    ctx.load_texture(format!("qp_browser_{i}"), img, TextureOptions::LINEAR)
                });
                QuickPickBrowser {
                    name: b.name,
                    path: b.path,
                    icon_texture,
                }
            })
            .collect();
        let running_apps = memory::list_running_apps();
        Self {
            tab: QuickPickTab::InstalledBrowsers,
            browsers,
            running_apps,
            search: String::new(),
        }
    }

    fn refresh_running(&mut self) {
        self.running_apps = memory::list_running_apps();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrefsTab {
    General,
    Performance,
    Processes,
    Language,
}

impl PrefsTab {
    const ALL: [Self; 4] = [Self::General, Self::Performance, Self::Processes, Self::Language];

    const fn label(self, t: &Strings) -> &'static str {
        match self {
            Self::General => t.tab_general,
            Self::Performance => t.tab_performance,
            Self::Processes => t.tab_processes,
            Self::Language => t.tab_language,
        }
    }

    const fn icon(self) -> UiIcon {
        match self {
            Self::General => UiIcon::Sliders,
            Self::Performance => UiIcon::Gauge,
            Self::Processes => UiIcon::Layers,
            Self::Language => UiIcon::Globe,
        }
    }
}

struct PreferencesDraft {
    tab: PrefsTab,
    show_tray_notifications: bool,
    start_minimized: bool,
    theme: ThemeMode,
    minimize_to_tray: bool,
    process_priority: ProcessPriority,
    allow_save_above_high: bool,
    reduce_on_low_memory: bool,
    pause_on_fullscreen: bool,
    skip_foreground_app: bool,
    extended_processes: Vec<String>,
    process_input: String,
    excluded_processes: Vec<String>,
    excluded_input: String,
    language: String,
    language_search: String,
    backup_status: Option<(String, bool)>,
}

impl PreferencesDraft {
    fn from_app(config: &Config, prefs: &UiPrefs) -> Self {
        Self {
            tab: PrefsTab::General,
            show_tray_notifications: config.show_tray_notifications,
            start_minimized: config.start_minimized,
            theme: prefs.theme,
            minimize_to_tray: prefs.minimize_to_tray,
            process_priority: config.process_priority,
            allow_save_above_high: config.allow_save_above_high,
            reduce_on_low_memory: config.reduce_on_low_memory,
            pause_on_fullscreen: config.pause_on_fullscreen,
            skip_foreground_app: config.skip_foreground_app,
            extended_processes: config.extended_processes.clone(),
            process_input: String::new(),
            excluded_processes: config.excluded_processes.clone(),
            excluded_input: String::new(),
            language: config.language.clone(),
            language_search: String::new(),
            backup_status: None,
        }
    }
}

fn add_unique_processes(target_list: &mut Vec<String>, input: &mut String) -> usize {
    let mut added = 0;
    for part in input.split([',', ';', '\n']) {
        let raw = part.trim();
        if raw.is_empty() {
            continue;
        }
        let base = Path::new(raw)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw)
            .trim();
        if base.is_empty() {
            continue;
        }
        let name = if base.to_ascii_lowercase().ends_with(".exe") {
            base.to_owned()
        } else {
            format!("{base}.exe")
        };
        if !target_list
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&name))
        {
            target_list.push(name);
            added += 1;
        }
    }
    input.clear();
    added
}

struct Notice {
    text: String,
    is_error: bool,
    at: Instant,
}

impl Notice {
    fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            at: Instant::now(),
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            at: Instant::now(),
        }
    }

    fn lifetime(&self) -> Duration {
        Duration::from_secs(if self.is_error { 8 } else { 4 })
    }
}

struct CachedExeInfo {
    path: String,
    metadata: ExeMetadata,
    icon_texture: Option<TextureHandle>,
}

pub struct TrimRamApp {
    single_instance: SingleInstanceGuard,
    worker: MemoryWorker,
    sampler: StatsSampler,
    window_visible: Arc<AtomicBool>,
    loaded_cjk_group: Option<&'static str>,
    tray: Option<TrayManager>,
    toast: ToastManager,
    icons: IconCache,
    cached_exe: Option<CachedExeInfo>,

    /// Last configuration written to trimram.json (what the backend runs with).
    saved_config: Config,
    /// Editable draft bound to the form; applied on Save, reverted on Cancel.
    config: Config,
    prefs: UiPrefs,
    draft_auto_trim: bool,
    draft_extended: bool,

    is_running: bool,
    allow_exit: bool,
    peak_mb: f64,
    extended_peak_mb: f64,
    last_flushed_trim_count: u64,
    last_lifetime_flush: Instant,
    new_process_input: String,
    dialog: Option<Dialog>,
    prefs_draft: Option<PreferencesDraft>,
    quick_pick: Option<QuickPickState>,
    about_state: Option<AboutState>,
    update_state: Arc<Mutex<UpdateStatus>>,
    notice: Option<Notice>,
}

fn effective_config(config: &Config, extended_enabled: bool) -> Config {
    let mut effective = config.clone();
    if !extended_enabled {
        effective.extended_processes.clear();
    }
    effective
}

impl TrimRamApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        mut single_instance: SingleInstanceGuard,
        start_hidden: bool,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        single_instance.start_listener(ctx.clone());
        let (mut config, load_warning) = Config::load();
        config.start_with_windows = autostart::is_windows_autostart_enabled();
        let prefs = UiPrefs::load();

        let loaded_cjk_group = theme::cjk_group(&config.language);
        theme::install_fonts(ctx, &config.language);
        theme::apply(ctx, prefs.theme);

        // Apply saved process priority without panicking if Windows rejects it.
        let _ = memory::apply_process_priority(config.process_priority);

        let mut notice = load_warning.map(Notice::error);
        if config.start_browser_on_launch && !config.target_exe.trim().is_empty() {
            if let Err(err) = autostart::launch_target_browser(&config.target_exe) {
                notice = Some(Notice::error(err));
            }
        }

        let window_visible = Arc::new(AtomicBool::new(!start_hidden));
        let effective = effective_config(&config, prefs.extended_enabled);
        let worker = MemoryWorker::spawn(
            config.clone(),
            prefs.extended_enabled,
            Arc::clone(&window_visible),
            ctx.clone(),
        );
        worker.set_paused(!prefs.auto_trim);
        let sampler = StatsSampler::spawn(effective, Arc::clone(&window_visible), ctx.clone());

        let tray = match TrayManager::new(ctx.clone(), &config.language) {
            Ok(tray) => Some(tray),
            Err(err) => {
                notice = Some(Notice::error(err));
                None
            }
        };

        if start_hidden {
            memory::trim_self_working_set();
        }

        let icons = IconCache::load(ctx);
        let initial_lifetime_count = config.lifetime_trim_count;
        Self {
            single_instance,
            worker,
            sampler,
            window_visible,
            loaded_cjk_group,
            tray,
            toast: ToastManager::default(),
            icons,
            cached_exe: None,
            saved_config: config.clone(),
            config,
            draft_auto_trim: prefs.auto_trim,
            draft_extended: prefs.extended_enabled,
            prefs,
            is_running: true,
            allow_exit: false,
            peak_mb: 0.0,
            extended_peak_mb: 0.0,
            last_flushed_trim_count: initial_lifetime_count,
            last_lifetime_flush: Instant::now(),
            new_process_input: String::new(),
            dialog: None,
            prefs_draft: None,
            quick_pick: None,
            about_state: None,
            update_state: Arc::new(Mutex::new(UpdateStatus::Checking)),
            notice,
        }
    }

    fn sync_lifetime_from_worker(&mut self) {
        let st = self.worker.status();
        self.config.lifetime_freed_bytes = st.lifetime_freed_bytes;
        self.config.lifetime_trim_count = st.lifetime_trim_count;
        self.saved_config.lifetime_freed_bytes = st.lifetime_freed_bytes;
        self.saved_config.lifetime_trim_count = st.lifetime_trim_count;
    }

    fn flush_lifetime_stats(&mut self, force: bool) {
        let st = self.worker.status();
        let changed = st.lifetime_trim_count != self.last_flushed_trim_count
            || st.lifetime_freed_bytes != self.saved_config.lifetime_freed_bytes;
        if !changed {
            return;
        }
        if !force && self.last_lifetime_flush.elapsed() < Duration::from_secs(60) {
            return;
        }
        self.sync_lifetime_from_worker();
        if self.saved_config.save().is_ok() {
            let _ = self.prefs.persist();
            self.last_flushed_trim_count = st.lifetime_trim_count;
            self.last_lifetime_flush = Instant::now();
        }
    }

    fn open_preferences(&mut self) {
        self.open_preferences_tab(PrefsTab::General);
    }

    fn open_preferences_tab(&mut self, tab: PrefsTab) {
        let mut draft = PreferencesDraft::from_app(&self.config, &self.prefs);
        draft.tab = tab;
        self.prefs_draft = Some(draft);
        self.dialog = Some(Dialog::Preferences);
    }

    fn open_quick_pick(&mut self, ctx: &egui::Context) {
        self.quick_pick = Some(QuickPickState::load(ctx));
        self.dialog = Some(Dialog::QuickPick);
    }

    fn export_config_backup(&mut self, t: &Strings) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("trimram-backup.json")
            .add_filter("JSON (*.json)", &["json"])
            .save_file()
        else {
            return;
        };

        let mut cfg = self.saved_config.clone();
        cfg.sync_active_from_top_level();
        cfg.sanitize();
        let res = serde_json::to_value(&cfg)
            .and_then(|mut root| {
                if let Some(map) = root.as_object_mut() {
                    map.insert(UI_PREFS_KEY.to_owned(), serde_json::to_value(self.prefs)?);
                }
                serde_json::to_string_pretty(&root)
            })
            .map_err(|e| format!("Export error: {e}"))
            .and_then(|json| std::fs::write(&path, json).map_err(|e| format!("Write error: {e}")));

        if let Some(draft) = self.prefs_draft.as_mut() {
            draft.backup_status = Some(match res {
                Ok(()) => (t.backup_export_ok.to_owned(), false),
                Err(err) => (err, true),
            });
        }
    }

    fn import_config_backup(&mut self, ctx: &egui::Context, t: &Strings) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON (*.json)", &["json"])
            .pick_file()
        else {
            return;
        };

        let content = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(_) => {
                if let Some(draft) = self.prefs_draft.as_mut() {
                    draft.backup_status = Some((t.backup_import_invalid.to_owned(), true));
                }
                return;
            }
        };

        let root: serde_json::Value = match serde_json::from_str::<serde_json::Value>(&content) {
            Ok(v) if v.is_object() => v,
            _ => {
                if let Some(draft) = self.prefs_draft.as_mut() {
                    draft.backup_status = Some((t.backup_import_invalid.to_owned(), true));
                }
                return;
            }
        };

        let mut imported_cfg: Config = match serde_json::from_value(root.clone()) {
            Ok(c) => c,
            Err(_) => {
                if let Some(draft) = self.prefs_draft.as_mut() {
                    draft.backup_status = Some((t.backup_import_invalid.to_owned(), true));
                }
                return;
            }
        };
        imported_cfg.sanitize();

        let imported_prefs: UiPrefs = root
            .get(UI_PREFS_KEY)
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(self.prefs);

        // Apply imported configuration immediately across UI, registry, theme, language & worker.
        self.config = imported_cfg.clone();
        self.saved_config = imported_cfg;
        self.prefs = imported_prefs;
        self.draft_auto_trim = self.prefs.auto_trim;
        self.draft_extended = self.prefs.extended_enabled;
        self.peak_mb = 0.0;
        self.extended_peak_mb = 0.0;
        self.cached_exe = None;

        let _ = autostart::set_windows_autostart(self.saved_config.start_with_windows);
        let _ = self.saved_config.save();
        self.persist_prefs();
        theme::apply(ctx, self.prefs.theme);
        if let Some(tray) = &self.tray {
            tray.set_language(&self.saved_config.language);
        }
        let needed_cjk = theme::cjk_group(&self.saved_config.language);
        if needed_cjk != self.loaded_cjk_group {
            theme::install_fonts(ctx, &self.saved_config.language);
            self.loaded_cjk_group = needed_cjk;
        }
        let _ = memory::apply_process_priority(self.saved_config.process_priority);
        self.sync_backend();

        let new_t = i18n::strings(&self.saved_config.language);
        let mut refreshed = PreferencesDraft::from_app(&self.config, &self.prefs);
        refreshed.backup_status = Some((new_t.backup_import_ok.to_owned(), false));
        self.prefs_draft = Some(refreshed);
    }

    fn cancel_preferences(&mut self, ctx: &egui::Context) {
        theme::apply(ctx, self.prefs.theme);
        self.prefs_draft = None;
        self.dialog = None;
    }

    fn save_preferences(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.prefs_draft.take() else {
            self.dialog = None;
            return;
        };

        let requested_priority = draft.process_priority;
        let blocked_persist = !draft.allow_save_above_high && requested_priority.is_high_or_above();
        let persisted_priority = if blocked_persist {
            ProcessPriority::Normal
        } else {
            requested_priority
        };

        // Reset extended peak if the extended process list changed.
        if draft.extended_processes != self.saved_config.extended_processes {
            self.extended_peak_mb = 0.0;
        }

        // Update both active draft and saved config for Preferences-owned fields.
        for cfg in [&mut self.config, &mut self.saved_config] {
            cfg.show_tray_notifications = draft.show_tray_notifications;
            cfg.start_minimized = draft.start_minimized;
            cfg.process_priority = persisted_priority;
            cfg.allow_save_above_high = draft.allow_save_above_high;
            cfg.reduce_on_low_memory = draft.reduce_on_low_memory;
            cfg.pause_on_fullscreen = draft.pause_on_fullscreen;
            cfg.skip_foreground_app = draft.skip_foreground_app;
            cfg.extended_processes = draft.extended_processes.clone();
            cfg.excluded_processes = draft.excluded_processes.clone();
            cfg.language = draft.language.clone();
            cfg.sync_active_from_top_level();
        }

        self.sync_lifetime_from_worker();
        self.prefs.theme = draft.theme;
        self.prefs.minimize_to_tray = draft.minimize_to_tray;
        theme::apply(ctx, self.prefs.theme);

        if let Err(err) = self.saved_config.save() {
            self.notify(Notice::error(err));
            self.dialog = None;
            return;
        }
        self.last_flushed_trim_count = self.saved_config.lifetime_trim_count;
        self.last_lifetime_flush = Instant::now();
        self.persist_prefs();
        self.sync_backend();

        if let Some(tray) = &self.tray {
            tray.set_language(&self.saved_config.language);
        }
        let needed_cjk = theme::cjk_group(&self.saved_config.language);
        if needed_cjk != self.loaded_cjk_group {
            theme::install_fonts(ctx, &self.saved_config.language);
            self.loaded_cjk_group = needed_cjk;
        }

        let t = i18n::strings(&self.saved_config.language);
        // Apply requested priority for the current session (never panics on failure).
        if let Err(err) = memory::apply_process_priority(requested_priority) {
            self.notify(Notice::error(err));
        } else if blocked_persist {
            self.notify(Notice::info(t.notice_priority_session_only));
        } else {
            self.notify(Notice::info(t.notice_prefs_saved));
        }
        self.dialog = None;
    }

    // -- State helpers -------------------------------------------------------

    fn notify(&mut self, notice: Notice) {
        self.notice = Some(notice);
    }

    fn is_dirty(&self) -> bool {
        self.draft_auto_trim != self.prefs.auto_trim
            || self.draft_extended != self.prefs.extended_enabled
            || serde_json::to_value(&self.config).ok() != serde_json::to_value(&self.saved_config).ok()
    }

    fn sync_backend(&mut self) {
        self.saved_config.sync_active_from_top_level();
        let effective = effective_config(&self.saved_config, self.prefs.extended_enabled);
        self.worker
            .update_config(self.saved_config.clone(), self.prefs.extended_enabled);
        self.worker
            .set_paused(!self.is_running || !self.prefs.auto_trim);
        self.sampler.update_config(effective);
    }

    fn persist_prefs(&mut self) {
        if let Err(err) = self.prefs.persist() {
            self.notify(Notice::error(err));
        }
    }

    fn save_settings(&mut self) {
        if let Err(err) = autostart::set_windows_autostart(self.config.start_with_windows) {
            self.config.start_with_windows = autostart::is_windows_autostart_enabled();
            self.notify(Notice::error(err));
            return;
        }
        self.sync_lifetime_from_worker();
        if let Err(err) = self.config.save() {
            self.notify(Notice::error(err));
            return;
        }
        self.last_flushed_trim_count = self.config.lifetime_trim_count;
        self.last_lifetime_flush = Instant::now();

        if self.config.target_exe != self.saved_config.target_exe {
            self.peak_mb = 0.0;
        }
        if self.config.extended_processes != self.saved_config.extended_processes
            || self.draft_extended != self.prefs.extended_enabled
        {
            self.extended_peak_mb = 0.0;
        }
        self.saved_config = self.config.clone();
        self.prefs.auto_trim = self.draft_auto_trim;
        self.prefs.extended_enabled = self.draft_extended;
        self.persist_prefs();
        self.sync_backend();
        let t = i18n::strings(&self.saved_config.language);
        self.notify(Notice::info(t.notice_saved));
    }

    fn discard_changes(&mut self) {
        self.config = self.saved_config.clone();
        self.draft_auto_trim = self.prefs.auto_trim;
        self.draft_extended = self.prefs.extended_enabled;
        let t = i18n::strings(&self.saved_config.language);
        self.notify(Notice::info(t.notice_discarded));
    }

    fn toggle_running(&mut self) {
        self.is_running = !self.is_running;
        self.sync_backend();
        let t = i18n::strings(&self.saved_config.language);
        self.notify(Notice::info(if self.is_running {
            t.notice_resumed
        } else {
            t.notice_paused
        }));
    }

    fn trim_now(&mut self) {
        self.worker.request_trim_now();
        let t = i18n::strings(&self.saved_config.language);
        self.notify(Notice::info(t.notice_trimming));
    }

    fn request_exit(&mut self, ctx: &egui::Context) {
        self.flush_lifetime_stats(true);
        self.toast.dismiss();
        self.allow_exit = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn show_main_window(&mut self, ctx: &egui::Context) {
        self.toast.dismiss();
        self.window_visible.store(true, Ordering::Release);
        self.worker.wake();
        self.sampler.wake();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn browse_target(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Select target executable")
            .add_filter("Applications (*.exe)", &["exe"]);
        if let Some(dir) = Path::new(self.config.target_exe.trim()).parent() {
            if dir.is_dir() {
                dialog = dialog.set_directory(dir);
            }
        }
        if let Some(path) = dialog.pick_file() {
            self.config.target_exe = path.display().to_string();
        }
    }

    fn add_extended_process(&mut self) {
        let raw = self.new_process_input.trim();
        let name = Path::new(raw)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw)
            .trim()
            .to_owned();
        if name.is_empty() {
            return;
        }
        let name = if name.to_ascii_lowercase().ends_with(".exe") {
            name
        } else {
            format!("{name}.exe")
        };
        if self
            .config
            .extended_processes
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&name))
        {
            self.notify(Notice::error(format!("{name} is already in the list.")));
            return;
        }
        self.config.extended_processes.push(name);
        self.new_process_input.clear();
    }

    // -- Input & integration -------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT | Modifiers::ALT, Key::F4)) {
            self.request_exit(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) && self.is_dirty() {
            self.save_settings();
        }
    }

    fn handle_tray_actions(&mut self, ctx: &egui::Context) {
        let actions = match &self.tray {
            Some(tray) => tray.drain_actions(),
            None => return,
        };
        for action in actions {
            match action {
                TrayAction::Open => self.show_main_window(ctx),
                TrayAction::TrimNow => self.trim_now(),
                TrayAction::TogglePause => self.toggle_running(),
                TrayAction::Exit => self.request_exit(ctx),
            }
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if !close_requested {
            return;
        }
        if !self.allow_exit && self.prefs.minimize_to_tray && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_visible.store(false, Ordering::Release);
            if self.saved_config.show_tray_notifications {
                self.toast.show_minimized(
                    ctx,
                    &self.saved_config.target_exe,
                    &self.saved_config.language,
                );
            }
            // Release idle pages of TrimRAM itself when minimizing to tray.
            memory::trim_self_working_set();
        } else {
            self.toast.dismiss();
        }
    }

    // -- Menu bar ------------------------------------------------------------

    fn menu_bar(&mut self, ui: &mut Ui, ctx: &egui::Context, p: &Palette, t: &Strings) {
        let icon_tint = p.text_secondary;
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(t.menu_file, |ui| {
                ui.set_min_width(205.0);
                if ui
                    .add(self.icons.button(UiIcon::Settings, t.menu_preferences, 14.0, icon_tint))
                    .clicked()
                {
                    self.open_preferences();
                    ui.close();
                }
                if ui
                    .add(self.icons.button(UiIcon::History, t.menu_activity_log, 14.0, icon_tint))
                    .clicked()
                {
                    self.dialog = Some(Dialog::ActivityLog);
                    ui.close();
                }
                let (pause_icon, pause_label) = if self.is_running {
                    (UiIcon::Pause, t.menu_pause)
                } else {
                    (UiIcon::Play, t.menu_resume)
                };
                if ui
                    .add(self.icons.button(pause_icon, pause_label, 14.0, icon_tint))
                    .clicked()
                {
                    self.toggle_running();
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(
                        self.icons
                            .button(UiIcon::LogOut, t.menu_exit, 14.0, icon_tint)
                            .shortcut_text("Shift+Alt+F4"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.request_exit(ctx);
                }
            });
            ui.menu_button(t.menu_help, |ui| {
                ui.set_min_width(205.0);
                if ui
                    .add(self.icons.button(UiIcon::RotateCw, t.menu_check_updates, 14.0, icon_tint))
                    .clicked()
                {
                    self.start_update_check(ctx);
                    self.dialog = Some(Dialog::UpdateCheck);
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(self.icons.button(UiIcon::BookOpen, t.menu_documentation, 14.0, icon_tint))
                    .clicked()
                {
                    update::open_url_safe(update::DOCS_URL);
                    ui.close();
                }
                if ui
                    .add(self.icons.button(UiIcon::Bug, t.menu_report_issue, 14.0, icon_tint))
                    .clicked()
                {
                    update::open_url_safe(update::ISSUES_URL);
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(self.icons.button(UiIcon::Info, t.menu_about, 14.0, icon_tint))
                    .clicked()
                {
                    self.open_about();
                    ui.close();
                }
            });
        });
    }

    // -- Header --------------------------------------------------------------

    fn header(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        fullscreen_paused: bool,
        battery_paused: bool,
        foreground_skipped: bool,
    ) {
        let total_w = ui.available_width();
        let trim_btn_w = ui
            .painter()
            .layout_no_wrap(t.btn_trim_now.to_owned(), FontId::proportional(13.0), p.text)
            .size()
            .x
            + 44.0;
        let status_lbl = if !self.is_running {
            t.status_paused
        } else if fullscreen_paused {
            t.status_paused_fullscreen
        } else if battery_paused {
            t.status_paused_battery
        } else if foreground_skipped {
            t.status_paused_in_focus
        } else {
            t.status_active
        };
        let status_btn_w = 10.0
            + 8.0
            + 7.0
            + ui.painter()
                .layout_no_wrap(status_lbl.to_owned(), FontId::proportional(13.0), p.text)
                .size()
                .x
            + 12.0;
        let right_group_w = trim_btn_w + status_btn_w + 16.0;
        // Logo (32) + spacing (8 + 2) + gap before buttons (8)
        let left_text_w = (total_w - 32.0 - 18.0 - right_group_w).max(110.0);

        ui.horizontal(|ui| {
            let (logo_rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
            theme::paint_logo(ui, logo_rect);
            ui.add_space(2.0);

            ui.allocate_ui_with_layout(
                vec2(left_text_w, 38.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(left_text_w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            RichText::new("TrimRAM")
                                .font(theme::semibold(17.0))
                                .color(p.text),
                        );
                        Frame::NONE
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .inner_margin(Margin::symmetric(5, 0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!("v{APP_VERSION}"))
                                        .size(11.0)
                                        .color(p.text_secondary),
                                );
                            });
                    });
                    ui.add(
                        Label::new(
                            RichText::new(t.app_subtitle)
                                .size(11.5)
                                .color(p.text_secondary),
                        )
                        .wrap(),
                    );
                },
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        self.icons
                            .button(UiIcon::Zap, t.btn_trim_now, 14.0, p.text_secondary)
                            .min_size(vec2(0.0, 28.0)),
                    )
                    .on_hover_text(t.tip_trim_now)
                    .clicked()
                {
                    self.trim_now();
                }
                let hint = if !self.is_running {
                    t.tip_paused
                } else if fullscreen_paused {
                    t.summary_paused_fullscreen
                } else if battery_paused {
                    t.summary_paused_battery
                } else if foreground_skipped {
                    t.summary_paused_in_focus
                } else {
                    t.tip_active
                };
                if status_toggle(
                    ui,
                    p,
                    self.is_running
                        && !fullscreen_paused
                        && !battery_paused
                        && !foreground_skipped,
                    status_lbl,
                )
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.toggle_running();
                }
            });
        });
    }

    // -- Target process ------------------------------------------------------

    fn ensure_exe_info(&mut self, ctx: &egui::Context) {
        let target = self.config.target_exe.trim();
        if target.is_empty() {
            self.cached_exe = None;
            return;
        }
        if let Some(cached) = &self.cached_exe {
            if cached.path.eq_ignore_ascii_case(target) {
                return;
            }
        }

        let info = exe_info::load_exe_info(target);
        let icon_texture = info.icon_rgba.map(|(rgba, w, h)| {
            let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            ctx.load_texture("target_exe_icon", image, TextureOptions::LINEAR)
        });
        self.cached_exe = Some(CachedExeInfo {
            path: target.to_owned(),
            metadata: info.metadata,
            icon_texture,
        });
    }

    fn target_section(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        status: &MemoryStatus,
        stats: &LiveStats,
    ) {
        let ctx = ui.ctx().clone();
        self.ensure_exe_info(&ctx);

        let target = self.config.target_exe.trim().to_owned();
        let has_target = !target.is_empty();
        let exe_name = Path::new(&target)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&target)
            .to_owned();

        let (display_name, version, publisher, icon_tex) = match &self.cached_exe {
            Some(c) => (
                c.metadata.display_name.clone(),
                c.metadata.version.clone(),
                c.metadata.publisher.clone(),
                c.icon_texture.clone(),
            ),
            None => (None, None, None, None),
        };

        let has_publisher = has_target && publisher.is_some();
        let row_h = if has_publisher { 46.0 } else { 36.0 };

        // Compact Multi-Target Profile Bar
        let mut switch_to: Option<usize> = None;
        let mut add_new_profile = false;
        let mut remove_profile = false;
        let active_idx = self.config.active_profile_index;
        let profile_count = self.config.profiles.len();
        let active_profile_name = self.config.active_profile().name.clone();
        let mut profile_enabled = self.config.active_profile().enabled;

        ui.horizontal(|ui| {
            let chevron = p.text_secondary;
            egui::ComboBox::from_id_salt("profile_selector")
                .width(175.0)
                .height(200.0)
                .selected_text(&active_profile_name)
                .icon(move |ui, rect, _visuals, _open| {
                    let c = rect.center();
                    ui.painter().add(Shape::line(
                        vec![
                            pos2(c.x - 4.0, c.y - 2.0),
                            pos2(c.x, c.y + 2.0),
                            pos2(c.x + 4.0, c.y - 2.0),
                        ],
                        Stroke::new(1.25, chevron),
                    ));
                })
                .show_ui(ui, |ui| {
                    for (idx, prof) in self.config.profiles.iter().enumerate() {
                        let label = if prof.enabled {
                            prof.name.clone()
                        } else {
                            format!("{} ({})", prof.name, t.stat_off)
                        };
                        if ui.selectable_label(idx == active_idx, label).clicked() {
                            switch_to = Some(idx);
                        }
                    }
                    ui.separator();
                    if ui.selectable_label(false, t.profile_add_new).clicked() {
                        add_new_profile = true;
                    }
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if profile_count > 1
                    && ui
                        .add(
                            Button::new(RichText::new("x").size(12.0).color(p.text_secondary))
                                .min_size(vec2(24.0, 22.0)),
                        )
                        .on_hover_text(t.tip_delete_profile)
                        .clicked()
                {
                    remove_profile = true;
                }
                if checkbox(ui, p, &mut profile_enabled, t.profile_enabled).changed() {
                    if let Some(prof) = self.config.profiles.get_mut(active_idx) {
                        prof.enabled = profile_enabled;
                    }
                }
            });
        });

        if let Some(idx) = switch_to {
            self.config.select_profile(idx);
            self.peak_mb = 0.0;
            self.extended_peak_mb = 0.0;
        } else if add_new_profile {
            self.config.add_profile();
            self.peak_mb = 0.0;
            self.extended_peak_mb = 0.0;
        } else if remove_profile && self.config.remove_active_profile() {
            self.peak_mb = 0.0;
            self.extended_peak_mb = 0.0;
        }

        card_divider(ui, p);

        ui.horizontal(|ui| {
            let (glyph_rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            if let Some(tex) = icon_tex {
                let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(tex.id(), glyph_rect, uv, Color32::WHITE);
            } else {
                theme::paint_app_glyph(ui.painter(), glyph_rect, p, has_target);
            }

            let browse_w = (ui
                .painter()
                .layout_no_wrap(t.btn_browse.to_owned(), FontId::proportional(13.0), p.text)
                .size()
                .x
                + 44.0)
                .max(96.0);
            // Reserve space for Browse button + Quick-Pick chevron button (28px + 4px gap)
            let text_width = (ui.available_width() - browse_w - 48.0).max(80.0);
            ui.allocate_ui_with_layout(vec2(text_width, row_h), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(text_width);
                ui.spacing_mut().item_spacing.y = 1.0;

                // Title row: running status dot + ProductName/FileDescription + optional FileVersion
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if has_target {
                        let (dot_rect, dot_resp) =
                            ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        let dot_color = if stats.target_count > 0 {
                            p.metric_current
                        } else {
                            p.border_strong
                        };
                        ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);
                        let dot_tip = if stats.target_count > 0 {
                            t.stat_running
                        } else {
                            t.stat_not_running
                        };
                        dot_resp.on_hover_text(dot_tip);
                    }

                    let title = if !has_target {
                        t.no_target_selected.to_owned()
                    } else {
                        let base = display_name.as_deref().unwrap_or(exe_name.as_str());
                        match version.as_deref() {
                            Some(ver) => format!("{base}  {ver}"),
                            None => base.to_owned(),
                        }
                    };
                    ui.add(
                        Label::new(
                            RichText::new(title)
                                .font(theme::semibold(13.0))
                                .color(p.text),
                        )
                        .truncate(),
                    );
                });

                // Optional publisher line
                if let Some(pub_name) = publisher.as_deref().filter(|_| has_target) {
                    ui.add(
                        Label::new(
                            RichText::new(pub_name)
                                .size(11.0)
                                .color(p.text_secondary),
                        )
                        .truncate(),
                    );
                }

                // Path (clickable to reveal in Explorer) or placeholder
                if has_target {
                    let font = FontId::proportional(11.5);
                    let shown = truncate_middle(ui, &target, &font, text_width);
                    let resp = ui
                        .add(
                            Label::new(RichText::new(shown).font(font).color(p.text_secondary))
                                .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(format!("{target}\n{}", t.tip_open_in_explorer));
                    if resp.hovered() {
                        ui.painter().hline(
                            resp.rect.x_range(),
                            resp.rect.bottom() - 1.0,
                            Stroke::new(1.0, p.text_secondary),
                        );
                    }
                    if resp.clicked() {
                        exe_info::open_in_explorer(&target);
                    }
                } else {
                    ui.add(
                        Label::new(
                            RichText::new(t.target_placeholder_desc)
                                .size(11.5)
                                .color(p.text_secondary),
                        )
                        .truncate(),
                    );
                }
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if quick_pick_chevron_button(ui, p)
                    .on_hover_text(t.tip_quick_pick)
                    .clicked()
                {
                    self.open_quick_pick(&ctx);
                }
                if ui
                    .add(
                        self.icons
                            .button(UiIcon::FolderOpen, t.btn_browse, 14.0, p.text_secondary)
                            .min_size(vec2(96.0, 28.0)),
                    )
                    .clicked()
                {
                    self.browse_target();
                }
            });
        });

        card_divider(ui, p);
        self.stats_grid(ui, p, t, status, stats);
        card_divider(ui, p);
        self.savings_sparkline_row(ui, p, t, status);
    }

    fn savings_sparkline_row(&mut self, ui: &mut Ui, p: &Palette, t: &Strings, status: &MemoryStatus) {
        let freed_mb = status.total_freed_bytes as f64 / (1024.0 * 1024.0);
        let summary_text = format!(
            "{}: {} ({}x)",
            t.label_freed,
            format_mb(freed_mb),
            status.trim_count
        );
        let text_w = ui
            .painter()
            .layout_no_wrap(summary_text.clone(), FontId::monospace(11.5), p.text_secondary)
            .size()
            .x;
        let spark_w = (ui.available_width() - text_w - 14.0).max(80.0);

        let mut open_log = false;
        let lifetime_mb = status.lifetime_freed_bytes as f64 / (1024.0 * 1024.0);
        let freed_tip = format!(
            "{}: {} ({}x)\n{}: {} ({}x)\n{}",
            t.tip_session_saved,
            format_mb(freed_mb),
            status.trim_count,
            t.tip_all_time_saved,
            format_mb(lifetime_mb),
            status.lifetime_trim_count,
            t.tip_open_activity_log
        );
        ui.horizontal(|ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(spark_w, 22.0), Sense::hover());
            paint_mini_sparkline(ui.painter(), rect, p, &status.ram_history);
            resp.on_hover_text(t.tip_sparkline);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let lbl_resp = ui
                    .add(
                        Label::new(
                            RichText::new(summary_text)
                                .font(FontId::monospace(11.5))
                                .color(p.text_secondary),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(freed_tip);
                if lbl_resp.hovered() {
                    ui.painter().hline(
                        lbl_resp.rect.x_range(),
                        lbl_resp.rect.bottom() - 1.0,
                        Stroke::new(1.0, p.text_secondary),
                    );
                }
                if lbl_resp.clicked() {
                    open_log = true;
                }
            });
        });

        if open_log {
            self.dialog = Some(Dialog::ActivityLog);
        }
    }

    fn stats_grid(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        status: &MemoryStatus,
        stats: &LiveStats,
    ) {
        let total = ui.available_width();
        let widths = [total * 0.42, total * 0.21, total * 0.37];
        let has_saved_target = !self.saved_config.target_exe.trim().is_empty();
        let extended_on = self.prefs.extended_enabled;
        let extended_configured = self.saved_config.extended_processes.len();
        let mut open_extended_prefs = false;
        let mut open_process_breakdown = false;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            // Working set / Peak
            let resp = stat_cell(ui, p, widths[0], false, |ui| {
                caption(ui, p, t.stat_working_set);
                if !has_saved_target {
                    metric_placeholder(ui, p, t.stat_no_target);
                } else if stats.target_count == 0 {
                    metric_placeholder(ui, p, t.stat_not_running);
                } else {
                    ui.with_layout(Layout::left_to_right(Align::Max), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            RichText::new(format_mb(stats.target_mb))
                                .font(FontId::monospace(15.0))
                                .color(p.metric_current),
                        );
                        ui.label(
                            RichText::new(format!("/ {}", format_mb(self.peak_mb)))
                                .font(FontId::monospace(12.0))
                                .color(p.metric_peak),
                        );
                    });
                }
                ui.add_space(2.0);
                let fraction = if self.peak_mb > 0.0 {
                    (stats.target_mb / self.peak_mb) as f32
                } else {
                    0.0
                };
                usage_bar(ui, p, fraction);
            });
            let mut ws_tip = String::new();
            if self.peak_mb > 0.0 {
                let pct = ((stats.target_mb / self.peak_mb) * 100.0).clamp(0.0, 100.0);
                ws_tip.push_str(&format!("{pct:.0}% {}", t.tip_of_peak));
            }
            if let Some(freed) = status.last_freed_mb {
                if !ws_tip.is_empty() {
                    ws_tip.push('\n');
                }
                ws_tip.push_str(&format!("{}: {}", t.tip_last_freed, format_mb(freed)));
            }
            if !ws_tip.is_empty() {
                ws_tip.push('\n');
            }
            ws_tip.push_str(&format!(
                "{}: {}",
                t.tip_all_monitored,
                format_mb(status.total_ram_mb)
            ));
            resp.on_hover_text(ws_tip);

            // Processes (clickable -> Process Breakdown modal)
            let proc_tip = format!(
                "{}: {}\n{}: {}\n{}",
                t.tip_target_label,
                stats.target_count,
                t.tip_extended_label,
                stats.extended_count,
                t.tip_open_process_breakdown
            );
            let resp = stat_cell(ui, p, widths[1], true, |ui| {
                caption(ui, p, t.stat_processes);
                let num_resp = ui
                    .add(
                        Label::new(
                            RichText::new(status.process_count.to_string())
                                .font(FontId::monospace(15.0))
                                .color(p.text),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(&proc_tip);
                if num_resp.hovered() {
                    ui.painter().hline(
                        num_resp.rect.x_range(),
                        num_resp.rect.bottom() - 1.0,
                        Stroke::new(1.0, p.accent),
                    );
                }
                if num_resp.clicked() {
                    open_process_breakdown = true;
                }
            });
            resp.on_hover_text(proc_tip);

            // Extended usage
            let resp = stat_cell(ui, p, widths[2], true, |ui| {
                caption(ui, p, t.stat_extended_usage);
                if !extended_on {
                    metric_placeholder(ui, p, t.stat_off);
                } else if extended_configured == 0 {
                    let link_resp = ui
                        .add(
                            Label::new(
                                RichText::new(t.stat_none_added)
                                    .size(13.0)
                                    .color(p.accent),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(t.tip_click_add_extended);
                    if link_resp.hovered() {
                        ui.painter().hline(
                            link_resp.rect.x_range(),
                            link_resp.rect.bottom() - 1.0,
                            Stroke::new(1.0, p.accent),
                        );
                    }
                    if link_resp.clicked() {
                        open_extended_prefs = true;
                    }
                } else if stats.extended_count == 0 {
                    metric_placeholder(ui, p, t.stat_not_running);
                } else {
                    ui.with_layout(Layout::left_to_right(Align::Max), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(
                            RichText::new(format_mb(stats.extended_mb))
                                .font(FontId::monospace(14.0))
                                .color(p.metric_current),
                        );
                        ui.label(
                            RichText::new(format!("/ {}", format_mb(self.extended_peak_mb)))
                                .font(FontId::monospace(11.5))
                                .color(p.metric_peak),
                        );
                    });
                }
            });
            let ext_tip = if !extended_on {
                t.stat_off.to_owned()
            } else if extended_configured == 0 {
                t.tip_click_add_extended.to_owned()
            } else {
                t.tip_extended_running
                    .replace("{running}", &stats.extended_count.to_string())
                    .replace("{total}", &extended_configured.to_string())
            };
            resp.on_hover_text(ext_tip);
        });

        if open_extended_prefs {
            self.open_preferences_tab(PrefsTab::Processes);
        } else if open_process_breakdown {
            self.dialog = Some(Dialog::ProcessBreakdown);
        }
    }

    // -- Optimization rules --------------------------------------------------

    fn rules_section(&mut self, ui: &mut Ui, p: &Palette, t: &Strings) {
        // 1-Click Presets (Gentle / Balanced / Aggressive / Custom)
        let current_preset = detect_preset(
            self.config.interval_ms,
            self.config.enable_threshold,
            self.config.threshold_mb,
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let presets = [
                (TrimPreset::Gentle, t.preset_gentle, t.tip_preset_gentle),
                (TrimPreset::Balanced, t.preset_balanced, t.tip_preset_balanced),
                (TrimPreset::Aggressive, t.preset_aggressive, t.tip_preset_aggressive),
            ];
            for (preset, label, tip) in presets {
                let selected = current_preset == Some(preset);
                if preset_pill(ui, p, label, selected).on_hover_text(tip).clicked() {
                    let (interval, threshold) = preset.values();
                    self.config.interval_ms = interval;
                    self.config.threshold_mb = threshold;
                    self.config.enable_threshold = true;
                    self.draft_auto_trim = true;
                }
            }
            if current_preset.is_none() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Frame::NONE
                        .fill(p.surface_alt)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(t.preset_custom)
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                        });
                });
            }
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(ui, p, &mut self.draft_auto_trim, t.rule_reduce_every);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.draft_auto_trim, |ui| {
                    value_combo(ui, p, "interval_ms", &mut self.config.interval_ms, &INTERVAL_OPTIONS, |v| {
                        format!("{v} ms")
                    });
                });
            });
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(ui, p, &mut self.config.enable_threshold, t.rule_only_when_exceeds);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.config.enable_threshold, |ui| {
                    value_combo(ui, p, "threshold_mb", &mut self.config.threshold_mb, &THRESHOLD_OPTIONS, |v| {
                        format!("{v} MB")
                    });
                });
            });
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(
                ui,
                p,
                &mut self.config.enable_system_ram_threshold,
                t.rule_system_ram_exceeds,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.config.enable_system_ram_threshold, |ui| {
                    let chevron = p.text_secondary;
                    egui::ComboBox::from_id_salt("system_ram_pct")
                        .width(112.0)
                        .height(200.0)
                        .selected_text(format!("{}%", self.config.system_ram_threshold_pct))
                        .icon(move |ui, rect, _visuals, _open| {
                            let c = rect.center();
                            ui.painter().add(Shape::line(
                                vec![
                                    pos2(c.x - 4.0, c.y - 2.0),
                                    pos2(c.x, c.y + 2.0),
                                    pos2(c.x + 4.0, c.y - 2.0),
                                ],
                                Stroke::new(1.25, chevron),
                            ));
                        })
                        .show_ui(ui, |ui| {
                            for &pct in &SYSTEM_RAM_PCT_OPTIONS {
                                ui.selectable_value(
                                    &mut self.config.system_ram_threshold_pct,
                                    pct,
                                    format!("{pct}%"),
                                );
                            }
                        });
                });
            });
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(
                ui,
                p,
                &mut self.config.pause_on_battery,
                t.rule_pause_on_battery,
            );
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(
                ui,
                p,
                &mut self.config.start_browser_on_launch,
                t.rule_start_browser,
            );
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(ui, p, &mut self.draft_extended, t.rule_enable_extended);
            let count = self.config.extended_processes.len();
            ui.label(
                RichText::new(format!("{count} {}", t.rule_added_suffix))
                    .size(11.5)
                    .color(p.text_secondary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(Button::new(t.btn_manage).min_size(vec2(84.0, 28.0)))
                    .clicked()
                {
                    self.open_preferences_tab(PrefsTab::Processes);
                }
            });
        });
        card_divider(ui, p);

        rule_row(ui, |ui| {
            checkbox(
                ui,
                p,
                &mut self.config.start_with_windows,
                t.rule_launch_windows,
            );
        });

        if self.config.start_browser_on_launch && self.config.start_with_windows {
            ui.indent("both_autostart_note", |ui| {
                ui.add(
                    Label::new(
                        RichText::new(t.note_both_autostart)
                            .size(11.5)
                            .color(p.text_secondary),
                    )
                    .wrap(),
                );
            });
            ui.add_space(2.0);
        }
    }

    // -- Footer & status bar -------------------------------------------------

    fn footer(&mut self, ui: &mut Ui, p: &Palette, t: &Strings) {
        let dirty = self.is_dirty();
        ui.horizontal(|ui| {
            if dirty {
                ui.label(
                    RichText::new(t.unsaved_changes)
                        .size(12.0)
                        .color(p.text_secondary),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, t.btn_save, dirty)
                    .on_hover_text(t.tip_save)
                    .clicked()
                {
                    self.save_settings();
                }
                if ui
                    .add_enabled(dirty, Button::new(t.btn_cancel).min_size(vec2(80.0, 28.0)))
                    .clicked()
                {
                    self.discard_changes();
                }
            });
        });
    }

    fn summary(&self, t: &Strings, status: &MemoryStatus) -> String {
        let cfg = &self.saved_config;
        let has_targets = !cfg.target_exe.trim().is_empty()
            || (self.prefs.extended_enabled && !cfg.extended_processes.is_empty());
        if !self.is_running {
            t.summary_paused.to_owned()
        } else if status.fullscreen_paused {
            t.summary_paused_fullscreen.to_owned()
        } else if status.battery_paused {
            t.summary_paused_battery.to_owned()
        } else if status.waiting_system_ram {
            t.summary_waiting_ram
                .replace("{pct}", &cfg.system_ram_threshold_pct.to_string())
        } else if status.foreground_skipped {
            t.summary_paused_in_focus.to_owned()
        } else if !has_targets {
            t.summary_no_target.to_owned()
        } else if !self.prefs.auto_trim {
            t.summary_auto_off.to_owned()
        } else if cfg.enable_threshold {
            format!(
                "{} {} {} {} MB",
                t.summary_trimming_over_prefix,
                format_interval(cfg.interval_ms, t),
                t.summary_when_over,
                cfg.threshold_mb
            )
        } else {
            format!(
                "{} {}",
                t.summary_trimming_over_prefix,
                format_interval(cfg.interval_ms, t)
            )
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, p: &Palette, t: &Strings, status: &MemoryStatus) {
        let panel_rect = ui.max_rect().expand2(vec2(f32::from(CARD_PADDING_X), 4.0));
        ui.painter().hline(
            panel_rect.x_range(),
            panel_rect.top() + 0.5,
            Stroke::new(1.0, p.border),
        );

        if let Some(notice) = &self.notice {
            let remaining = notice.lifetime().saturating_sub(notice.at.elapsed());
            if remaining.is_zero() {
                self.notice = None;
            } else {
                ui.ctx().request_repaint_after(remaining);
            }
        }

        ui.horizontal(|ui| {
            let (text, color) = match &self.notice {
                Some(n) if n.is_error => (n.text.clone(), p.error),
                Some(n) => (n.text.clone(), p.text),
                None => (self.summary(t, status), p.text_secondary),
            };
            let last_trim = status
                .last_trim_time
                .as_deref()
                .map(|ts| format!("{} {ts}", t.last_trim_prefix))
                .unwrap_or_else(|| t.last_trim_not_yet.to_owned());

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // System RAM Pressure indicator (rightmost)
                let sys = status.system_mem;
                if sys.total_bytes > 0 {
                    let used_gb = sys.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let avail_gb = sys.avail_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let total_gb = sys.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let load = sys.load_percent;
                    let load_color = if load > 85 {
                        p.error
                    } else if load >= 70 {
                        p.warning
                    } else {
                        p.metric_current
                    };
                    let tip = format!(
                        "{}: {:.1} GB\n{}: {:.1} GB\n{}: {:.1} GB\n{}: {}%",
                        t.sys_ram_used,
                        used_gb,
                        t.sys_ram_avail,
                        avail_gb,
                        t.sys_ram_total,
                        total_gb,
                        t.sys_ram_load,
                        load
                    );

                    let (bar_rect, bar_resp) =
                        ui.allocate_exact_size(vec2(36.0, 12.0), Sense::hover());
                    let track = egui::Rect::from_center_size(bar_rect.center(), vec2(36.0, 4.0));
                    ui.painter()
                        .rect_filled(track, CornerRadius::same(2), p.track);
                    let frac = (load as f32 / 100.0).clamp(0.0, 1.0);
                    if frac > 0.0 {
                        let fill = egui::Rect::from_min_size(
                            track.min,
                            vec2(track.width() * frac, track.height()),
                        );
                        ui.painter()
                            .rect_filled(fill, CornerRadius::same(2), load_color);
                    }
                    bar_resp.on_hover_text(&tip);

                    ui.label(
                        RichText::new(format!("({load}%)"))
                            .font(FontId::monospace(10.5))
                            .color(load_color),
                    )
                    .on_hover_text(&tip);

                    ui.label(
                        RichText::new(format!("RAM: {used_gb:.1}/{total_gb:.1} GB"))
                            .font(FontId::monospace(10.5))
                            .color(p.text_secondary),
                    )
                    .on_hover_text(tip);

                    // Hairline vertical divider between Last trim and System RAM
                    let (sep_rect, _) = ui.allocate_exact_size(vec2(1.0, 12.0), Sense::hover());
                    ui.painter().vline(
                        sep_rect.center().x,
                        sep_rect.y_range(),
                        Stroke::new(1.0, p.border_strong),
                    );
                }

                ui.label(RichText::new(last_trim).size(11.0).color(p.text_secondary))
                    .on_hover_text(format!(
                        "Processes trimmed in the last pass: {}",
                        status.last_trimmed_count
                    ));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(text).size(11.0).color(color)).truncate());
                });
            });
        });
    }

    // -- Dialogs -------------------------------------------------------------

    fn show_dialog(&mut self, ctx: &egui::Context, p: &Palette, t: &Strings, viewport_w: f32) {
        let Some(dialog) = self.dialog else { return };

        if dialog == Dialog::Preferences {
            let active_theme = self
                .prefs_draft
                .as_ref()
                .map(|d| d.theme)
                .unwrap_or(self.prefs.theme);
            let dp = Palette::for_mode(active_theme);
            let frame = Frame::NONE
                .fill(dp.surface)
                .stroke(Stroke::new(1.0, dp.border))
                .corner_radius(CornerRadius::same(RADIUS_PANEL + 2))
                .inner_margin(Margin::ZERO)
                .shadow(dp.dialog_shadow());

            let mut action = PrefsDialogAction::None;
            let response = egui::Modal::new(Id::unique("dialog_preferences"))
                .frame(frame)
                .backdrop_color(dp.backdrop)
                .show(ctx, |ui| {
                    action = self.preferences_dialog(ui, &dp, t, ctx, viewport_w);
                });

            match action {
                PrefsDialogAction::Save => self.save_preferences(ctx),
                PrefsDialogAction::Cancel => self.cancel_preferences(ctx),
                PrefsDialogAction::ExportBackup => self.export_config_backup(t),
                PrefsDialogAction::ImportBackup => self.import_config_backup(ctx, t),
                PrefsDialogAction::None if response.should_close() => {
                    self.cancel_preferences(ctx);
                }
                PrefsDialogAction::None => {}
            }
            return;
        }

        let id = match dialog {
            Dialog::ExtendedProcesses => "dialog_extended",
            Dialog::QuickPick => "dialog_quick_pick",
            Dialog::ActivityLog => "dialog_activity_log",
            Dialog::ProcessBreakdown => "dialog_process_breakdown",
            Dialog::UpdateCheck => "dialog_update_check",
            Dialog::About => "dialog_about",
            Dialog::Preferences => unreachable!(),
        };
        let frame = Frame::NONE
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_PANEL + 2))
            .inner_margin(Margin::same(18))
            .shadow(p.dialog_shadow());

        let mut close = false;
        let response = egui::Modal::new(Id::unique(id))
            .frame(frame)
            .backdrop_color(p.backdrop)
            .show(ctx, |ui| {
                close = match dialog {
                    Dialog::ExtendedProcesses => self.extended_dialog(ui, p, t),
                    Dialog::QuickPick => self.quick_pick_dialog(ui, p, t, viewport_w),
                    Dialog::ActivityLog => self.activity_log_dialog(ui, p, t, ctx, viewport_w),
                    Dialog::ProcessBreakdown => {
                        self.process_breakdown_dialog(ui, p, t, ctx, viewport_w)
                    }
                    Dialog::UpdateCheck => self.update_check_dialog(ui, p, t, ctx),
                    Dialog::About => self.about_dialog(ui, p, t, ctx),
                    Dialog::Preferences => unreachable!(),
                };
            });
        if close || response.should_close() {
            self.quick_pick = None;
            self.about_state = None;
            self.dialog = None;
        }
    }

    fn activity_log_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        ctx: &egui::Context,
        viewport_w: f32,
    ) -> bool {
        let dialog_w = (viewport_w - 44.0).clamp(400.0, 446.0);
        ui.set_width(dialog_w);
        ui.set_max_width(dialog_w);

        dialog_title(ui, p, t.activity_log_title);
        ui.add_space(8.0);

        self.flush_lifetime_stats(false);

        let status = self.worker.status();
        let entries = &status.activity_log;

        let c_time = 56.0;
        let c_target = 96.0;
        let c_ba = 128.0;
        let c_freed = 68.0;
        let _c_trigger = (dialog_w - c_time - c_target - c_ba - c_freed - 8.0).max(52.0);

        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(dialog_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Table header
                let (hdr, _) = ui.allocate_exact_size(vec2(dialog_w, 24.0), Sense::hover());
                ui.painter().rect_filled(
                    hdr,
                    CornerRadius {
                        nw: RADIUS_CONTROL,
                        ne: RADIUS_CONTROL,
                        sw: 0,
                        se: 0,
                    },
                    p.window_bg,
                );
                ui.painter().hline(hdr.x_range(), hdr.bottom() - 0.5, Stroke::new(1.0, p.border));

                let x0 = hdr.left() + 8.0;
                let x1 = x0 + c_time;
                let x2 = x1 + c_target;
                let x3 = x2 + c_ba;
                let x4 = x3 + c_freed;

                for (x, label) in [
                    (x0, t.col_time),
                    (x1, t.col_target),
                    (x2, t.col_before_after),
                    (x3, t.col_freed),
                    (x4, t.col_trigger),
                ] {
                    ui.painter().text(
                        pos2(x, hdr.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        theme::semibold(11.0),
                        p.text_secondary,
                    );
                }

                egui::ScrollArea::vertical()
                    .id_salt("activity_log_scroll")
                    .max_height(250.0)
                    .min_scrolled_height(220.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if entries.is_empty() {
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.add(
                                    Label::new(
                                        RichText::new(t.activity_log_empty)
                                            .size(12.0)
                                            .color(p.text_secondary),
                                    )
                                    .wrap(),
                                );
                            });
                            return;
                        }

                        for (idx, entry) in entries.iter().enumerate() {
                            let (row, resp) =
                                ui.allocate_exact_size(vec2(dialog_w, 24.0), Sense::hover());
                            if resp.hovered() {
                                ui.painter().rect_filled(row, CornerRadius::ZERO, p.control_hover);
                            }
                            let trigger_str = match entry.trigger {
                                TrimTrigger::Auto => t.trigger_auto,
                                TrimTrigger::Manual => t.trigger_manual,
                                TrimTrigger::Hotkey => t.trigger_hotkey,
                            };
                            let target_short = truncate_middle(
                                ui,
                                &entry.target_name,
                                &FontId::proportional(11.5),
                                c_target - 8.0,
                            );
                            let ba_str = format!(
                                "{:.0} -> {:.0} MB",
                                entry.before_mb, entry.after_mb
                            );
                            let freed_str = format!("-{}", format_mb(entry.freed_mb));

                            let y = row.center().y;
                            ui.painter().text(
                                pos2(x0, y),
                                Align2::LEFT_CENTER,
                                &entry.timestamp,
                                FontId::monospace(11.0),
                                p.text_secondary,
                            );
                            ui.painter().text(
                                pos2(x1, y),
                                Align2::LEFT_CENTER,
                                target_short,
                                FontId::proportional(11.5),
                                p.text,
                            );
                            ui.painter().text(
                                pos2(x2, y),
                                Align2::LEFT_CENTER,
                                ba_str,
                                FontId::monospace(11.0),
                                p.text_secondary,
                            );
                            ui.painter().text(
                                pos2(x3, y),
                                Align2::LEFT_CENTER,
                                freed_str,
                                FontId::monospace(11.0),
                                p.metric_current,
                            );
                            ui.painter().text(
                                pos2(x4, y),
                                Align2::LEFT_CENTER,
                                trigger_str,
                                FontId::proportional(11.0),
                                p.text_secondary,
                            );

                            resp.on_hover_text(format!(
                                "{} | {} ({} PID)\n{:.1} MB -> {:.1} MB (-{})",
                                entry.timestamp,
                                entry.target_name,
                                entry.process_count,
                                entry.before_mb,
                                entry.after_mb,
                                format_mb(entry.freed_mb)
                            ));

                            if idx + 1 < entries.len() {
                                ui.painter().hline(
                                    row.x_range(),
                                    row.bottom() - 0.5,
                                    Stroke::new(1.0, p.separator),
                                );
                            }
                        }
                    });
            });

        ui.add_space(12.0);
        let mut close = false;
        let has_entries = !entries.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(has_entries, Button::new(t.btn_clear).min_size(vec2(72.0, 28.0)))
                .clicked()
            {
                self.worker.clear_activity_log();
            }
            if ui
                .add_enabled(has_entries, Button::new(t.btn_copy).min_size(vec2(72.0, 28.0)))
                .clicked()
            {
                let mut plain = format!(
                    "{}\t{}\t{}\t{}\t{}\n",
                    t.col_time, t.col_target, t.col_before_after, t.col_freed, t.col_trigger
                );
                for e in entries {
                    let trig = match e.trigger {
                        TrimTrigger::Auto => t.trigger_auto,
                        TrimTrigger::Manual => t.trigger_manual,
                        TrimTrigger::Hotkey => t.trigger_hotkey,
                    };
                    plain.push_str(&format!(
                        "{}\t{}\t{:.1} MB -> {:.1} MB\t-{}\t{}\n",
                        e.timestamp,
                        e.target_name,
                        e.before_mb,
                        e.after_mb,
                        format_mb(e.freed_mb),
                        trig
                    ));
                }
                ctx.copy_text(plain);
                self.notify(Notice::info(t.notice_log_copied));
            }
            let has_lifetime = status.lifetime_trim_count > 0 || status.lifetime_freed_bytes > 0;
            if ui
                .add_enabled(
                    has_lifetime,
                    Button::new(t.btn_reset_stats).min_size(vec2(82.0, 28.0)),
                )
                .clicked()
            {
                self.worker.reset_lifetime_stats();
                self.flush_lifetime_stats(true);
                self.notify(Notice::info(t.notice_stats_reset));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = primary_button(ui, p, t.btn_close, true).clicked();
            });
        });
        close
    }

    fn process_breakdown_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        ctx: &egui::Context,
        viewport_w: f32,
    ) -> bool {
        let dialog_w = (viewport_w - 56.0).clamp(400.0, 460.0);
        ui.set_width(dialog_w);
        ui.set_max_width(dialog_w);

        let status = self.worker.status();
        let pids = &status.active_pids;

        ui.horizontal(|ui| {
            dialog_title(ui, p, t.process_breakdown_title);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} {}  |  {}",
                        pids.len(),
                        t.stat_processes.to_lowercase(),
                        format_mb(status.total_ram_mb)
                    ))
                    .font(FontId::monospace(11.5))
                    .color(p.text_secondary),
                );
            });
        });
        ui.add_space(8.0);

        let c_pid = 64.0;
        let c_name = 176.0;
        let c_ws = 104.0;
        let _c_status = (dialog_w - c_pid - c_name - c_ws - 8.0).max(70.0);

        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(dialog_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Table header
                let (hdr, _) = ui.allocate_exact_size(vec2(dialog_w, 24.0), Sense::hover());
                ui.painter().rect_filled(
                    hdr,
                    CornerRadius {
                        nw: RADIUS_CONTROL,
                        ne: RADIUS_CONTROL,
                        sw: 0,
                        se: 0,
                    },
                    p.window_bg,
                );
                ui.painter().hline(hdr.x_range(), hdr.bottom() - 0.5, Stroke::new(1.0, p.border));

                let x0 = hdr.left() + 10.0;
                let x1 = x0 + c_pid;
                let x2 = x1 + c_name;
                let x3 = x2 + c_ws;

                for (x, label) in [
                    (x0, t.col_pid),
                    (x1, t.col_process_name),
                    (x2, t.col_working_set),
                    (x3, t.col_status),
                ] {
                    ui.painter().text(
                        pos2(x, hdr.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        theme::semibold(11.0),
                        p.text_secondary,
                    );
                }

                egui::ScrollArea::vertical()
                    .id_salt("process_breakdown_scroll")
                    .max_height(250.0)
                    .min_scrolled_height(200.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if pids.is_empty() {
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.add(
                                    Label::new(
                                        RichText::new(t.process_breakdown_empty)
                                            .size(12.0)
                                            .color(p.text_secondary),
                                    )
                                    .wrap(),
                                );
                            });
                            return;
                        }

                        for (idx, entry) in pids.iter().enumerate() {
                            let (row, resp) =
                                ui.allocate_exact_size(vec2(dialog_w, 24.0), Sense::hover());
                            if resp.hovered() {
                                ui.painter().rect_filled(row, CornerRadius::ZERO, p.control_hover);
                            }
                            let y = row.center().y;
                            let name_short = truncate_middle(
                                ui,
                                &entry.name,
                                &FontId::monospace(11.5),
                                c_name - 10.0,
                            );
                            let (status_str, status_color) = if entry.excluded {
                                (t.status_excluded, p.warning)
                            } else {
                                (t.status_active, p.metric_current)
                            };

                            ui.painter().text(
                                pos2(x0, y),
                                Align2::LEFT_CENTER,
                                entry.pid.to_string(),
                                FontId::monospace(11.0),
                                p.text_secondary,
                            );
                            ui.painter().text(
                                pos2(x1, y),
                                Align2::LEFT_CENTER,
                                name_short,
                                FontId::monospace(11.5),
                                p.text,
                            );
                            ui.painter().text(
                                pos2(x2, y),
                                Align2::LEFT_CENTER,
                                format_mb(entry.working_set_mb),
                                FontId::monospace(11.0),
                                p.text,
                            );
                            ui.painter().text(
                                pos2(x3, y),
                                Align2::LEFT_CENTER,
                                status_str,
                                FontId::proportional(11.0),
                                status_color,
                            );

                            if idx + 1 < pids.len() {
                                ui.painter().hline(
                                    row.x_range(),
                                    row.bottom() - 0.5,
                                    Stroke::new(1.0, p.separator),
                                );
                            }
                        }
                    });
            });

        ui.add_space(12.0);
        let mut close = false;
        let has_pids = !pids.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(has_pids, Button::new(t.btn_copy).min_size(vec2(72.0, 28.0)))
                .clicked()
            {
                let mut plain = format!(
                    "{}\t{}\t{}\t{}\n",
                    t.col_pid, t.col_process_name, t.col_working_set, t.col_status
                );
                for e in pids {
                    let st = if e.excluded {
                        t.status_excluded
                    } else {
                        t.status_active
                    };
                    plain.push_str(&format!(
                        "{}\t{}\t{}\t{}\n",
                        e.pid,
                        e.name,
                        format_mb(e.working_set_mb),
                        st
                    ));
                }
                ctx.copy_text(plain);
                self.notify(Notice::info(t.notice_pids_copied));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = primary_button(ui, p, t.btn_close, true).clicked();
            });
        });
        close
    }

    fn quick_pick_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        viewport_w: f32,
    ) -> bool {
        let Some(qp) = self.quick_pick.as_mut() else {
            return true;
        };

        let dialog_w = (viewport_w - 56.0).clamp(360.0, 420.0);
        ui.set_width(dialog_w);
        ui.set_max_width(dialog_w);

        dialog_title(ui, p, t.quick_pick_title);
        ui.add_space(8.0);

        segmented_wide(
            ui,
            p,
            &mut qp.tab,
            &[
                (QuickPickTab::InstalledBrowsers, t.quick_pick_browsers),
                (QuickPickTab::RunningApps, t.quick_pick_running),
            ],
            dialog_w,
        );
        ui.add_space(10.0);

        let mut picked_path: Option<String> = None;

        match qp.tab {
            QuickPickTab::InstalledBrowsers => {
                Frame::NONE
                    .fill(p.surface_alt)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(dialog_w - 8.0);
                        ui.set_min_height(240.0);
                        if qp.browsers.is_empty() {
                            ui.add_space(12.0);
                            ui.add(
                                Label::new(
                                    RichText::new(t.quick_pick_no_browsers)
                                        .size(12.0)
                                        .color(p.text_secondary),
                                )
                                .wrap(),
                            );
                            return;
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("qp_browsers_scroll")
                            .max_height(240.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for b in &qp.browsers {
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(row_w, 42.0),
                                        Sense::click(),
                                    );
                                    if resp.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(RADIUS_CONTROL),
                                            p.control_hover,
                                        );
                                    }
                                    if resp.clicked() {
                                        picked_path = Some(b.path.clone());
                                    }
                                    let icon_rect = egui::Rect::from_min_size(
                                        pos2(rect.left() + 8.0, rect.center().y - 12.0),
                                        vec2(24.0, 24.0),
                                    );
                                    if let Some(tex) = &b.icon_texture {
                                        let uv = egui::Rect::from_min_max(
                                            pos2(0.0, 0.0),
                                            pos2(1.0, 1.0),
                                        );
                                        ui.painter().image(tex.id(), icon_rect, uv, Color32::WHITE);
                                    } else {
                                        theme::paint_app_glyph(ui.painter(), icon_rect, p, true);
                                    }
                                    let text_x = icon_rect.right() + 10.0;
                                    let text_max_w = (rect.right() - text_x - 8.0).max(60.0);
                                    ui.painter().text(
                                        pos2(text_x, rect.top() + 13.0),
                                        Align2::LEFT_CENTER,
                                        &b.name,
                                        theme::semibold(12.5),
                                        p.text,
                                    );
                                    let path_font = FontId::proportional(11.0);
                                    let short = truncate_middle(ui, &b.path, &path_font, text_max_w);
                                    ui.painter().text(
                                        pos2(text_x, rect.bottom() - 12.0),
                                        Align2::LEFT_CENTER,
                                        short,
                                        path_font,
                                        p.text_secondary,
                                    );
                                    resp.on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(&b.path);
                                }
                            });
                    });
            }
            QuickPickTab::RunningApps => {
                ui.horizontal(|ui| {
                    let refresh_w = 80.0;
                    let search_w = (dialog_w - refresh_w - 8.0).max(140.0);
                    ui.add(
                        TextEdit::singleline(&mut qp.search)
                            .hint_text(t.quick_pick_search_apps)
                            .desired_width(search_w)
                            .margin(Margin::symmetric(8, 5)),
                    );
                    if ui
                        .add(Button::new(t.btn_refresh).min_size(vec2(refresh_w, 28.0)))
                        .clicked()
                    {
                        qp.refresh_running();
                    }
                });
                ui.add_space(6.0);

                let q = qp.search.trim().to_ascii_lowercase();
                let filtered: Vec<&RunningApp> = qp
                    .running_apps
                    .iter()
                    .filter(|a| {
                        q.is_empty()
                            || a.exe_name.to_ascii_lowercase().contains(&q)
                            || a.full_path.to_ascii_lowercase().contains(&q)
                    })
                    .collect();

                Frame::NONE
                    .fill(p.surface_alt)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(dialog_w - 8.0);
                        ui.set_min_height(206.0);
                        if filtered.is_empty() {
                            ui.add_space(12.0);
                            ui.add(
                                Label::new(
                                    RichText::new(t.quick_pick_no_apps)
                                        .size(12.0)
                                        .color(p.text_secondary),
                                )
                                .wrap(),
                            );
                            return;
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("qp_running_scroll")
                            .max_height(206.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for app in &filtered {
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(row_w, 30.0),
                                        Sense::click(),
                                    );
                                    if resp.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(RADIUS_CONTROL),
                                            p.control_hover,
                                        );
                                    }
                                    if resp.clicked() {
                                        picked_path = Some(app.full_path.clone());
                                    }
                                    let label = if app.process_count > 1 {
                                        format!("{} ({})", app.exe_name, app.process_count)
                                    } else {
                                        app.exe_name.clone()
                                    };
                                    ui.painter().text(
                                        pos2(rect.left() + 8.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        FontId::monospace(12.0),
                                        p.text,
                                    );
                                    ui.painter().text(
                                        pos2(rect.right() - 8.0, rect.center().y),
                                        Align2::RIGHT_CENTER,
                                        format_mb(app.total_ram_mb),
                                        FontId::monospace(12.0),
                                        p.metric_current,
                                    );
                                    resp.on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(&app.full_path);
                                }
                            });
                    });
            }
        }

        if let Some(path) = picked_path {
            self.config.target_exe = path;
            return true;
        }

        ui.add_space(12.0);
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = ui
                .add(Button::new(t.btn_close).min_size(vec2(80.0, 28.0)))
                .clicked();
        });
        close
    }

    fn extended_dialog(&mut self, ui: &mut Ui, p: &Palette, t: &Strings) -> bool {
        ui.set_width(360.0);
        dialog_title(ui, p, t.ext_dialog_title);
        ui.add_space(2.0);
        ui.label(
            RichText::new(t.ext_dialog_desc)
                .size(12.0)
                .color(p.text_secondary),
        );
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            let input = ui.add(
                TextEdit::singleline(&mut self.new_process_input)
                    .hint_text("e.g. discord.exe")
                    .desired_width(ui.available_width() - 72.0)
                    .margin(Margin::symmetric(8, 5)),
            );
            let submitted = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add(Button::new(t.btn_add).min_size(vec2(64.0, 28.0))).clicked() || submitted {
                self.add_extended_process();
                input.request_focus();
            }
        });
        ui.add_space(8.0);

        let mut remove: Option<usize> = None;
        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(150.0);
                if self.config.extended_processes.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t.ext_empty)
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt("extended_list")
                    .max_height(176.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let count = self.config.extended_processes.len();
                        for (idx, name) in self.config.extended_processes.iter().enumerate() {
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), 30.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.set_min_height(30.0);
                                    ui.label(RichText::new(name).font(FontId::monospace(12.5)).color(p.text));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(Button::new(RichText::new(t.btn_remove).size(12.0)).min_size(vec2(0.0, 24.0)))
                                            .clicked()
                                        {
                                            remove = Some(idx);
                                        }
                                    });
                                },
                            );
                            if idx + 1 < count {
                                let rect = ui.available_rect_before_wrap();
                                ui.painter().hline(
                                    rect.x_range(),
                                    rect.top() - 2.0,
                                    Stroke::new(1.0, p.separator),
                                );
                            }
                        }
                    });
            });
        if let Some(idx) = remove {
            self.config.extended_processes.remove(idx);
        }

        ui.add_space(16.0);
        let mut done = false;
        ui.horizontal(|ui| {
            let count = self.config.extended_processes.len();
            ui.label(
                RichText::new(format!(
                    "{count} {}",
                    if count == 1 {
                        t.ext_process_singular
                    } else {
                        t.ext_process_plural
                    }
                ))
                .size(12.0)
                .color(p.text_secondary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = primary_button(ui, p, t.btn_done, true).clicked();
            });
        });
        done
    }

    fn preferences_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        ctx: &egui::Context,
        viewport_w: f32,
    ) -> PrefsDialogAction {
        let Some(draft) = self.prefs_draft.as_mut() else {
            return PrefsDialogAction::Cancel;
        };

        const SIDEBAR_W: f32 = 135.0;
        const BODY_H: f32 = 352.0;
        const FOOTER_H: f32 = 48.0;
        let modal_w = (viewport_w - 20.0).clamp(450.0, 540.0);
        let content_w = modal_w - SIDEBAR_W;

        let sidebar_bg = if draft.theme == ThemeMode::Light {
            p.window_bg
        } else {
            p.status_bar
        };

        ui.set_width(modal_w);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let mut body_action = PrefsDialogAction::None;

        // 2-column body: left navigation sidebar + right content area
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // Left Sidebar (135px)
            let (sidebar_rect, _) =
                ui.allocate_exact_size(vec2(SIDEBAR_W, BODY_H), Sense::hover());
            ui.painter().rect_filled(
                sidebar_rect,
                CornerRadius {
                    nw: RADIUS_PANEL + 2,
                    ne: 0,
                    sw: 0,
                    se: 0,
                },
                sidebar_bg,
            );
            ui.painter().vline(
                sidebar_rect.right() - 0.5,
                sidebar_rect.y_range(),
                Stroke::new(1.0, p.border),
            );

            let sidebar_inner = sidebar_rect.shrink2(vec2(10.0, 14.0));
            let mut sb_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(sidebar_inner)
                    .layout(Layout::top_down(Align::Min)),
            );
            sb_ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
            sb_ui.label(
                RichText::new(t.prefs_title)
                    .font(theme::semibold(14.5))
                    .color(p.text),
            );
            sb_ui.add_space(10.0);

            for tab in PrefsTab::ALL {
                let icon_id = self.icons.texture_id(tab.icon());
                if sidebar_nav_item(&mut sb_ui, p, icon_id, tab.label(t), draft.tab == tab)
                    .clicked()
                {
                    draft.tab = tab;
                }
            }

            // Right Content Panel
            let (content_rect, _) =
                ui.allocate_exact_size(vec2(content_w, BODY_H), Sense::hover());
            let content_inner = content_rect.shrink2(vec2(16.0, 14.0));
            let mut body_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(content_inner)
                    .layout(Layout::top_down(Align::Min)),
            );
            body_ui.set_max_width(content_inner.width());
            body_ui.spacing_mut().item_spacing = vec2(8.0, 6.0);

            let tray_available = self.tray.is_some();
            egui::ScrollArea::vertical()
                .id_salt(("prefs_body", draft.tab as u8))
                .auto_shrink([false, false])
                .show(&mut body_ui, |ui| {
                    ui.set_max_width(ui.available_width());
                    match draft.tab {
                        PrefsTab::General => {
                            body_action =
                                prefs_tab_general(ui, p, t, ctx, &self.icons, draft, tray_available);
                        }
                        PrefsTab::Performance => {
                            prefs_tab_performance(ui, p, t, draft);
                        }
                        PrefsTab::Processes => {
                            prefs_tab_processes(ui, p, t, draft);
                        }
                        PrefsTab::Language => {
                            prefs_tab_language(ui, p, t, self.loaded_cjk_group, draft);
                        }
                    }
                });
        });

        // Bottom Footer Bar (Cancel / Save)
        let (footer_rect, _) = ui.allocate_exact_size(vec2(modal_w, FOOTER_H), Sense::hover());
        ui.painter().rect_filled(
            footer_rect,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: RADIUS_PANEL + 2,
                se: RADIUS_PANEL + 2,
            },
            p.surface_alt,
        );
        ui.painter().hline(
            footer_rect.x_range(),
            footer_rect.top() + 0.5,
            Stroke::new(1.0, p.border),
        );

        let footer_inner = footer_rect.shrink2(vec2(14.0, 10.0));
        let mut footer_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(footer_inner)
                .layout(Layout::right_to_left(Align::Center)),
        );
        footer_ui.spacing_mut().item_spacing = vec2(8.0, 0.0);

        let mut action = body_action;
        if primary_button(&mut footer_ui, p, t.btn_save, true).clicked() {
            action = PrefsDialogAction::Save;
        }
        if footer_ui
            .add(Button::new(t.btn_cancel).min_size(vec2(80.0, 28.0)))
            .clicked()
        {
            action = PrefsDialogAction::Cancel;
        }
        action
    }

    fn start_update_check(&self, ctx: &egui::Context) {
        let repaint_ctx = ctx.clone();
        update::spawn_update_check(APP_VERSION, Arc::clone(&self.update_state), move || {
            repaint_ctx.request_repaint();
        });
    }

    fn update_check_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        t: &Strings,
        ctx: &egui::Context,
    ) -> bool {
        ui.set_width(360.0);
        ui.label(
            RichText::new(t.update_title)
                .font(theme::semibold(15.0))
                .color(p.text),
        );
        ui.add_space(10.0);

        let status = self
            .update_state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateStatus::Failed);

        match &status {
            UpdateStatus::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add_space(4.0);
                    ui.add(
                        Label::new(RichText::new(t.update_checking).size(12.5).color(p.text))
                            .wrap(),
                    );
                });
            }
            UpdateStatus::UpToDate { current, latest } => {
                ui.add(
                    Label::new(
                        RichText::new(t.update_up_to_date)
                            .font(theme::semibold(13.0))
                            .color(p.metric_current),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.update_current_version))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("v{current}"))
                            .font(FontId::monospace(12.0))
                            .color(p.text),
                    );
                });
                if latest != current {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{}:", t.update_latest_version))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.label(
                            RichText::new(format!("v{latest}"))
                                .font(FontId::monospace(12.0))
                                .color(p.text_secondary),
                        );
                    });
                }
            }
            UpdateStatus::UpdateAvailable {
                current, latest, ..
            } => {
                ui.add(
                    Label::new(
                        RichText::new(t.update_available)
                            .font(theme::semibold(13.0))
                            .color(p.accent),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.update_current_version))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("v{current}"))
                            .font(FontId::monospace(12.0))
                            .color(p.text),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.update_latest_version))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("v{latest}"))
                            .font(FontId::monospace(12.0))
                            .color(p.metric_current),
                    );
                });
            }
            UpdateStatus::NoReleasesYet => {
                ui.add(
                    Label::new(
                        RichText::new(t.update_no_releases)
                            .size(12.5)
                            .color(p.text),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.update_current_version))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("v{APP_VERSION}"))
                            .font(FontId::monospace(12.0))
                            .color(p.text),
                    );
                });
            }
            UpdateStatus::Failed => {
                ui.add(
                    Label::new(RichText::new(t.update_failed).size(12.5).color(p.warning)).wrap(),
                );
            }
        }

        ui.add_space(18.0);
        let mut done = false;
        ui.horizontal(|ui| {
            match &status {
                UpdateStatus::UpdateAvailable { release_url, .. } => {
                    if primary_button(ui, p, t.update_open_release, true).clicked() {
                        update::open_url_safe(release_url);
                    }
                }
                UpdateStatus::NoReleasesYet | UpdateStatus::Failed => {
                    if ui
                        .add(Button::new(t.update_retry).min_size(vec2(0.0, 28.0)))
                        .clicked()
                    {
                        self.start_update_check(ctx);
                    }
                }
                _ => {}
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close_clicked = if matches!(status, UpdateStatus::UpdateAvailable { .. }) {
                    ui.add(Button::new(t.btn_close).min_size(vec2(76.0, 28.0)))
                        .clicked()
                } else {
                    primary_button(ui, p, t.btn_close, true).clicked()
                };
                if close_clicked {
                    done = true;
                }
            });
        });
        done
    }

    fn open_about(&mut self) {
        let status = self.worker.status();
        self.about_state = Some(AboutState {
            ram: memory::query_system_memory(),
            disk: memory::query_system_drive_space(),
            lifetime_freed_bytes: status.lifetime_freed_bytes,
            lifetime_trim_count: status.lifetime_trim_count,
            copied_until: None,
        });
        self.dialog = Some(Dialog::About);
    }

    fn about_dialog(&mut self, ui: &mut Ui, p: &Palette, t: &Strings, ctx: &egui::Context) -> bool {
        let dialog_w = 430.0;
        ui.set_width(dialog_w);

        let arch_label = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "ARM64",
            "x86" => "x86",
            other => other,
        };

        // 1. Identity Header Card with thin terracotta left accent bar
        let header_resp = Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_PANEL))
            .inner_margin(Margin {
                left: 15,
                right: 14,
                top: 12,
                bottom: 12,
            })
            .show(ui, |ui| {
                ui.set_width(dialog_w - 29.0);
                ui.horizontal(|ui| {
                    let (logo_rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                    theme::paint_logo(ui, logo_rect);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new("TrimRAM")
                                    .font(theme::semibold(17.0))
                                    .color(p.text),
                            );
                            about_pill(ui, p, &format!("v{APP_VERSION}"), true);
                            about_pill(ui, p, arch_label, false);
                        });
                        ui.label(
                            RichText::new("Built with Rust  ·  Native Win32  ·  egui")
                                .size(11.5)
                                .color(p.text_secondary),
                        );
                        ui.label(
                            RichText::new("© 2026 kangwara  ·  MIT License")
                                .size(11.5)
                                .color(p.text_secondary),
                        );
                    });
                });
            });
        // Paint 3px terracotta vertical accent bar along the left edge of the identity card
        let hr = header_resp.response.rect;
        let accent_bar = egui::Rect::from_min_max(
            pos2(hr.left(), hr.top() + 1.0),
            pos2(hr.left() + 3.0, hr.bottom() - 1.0),
        );
        ui.painter()
            .rect_filled(accent_bar, CornerRadius::same(2), p.accent);

        ui.add_space(10.0);

        // 2. Quick Links (2x2 clean grid)
        let tile_gap = 8.0;
        let tile_w = (dialog_w - tile_gap) * 0.5;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = tile_gap;
            if about_link_tile(ui, p, tile_w, t.about_repository, "github.com/kangwara/TrimRAM")
                .clicked()
            {
                update::open_url_safe(update::REPO_URL);
            }
            if about_link_tile(ui, p, tile_w, t.about_releases, t.about_check_releases).clicked() {
                update::open_url_safe(update::RELEASES_URL);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = tile_gap;
            if about_link_tile(
                ui,
                p,
                tile_w,
                t.about_report_issue,
                "github.com/kangwara/TrimRAM/issues",
            )
            .clicked()
            {
                update::open_url_safe(update::ISSUES_URL);
            }
            if about_link_tile(ui, p, tile_w, t.about_config_folder, t.about_open_folder).clicked()
            {
                open_config_folder();
            }
        });

        ui.add_space(10.0);

        // 3. System Snapshot Card (read once when dialog opened)
        let (ram_opt, disk_opt, lifetime_bytes, lifetime_count, copied_active) =
            if let Some(st) = &self.about_state {
                let is_copied = st
                    .copied_until
                    .is_some_and(|until| Instant::now() < until);
                (
                    st.ram,
                    st.disk.clone(),
                    st.lifetime_freed_bytes,
                    st.lifetime_trim_count,
                    is_copied,
                )
            } else {
                (None, None, 0, 0, false)
            };
        if copied_active {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_PANEL))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(dialog_w - 24.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(
                    RichText::new(t.about_system_snapshot)
                        .font(theme::semibold(12.0))
                        .color(p.text),
                );

                if let Some(ram) = ram_opt {
                    about_storage_bar(
                        ui,
                        p,
                        t.about_system_memory,
                        ram.avail_bytes,
                        ram.total_bytes,
                        t.about_free_of,
                    );
                }
                if let Some(disk) = &disk_opt {
                    let drive_lbl = format!("{} ({})", t.about_system_drive, disk.drive_label);
                    about_storage_bar(
                        ui,
                        p,
                        &drive_lbl,
                        disk.free_bytes,
                        disk.total_bytes,
                        t.about_free_of,
                    );
                }

                ui.add_space(2.0);
                let (sep_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(sep_rect, 0.0, p.separator);

                let lifetime_mb = lifetime_bytes as f64 / (1024.0 * 1024.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.about_all_time_freed))
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("{} ({}x)", format_mb(lifetime_mb), lifetime_count))
                            .font(FontId::monospace(11.5))
                            .color(p.metric_current),
                    );
                });
            });

        ui.add_space(10.0);

        // 4. Credits (compact, no scrollbar)
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(t.about_created_by).size(12.0).color(p.text));
        ui.add(
            Label::new(
                RichText::new(format!(
                    "{}: Rust, windows-rs, eframe/egui, tray-icon, rfd, serde.",
                    t.about_stack_prefix
                ))
                .size(11.5)
                .color(p.text_secondary),
            )
            .wrap(),
        );

        ui.add_space(14.0);

        // 5. Footer Bar (Copy info + Close)
        let mut done = false;
        ui.horizontal(|ui| {
            let copy_lbl = if copied_active {
                RichText::new(t.about_copied).color(p.metric_current)
            } else {
                RichText::new(t.about_copy_info).color(p.text)
            };
            if ui
                .add(Button::new(copy_lbl).min_size(vec2(92.0, 28.0)))
                .clicked()
            {
                let mut lines = vec![format!("TrimRAM v{APP_VERSION} ({arch_label})")];
                if let Some(ram) = ram_opt {
                    let free_gb = ram.avail_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let total_gb = ram.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let free_pct = ((ram.avail_bytes as f64 / ram.total_bytes.max(1) as f64)
                        * 100.0)
                        .round() as u32;
                    lines.push(format!(
                        "RAM: {free_gb:.1} GB free of {total_gb:.1} GB ({free_pct}%)"
                    ));
                }
                if let Some(disk) = &disk_opt {
                    let free_gb = disk.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let total_gb = disk.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let free_pct = ((disk.free_bytes as f64 / disk.total_bytes.max(1) as f64)
                        * 100.0)
                        .round() as u32;
                    lines.push(format!(
                        "Disk ({}): {free_gb:.1} GB free of {total_gb:.1} GB ({free_pct}%)",
                        disk.drive_label
                    ));
                }
                let lifetime_mb = lifetime_bytes as f64 / (1024.0 * 1024.0);
                lines.push(format!(
                    "All-time freed: {} ({}x)",
                    format_mb(lifetime_mb),
                    lifetime_count
                ));
                lines.push(format!("Repository: {}", update::REPO_URL));
                ctx.copy_text(lines.join("\n"));
                if let Some(st) = &mut self.about_state {
                    st.copied_until = Some(Instant::now() + Duration::from_millis(1500));
                }
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = primary_button(ui, p, t.btn_close, true).clicked();
            });
        });
        done
    }
}

impl eframe::App for TrimRamApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let active_theme = self
            .prefs_draft
            .as_ref()
            .map(|d| d.theme)
            .unwrap_or(self.prefs.theme);
        let p = Palette::for_mode(active_theme);
        let t = i18n::strings(&self.saved_config.language);

        self.handle_shortcuts(&ctx);
        self.handle_tray_actions(&ctx);
        if self.single_instance.take_show_request() {
            self.show_main_window(&ctx);
        }
        self.handle_close_request(&ctx);

        self.flush_lifetime_stats(false);

        let status = self.worker.status();
        let stats = self.sampler.stats();
        if stats.target_mb > self.peak_mb {
            self.peak_mb = stats.target_mb;
        }
        if stats.extended_mb > self.extended_peak_mb {
            self.extended_peak_mb = stats.extended_mb;
        }

        egui::Panel::top("menu_bar")
            .frame(Frame::NONE.fill(p.window_bg).inner_margin(Margin::symmetric(6, 2)))
            .show(ui, |ui| self.menu_bar(ui, &ctx, &p, t));

        egui::Panel::bottom("status_bar")
            .frame(
                Frame::NONE
                    .fill(p.status_bar)
                    .inner_margin(Margin::symmetric(CARD_PADDING_X, 4)),
            )
            .show(ui, |ui| self.status_bar(ui, &p, t, &status));

        egui::Panel::bottom("footer")
            .frame(Frame::NONE.fill(p.window_bg).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| self.footer(ui, &p, t));

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(p.window_bg).inner_margin(Margin {
                left: 12,
                right: 12,
                top: 8,
                bottom: 0,
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.header(
                            ui,
                            &p,
                            t,
                            status.fullscreen_paused,
                            status.battery_paused,
                            status.foreground_skipped,
                        );
                        ui.add_space(10.0);
                        section(ui, &p, t.section_target, |ui| {
                            self.target_section(ui, &p, t, &status, &stats);
                        });
                        ui.add_space(10.0);
                        section(ui, &p, t.section_rules, |ui| {
                            self.rules_section(ui, &p, t);
                        });
                    });
            });

        let viewport_w = ui.max_rect().width();
        self.show_dialog(&ctx, &p, t, viewport_w);

        match self.toast.show_ui(&ctx, active_theme) {
            ToastAction::ShowWindow => self.show_main_window(&ctx),
            ToastAction::Quit => self.request_exit(&ctx),
            ToastAction::None => {}
        }
    }
}

impl Drop for TrimRamApp {
    fn drop(&mut self) {
        self.flush_lifetime_stats(true);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimPreset {
    Gentle,
    Balanced,
    Aggressive,
}

impl TrimPreset {
    const fn values(self) -> (u64, u64) {
        match self {
            Self::Gentle => (30_000, 500),
            Self::Balanced => (3_000, 200),
            Self::Aggressive => (1_000, 80),
        }
    }
}

fn detect_preset(interval_ms: u64, enable_threshold: bool, threshold_mb: u64) -> Option<TrimPreset> {
    if !enable_threshold {
        return None;
    }
    match (interval_ms, threshold_mb) {
        (30_000, 500) => Some(TrimPreset::Gentle),
        (3_000, 200) => Some(TrimPreset::Balanced),
        (1_000, 80) => Some(TrimPreset::Aggressive),
        _ => None,
    }
}

fn preset_pill(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> Response {
    let font = if selected {
        theme::semibold(12.0)
    } else {
        FontId::proportional(12.0)
    };
    let text_color = if selected { p.on_accent } else { p.text_secondary };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let size = vec2((galley.size().x + 18.0).max(66.0), 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(RADIUS_CONTROL);
        if selected {
            let fill = if resp.hovered() {
                p.accent_hover
            } else {
                p.accent
            };
            painter.rect_filled(rect, radius, fill);
        } else {
            let fill = if resp.hovered() {
                p.control_hover
            } else {
                p.surface_alt
            };
            painter.rect_filled(rect, radius, fill);
            painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);
        }
        painter.galley(rect.center() - galley.size() / 2.0, galley, text_color);
    }
    resp
}

fn paint_mini_sparkline(
    painter: &egui::Painter,
    rect: egui::Rect,
    p: &Palette,
    history: &std::collections::VecDeque<f32>,
) {
    let radius = CornerRadius::same(3);
    painter.rect_filled(rect, radius, p.surface_alt);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.separator), StrokeKind::Inside);

    if history.len() < 2 {
        return;
    }

    let inner = rect.shrink2(vec2(3.0, 2.5));
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &v in history {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    let raw_span = (max_v - min_v).max(1.0);
    // Add 10% headroom & floor padding so the curve stays cleanly inside the box.
    let lo = (min_v - raw_span * 0.1).max(0.0);
    let hi = max_v + raw_span * 0.1;
    let span = (hi - lo).max(1.0);

    let n = history.len();
    let step_x = inner.width() / (n - 1) as f32;
    let base_y = inner.bottom();

    let mut points = Vec::with_capacity(n);
    for (i, &v) in history.iter().enumerate() {
        let x = inner.left() + i as f32 * step_x;
        let norm = ((v - lo) / span).clamp(0.0, 1.0);
        let y = (base_y - norm * inner.height()).clamp(inner.top(), base_y);
        points.push(pos2(x, y));
    }

    // 1. Area fill using a seamless Mesh (no vertical quad seams, no bottom return stroke).
    let fill_color = Color32::from_rgba_unmultiplied(
        p.metric_current.r(),
        p.metric_current.g(),
        p.metric_current.b(),
        28,
    );
    let mut mesh = egui::Mesh::default();
    for pair in points.windows(2) {
        let base_idx = mesh.vertices.len() as u32;
        mesh.colored_vertex(pair[0], fill_color);
        mesh.colored_vertex(pair[1], fill_color);
        mesh.colored_vertex(pos2(pair[1].x, base_y), fill_color);
        mesh.colored_vertex(pos2(pair[0].x, base_y), fill_color);
        mesh.add_triangle(base_idx, base_idx + 1, base_idx + 2);
        mesh.add_triangle(base_idx, base_idx + 2, base_idx + 3);
    }
    painter.add(Shape::mesh(mesh));

    // 2. Open curve stroke on top (strictly left-to-right, never closed back along the bottom).
    painter.add(Shape::line(points, Stroke::new(1.5, p.metric_current)));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrefsDialogAction {
    None,
    Save,
    Cancel,
    ExportBackup,
    ImportBackup,
}

fn sidebar_nav_item(
    ui: &mut Ui,
    p: &Palette,
    icon_id: Option<egui::TextureId>,
    label: &str,
    active: bool,
) -> Response {
    let size = vec2(ui.available_width(), 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(RADIUS_CONTROL);
        if active {
            painter.rect_filled(rect, radius, p.selection);
            let indicator = egui::Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.center().y - 7.0),
                vec2(3.0, 14.0),
            );
            painter.rect_filled(indicator, CornerRadius::same(2), p.accent);
        } else if response.hovered() {
            painter.rect_filled(rect, radius, p.control_hover);
        }

        let (font, color, icon_tint) = if active {
            (theme::semibold(13.0), p.text, p.accent)
        } else if response.hovered() {
            (FontId::proportional(13.0), p.text, p.text_secondary)
        } else {
            (FontId::proportional(13.0), p.text_secondary, p.text_secondary)
        };
        let text_left = if let Some(tid) = icon_id {
            let icon_rect = egui::Rect::from_center_size(
                pos2(rect.left() + 17.0, rect.center().y),
                vec2(15.0, 15.0),
            );
            let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(tid, icon_rect, uv, icon_tint);
            rect.left() + 31.0
        } else {
            rect.left() + 12.0
        };
        painter.text(
            pos2(text_left, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            color,
        );
    }
    response
}

fn prefs_card(ui: &mut Ui, p: &Palette, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    let card_w = ui.available_width();
    let inner_w = (card_w - 24.0).max(80.0);
    ui.label(
        RichText::new(title)
            .font(theme::semibold(12.5))
            .color(p.text),
    );
    Frame::NONE
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS_PANEL))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            add_contents(ui);
        });
}

fn prefs_tab_general(
    ui: &mut Ui,
    p: &Palette,
    t: &Strings,
    ctx: &egui::Context,
    icons: &IconCache,
    draft: &mut PreferencesDraft,
    tray_available: bool,
) -> PrefsDialogAction {
    let mut action = PrefsDialogAction::None;

    prefs_card(ui, p, t.prefs_notifications, |ui| {
        checkbox(
            ui,
            p,
            &mut draft.show_tray_notifications,
            t.prefs_show_tray_notifications,
        );
    });

    ui.add_space(6.0);

    prefs_card(ui, p, t.prefs_window_theme, |ui| {
        ui.label(RichText::new(t.prefs_theme).size(12.0).color(p.text_secondary));
        if segmented(
            ui,
            p,
            &mut draft.theme,
            &[
                (ThemeMode::Light, t.theme_light),
                (ThemeMode::Dark, t.theme_dark),
            ],
        ) {
            theme::apply(ctx, draft.theme);
        }

        ui.add_space(4.0);
        ui.add_enabled_ui(tray_available, |ui| {
            checkbox(
                ui,
                p,
                &mut draft.minimize_to_tray,
                t.prefs_minimize_to_tray,
            );
            checkbox(
                ui,
                p,
                &mut draft.start_minimized,
                t.prefs_start_minimized,
            );
        });
        ui.indent("prefs_tray_quit_note", |ui| {
            let note = if tray_available {
                t.prefs_tray_quit_note
            } else {
                t.prefs_tray_unavailable
            };
            ui.add(
                Label::new(RichText::new(note).size(11.5).color(p.text_secondary)).wrap(),
            );
        });
    });

    ui.add_space(6.0);

    prefs_card(ui, p, t.prefs_backup_title, |ui| {
        ui.horizontal(|ui| {
            if ui
                .add(
                    icons
                        .button(UiIcon::Download, t.btn_export, 14.0, p.text_secondary)
                        .min_size(vec2(102.0, 28.0)),
                )
                .clicked()
            {
                action = PrefsDialogAction::ExportBackup;
            }
            if ui
                .add(
                    icons
                        .button(UiIcon::Upload, t.btn_import, 14.0, p.text_secondary)
                        .min_size(vec2(102.0, 28.0)),
                )
                .clicked()
            {
                action = PrefsDialogAction::ImportBackup;
            }
        });
        if let Some((msg, is_err)) = &draft.backup_status {
            let color = if *is_err { p.error } else { p.metric_current };
            ui.add(Label::new(RichText::new(msg).size(11.5).color(color)).wrap());
        }
    });

    action
}

fn priority_level_bars(ui: &mut Ui, p: &Palette, priority: ProcessPriority) {
    let level = priority.level();
    let active_color = if priority.is_high_or_above() {
        p.warning
    } else {
        p.accent
    };
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 16.0), Sense::hover());
    let painter = ui.painter();
    let bar_w = 4.0;
    let gap = 2.0;
    for i in 0..6u8 {
        let h = 4.0 + (i as f32) * 2.2;
        let x = rect.left() + (i as f32) * (bar_w + gap);
        let bar = egui::Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + bar_w, rect.bottom()));
        let fill = if i < level { active_color } else { p.track };
        painter.rect_filled(bar, CornerRadius::same(1), fill);
    }
}

fn prefs_tab_performance(ui: &mut Ui, p: &Palette, t: &Strings, draft: &mut PreferencesDraft) {
    prefs_card(ui, p, t.prefs_process_priority, |ui| {
        ui.label(
            RichText::new(t.prefs_set_priority)
                .size(12.0)
                .color(p.text_secondary),
        );
        ui.horizontal(|ui| {
            let chevron = p.text_secondary;
            egui::ComboBox::from_id_salt("prefs_process_priority")
                .width(150.0)
                .selected_text(draft.process_priority.label())
                .icon(move |ui, rect, _visuals, _open| {
                    let c = rect.center();
                    ui.painter().add(Shape::line(
                        vec![
                            pos2(c.x - 4.0, c.y - 2.0),
                            pos2(c.x, c.y + 2.0),
                            pos2(c.x + 4.0, c.y - 2.0),
                        ],
                        Stroke::new(1.25, chevron),
                    ));
                })
                .show_ui(ui, |ui| {
                    for priority in ProcessPriority::ALL {
                        ui.selectable_value(&mut draft.process_priority, priority, priority.label());
                    }
                });
            ui.add_space(4.0);
            priority_level_bars(ui, p, draft.process_priority);
        });

        ui.add_space(2.0);
        checkbox(
            ui,
            p,
            &mut draft.allow_save_above_high,
            t.prefs_allow_above_high,
        );

        if draft.process_priority.is_high_or_above() {
            let warning_text = if draft.allow_save_above_high {
                t.prefs_warn_high_saved
            } else {
                t.prefs_warn_high_unsaved
            };
            ui.add(
                Label::new(
                    RichText::new(warning_text)
                        .size(11.5)
                        .color(p.warning),
                )
                .wrap(),
            );
        }
    });

    ui.add_space(6.0);

    prefs_card(ui, p, t.prefs_memory_behavior, |ui| {
        checkbox(
            ui,
            p,
            &mut draft.reduce_on_low_memory,
            t.prefs_reduce_low_mem,
        );
        checkbox(
            ui,
            p,
            &mut draft.pause_on_fullscreen,
            t.prefs_pause_fullscreen,
        );
        checkbox(
            ui,
            p,
            &mut draft.skip_foreground_app,
            t.prefs_skip_foreground,
        );
    });
}

fn prefs_process_list_card(
    ui: &mut Ui,
    p: &Palette,
    t: &Strings,
    id_salt: &str,
    title: &str,
    hint: &str,
    empty_label: &str,
    input_val: &mut String,
    list: &mut Vec<String>,
    on_add: impl FnOnce(&mut Vec<String>, &mut String),
) {
    prefs_card(ui, p, title, |ui| {
        ui.add(Label::new(RichText::new(hint).size(11.5).color(p.text_secondary)).wrap());

        ui.horizontal(|ui| {
            let input_w = (ui.available_width() - 68.0).max(120.0);
            let input = ui.add(
                TextEdit::singleline(input_val)
                    .hint_text("proc1.exe, proc2.exe")
                    .desired_width(input_w)
                    .margin(Margin::symmetric(8, 5)),
            );
            let submitted = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add(Button::new(t.btn_add).min_size(vec2(60.0, 28.0))).clicked() || submitted {
                on_add(list, input_val);
                input.request_focus();
            }
        });

        let mut remove_idx: Option<usize> = None;
        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(88.0);
                if list.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(empty_label).size(12.0).color(p.text_secondary));
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt(id_salt)
                    .max_height(104.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let total = list.len();
                        for (idx, name) in list.iter().enumerate() {
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), 24.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(name)
                                            .font(FontId::monospace(12.0))
                                            .color(p.text),
                                    );
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new("x")
                                                            .size(12.0)
                                                            .color(p.text_secondary),
                                                    )
                                                    .min_size(vec2(22.0, 20.0)),
                                                )
                                                .on_hover_text(t.btn_remove)
                                                .clicked()
                                            {
                                                remove_idx = Some(idx);
                                            }
                                        },
                                    );
                                },
                            );
                            if idx + 1 < total {
                                let rect = ui.available_rect_before_wrap();
                                ui.painter().hline(
                                    rect.x_range(),
                                    rect.top() - 2.0,
                                    Stroke::new(1.0, p.separator),
                                );
                            }
                        }
                    });
            });

        if let Some(idx) = remove_idx {
            list.remove(idx);
        }
    });
}

fn prefs_tab_processes(ui: &mut Ui, p: &Palette, t: &Strings, draft: &mut PreferencesDraft) {
    prefs_process_list_card(
        ui,
        p,
        t,
        "prefs_extended_list",
        t.prefs_extended_title,
        t.prefs_extended_hint,
        t.prefs_extended_empty,
        &mut draft.process_input,
        &mut draft.extended_processes,
        |list, input| {
            add_unique_processes(list, input);
        },
    );

    ui.add_space(6.0);

    prefs_process_list_card(
        ui,
        p,
        t,
        "prefs_excluded_list",
        t.prefs_excluded_title,
        t.prefs_excluded_hint,
        t.prefs_excluded_empty,
        &mut draft.excluded_input,
        &mut draft.excluded_processes,
        |list, input| {
            add_unique_processes(list, input);
        },
    );
}

fn prefs_tab_language(
    ui: &mut Ui,
    p: &Palette,
    t: &Strings,
    loaded_cjk_group: Option<&'static str>,
    draft: &mut PreferencesDraft,
) {
    prefs_card(ui, p, t.prefs_language_title, |ui| {
        ui.add(
            TextEdit::singleline(&mut draft.language_search)
                .hint_text(t.prefs_search_language)
                .desired_width(ui.available_width())
                .margin(Margin::symmetric(8, 5)),
        );

        let query = draft.language_search.trim().to_ascii_lowercase();
        let filtered: Vec<(&str, &str, &str)> = LANGUAGES
            .iter()
            .copied()
            .filter(|(native, latin, code)| {
                query.is_empty()
                    || native.to_ascii_lowercase().contains(&query)
                    || latin.to_ascii_lowercase().contains(&query)
                    || code.to_ascii_lowercase().contains(&query)
            })
            .collect();

        Frame::NONE
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Table Header
                let (hdr_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                ui.painter().rect_filled(
                    hdr_rect,
                    CornerRadius {
                        nw: RADIUS_CONTROL,
                        ne: RADIUS_CONTROL,
                        sw: 0,
                        se: 0,
                    },
                    p.window_bg,
                );
                ui.painter().hline(
                    hdr_rect.x_range(),
                    hdr_rect.bottom() - 0.5,
                    Stroke::new(1.0, p.border),
                );
                let code_col_x = hdr_rect.right() - 58.0;
                ui.painter().text(
                    pos2(hdr_rect.left() + 10.0, hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    t.col_language,
                    theme::semibold(11.5),
                    p.text_secondary,
                );
                ui.painter().text(
                    pos2(code_col_x, hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    t.col_code,
                    theme::semibold(11.5),
                    p.text_secondary,
                );

                // Scrollable Table Rows
                egui::ScrollArea::vertical()
                    .id_salt("prefs_language_table")
                    .max_height(152.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if filtered.is_empty() {
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(t.prefs_no_matching_lang)
                                        .size(12.0)
                                        .color(p.text_secondary),
                                );
                            });
                            return;
                        }
                        for (idx, (native, latin, code)) in filtered.iter().enumerate() {
                            let selected = draft.language.eq_ignore_ascii_case(code);
                            let (row_rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 26.0),
                                Sense::click(),
                            );
                            if resp.clicked() {
                                draft.language = (*code).to_owned();
                            }
                            if selected {
                                ui.painter()
                                    .rect_filled(row_rect, CornerRadius::ZERO, p.selection);
                            } else if resp.hovered() {
                                ui.painter()
                                    .rect_filled(row_rect, CornerRadius::ZERO, p.control_hover);
                            }

                            // Mini vector flag (18 x 12 px)
                            let flag_rect = egui::Rect::from_center_size(
                                pos2(row_rect.left() + 19.0, row_rect.center().y),
                                vec2(18.0, 12.0),
                            );
                            paint_lang_flag(ui.painter(), flag_rect, code, p.border_strong);

                            let display_name =
                                language_display_name(native, latin, code, loaded_cjk_group);
                            let name_font = if selected {
                                theme::semibold(12.0)
                            } else {
                                FontId::proportional(12.0)
                            };
                            let row_code_x = row_rect.right() - 58.0;
                            let name_clip = egui::Rect::from_min_max(
                                pos2(row_rect.left() + 34.0, row_rect.top()),
                                pos2((row_code_x - 6.0).max(row_rect.left() + 40.0), row_rect.bottom()),
                            );
                            ui.painter().with_clip_rect(name_clip).text(
                                pos2(row_rect.left() + 35.0, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                display_name,
                                name_font,
                                p.text,
                            );
                            ui.painter().text(
                                pos2(row_code_x, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                *code,
                                FontId::monospace(11.5),
                                if selected { p.accent } else { p.text_secondary },
                            );

                            if idx + 1 < filtered.len() {
                                ui.painter().hline(
                                    row_rect.x_range(),
                                    row_rect.bottom() - 0.5,
                                    Stroke::new(1.0, p.separator),
                                );
                            }
                        }
                    });
            });

        let selected_name = LANGUAGES
            .iter()
            .find(|(_, _, code)| code.eq_ignore_ascii_case(&draft.language))
            .map(|(native, latin, code)| {
                language_display_name(native, latin, code, loaded_cjk_group)
            })
            .unwrap_or("Custom");
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (flag_rect, _) = ui.allocate_exact_size(vec2(18.0, 12.0), Sense::hover());
            paint_lang_flag(ui.painter(), flag_rect, &draft.language, p.border_strong);
            ui.add(
                Label::new(
                    RichText::new(format!(
                        "{}: {selected_name} ({})",
                        t.prefs_selected_prefix, draft.language
                    ))
                    .size(12.0)
                    .color(p.text),
                )
                .wrap(),
            );
        });
        ui.add(
            Label::new(
                RichText::new(t.prefs_lang_restart_note)
                    .size(11.5)
                    .color(p.text_secondary),
            )
            .wrap(),
        );
    });
}

/// Paints a crisp 18x12 vector mini flag with 2px rounding and subtle 1px border.
/// Zero texture RAM overhead and sharp at any DPI.
fn paint_lang_flag(painter: &egui::Painter, rect: egui::Rect, code: &str, border: Color32) {
    let rounding = CornerRadius::same(2);
    let inner = rect.shrink(0.5);
    let clip = painter.with_clip_rect(inner);
    let w = inner.width();
    let h = inner.height();
    let x0 = inner.left();
    let y0 = inner.top();
    let x1 = inner.right();
    let y1 = inner.bottom();
    let cx = inner.center().x;
    let cy = inner.center().y;

    let white = Color32::from_rgb(255, 255, 255);
    let red = Color32::from_rgb(206, 17, 38);

    match code {
        "en" => {
            // United Kingdom (simplified Union Jack)
            let blue = Color32::from_rgb(1, 33, 105);
            let uk_red = Color32::from_rgb(200, 16, 46);
            clip.rect_filled(inner, rounding, blue);
            clip.line_segment([pos2(x0, y0), pos2(x1, y1)], Stroke::new(2.4, white));
            clip.line_segment([pos2(x1, y0), pos2(x0, y1)], Stroke::new(2.4, white));
            clip.line_segment([pos2(x0, y0), pos2(x1, y1)], Stroke::new(1.0, uk_red));
            clip.line_segment([pos2(x1, y0), pos2(x0, y1)], Stroke::new(1.0, uk_red));
            clip.line_segment([pos2(x0, cy), pos2(x1, cy)], Stroke::new(3.4, white));
            clip.line_segment([pos2(cx, y0), pos2(cx, y1)], Stroke::new(3.4, white));
            clip.line_segment([pos2(x0, cy), pos2(x1, cy)], Stroke::new(1.8, uk_red));
            clip.line_segment([pos2(cx, y0), pos2(cx, y1)], Stroke::new(1.8, uk_red));
        }
        "id" => {
            // Indonesia: red top, white bottom
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0), pos2(x1, cy)),
                CornerRadius::ZERO,
                red,
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, cy), pos2(x1, y1)),
                CornerRadius::ZERO,
                white,
            );
        }
        "de" => {
            // Germany: black, red, gold
            let h3 = h / 3.0;
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0), pos2(x1, y0 + h3)),
                CornerRadius::ZERO,
                Color32::from_rgb(20, 22, 26),
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0 + h3), pos2(x1, y0 + 2.0 * h3)),
                CornerRadius::ZERO,
                Color32::from_rgb(221, 0, 0),
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0 + 2.0 * h3), pos2(x1, y1)),
                CornerRadius::ZERO,
                Color32::from_rgb(255, 206, 0),
            );
        }
        "es" => {
            // Spain: red, thick yellow, red + small crest dot
            let es_red = Color32::from_rgb(170, 21, 27);
            let es_yellow = Color32::from_rgb(241, 191, 0);
            let band = h * 0.25;
            clip.rect_filled(inner, CornerRadius::ZERO, es_yellow);
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0), pos2(x1, y0 + band)),
                CornerRadius::ZERO,
                es_red,
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y1 - band), pos2(x1, y1)),
                CornerRadius::ZERO,
                es_red,
            );
            clip.rect_filled(
                egui::Rect::from_center_size(pos2(x0 + w * 0.30, cy), vec2(2.2, 2.8)),
                CornerRadius::same(1),
                es_red,
            );
        }
        "fr" => {
            // France: blue, white, red vertical
            let w3 = w / 3.0;
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0, y0), pos2(x0 + w3, y1)),
                CornerRadius::ZERO,
                Color32::from_rgb(0, 35, 149),
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0 + w3, y0), pos2(x0 + 2.0 * w3, y1)),
                CornerRadius::ZERO,
                white,
            );
            clip.rect_filled(
                egui::Rect::from_min_max(pos2(x0 + 2.0 * w3, y0), pos2(x1, y1)),
                CornerRadius::ZERO,
                Color32::from_rgb(237, 41, 57),
            );
        }
        "ja" => {
            // Japan: white with centered crimson circle
            clip.rect_filled(inner, CornerRadius::ZERO, white);
            clip.circle_filled(pos2(cx, cy), 3.1, Color32::from_rgb(188, 0, 45));
        }
        "ko" => {
            // South Korea: white with red-blue Taegeuk center & subtle corner bars
            clip.rect_filled(inner, CornerRadius::ZERO, white);
            let r = 3.0;
            clip.circle_filled(pos2(cx, cy), r, Color32::from_rgb(0, 71, 160));
            // Top half red overlay clipped to upper half of circle
            let top_clip = painter.with_clip_rect(egui::Rect::from_min_max(
                pos2(x0, y0),
                pos2(x1, cy),
            ));
            top_clip.circle_filled(pos2(cx, cy), r, Color32::from_rgb(205, 46, 58));
            let trigram = Color32::from_rgb(45, 50, 58);
            clip.line_segment(
                [pos2(x0 + 2.2, y0 + 3.2), pos2(x0 + 4.4, y0 + 1.8)],
                Stroke::new(0.9, trigram),
            );
            clip.line_segment(
                [pos2(x1 - 4.4, y0 + 1.8), pos2(x1 - 2.2, y0 + 3.2)],
                Stroke::new(0.9, trigram),
            );
            clip.line_segment(
                [pos2(x0 + 2.2, y1 - 3.2), pos2(x0 + 4.4, y1 - 1.8)],
                Stroke::new(0.9, trigram),
            );
            clip.line_segment(
                [pos2(x1 - 4.4, y1 - 1.8), pos2(x1 - 2.2, y1 - 3.2)],
                Stroke::new(0.9, trigram),
            );
        }
        "pt-BR" => {
            // Brazil: green, yellow diamond, blue circle
            clip.rect_filled(inner, CornerRadius::ZERO, Color32::from_rgb(0, 156, 59));
            let diamond = vec![
                pos2(cx, y0 + 1.6),
                pos2(x1 - 2.2, cy),
                pos2(cx, y1 - 1.6),
                pos2(x0 + 2.2, cy),
            ];
            clip.add(Shape::convex_polygon(
                diamond,
                Color32::from_rgb(255, 223, 0),
                Stroke::NONE,
            ));
            clip.circle_filled(pos2(cx, cy), 2.3, Color32::from_rgb(0, 39, 118));
            clip.line_segment(
                [pos2(cx - 2.1, cy - 0.2), pos2(cx + 2.1, cy + 0.3)],
                Stroke::new(0.6, white),
            );
        }
        "zh-CN" => {
            // China: red with small yellow star accents
            let gold = Color32::from_rgb(255, 222, 0);
            clip.rect_filled(inner, CornerRadius::ZERO, Color32::from_rgb(222, 41, 16));
            clip.circle_filled(pos2(x0 + 4.2, y0 + 3.8), 1.5, gold);
            clip.circle_filled(pos2(x0 + 6.8, y0 + 2.0), 0.6, gold);
            clip.circle_filled(pos2(x0 + 7.6, y0 + 3.4), 0.6, gold);
            clip.circle_filled(pos2(x0 + 7.4, y0 + 5.0), 0.6, gold);
            clip.circle_filled(pos2(x0 + 6.4, y0 + 6.2), 0.6, gold);
        }
        "zh-TW" => {
            // Taiwan: red with blue canton top-left + white sun dot
            clip.rect_filled(inner, CornerRadius::ZERO, Color32::from_rgb(254, 0, 0));
            let canton = egui::Rect::from_min_max(pos2(x0, y0), pos2(cx, cy + 0.5));
            clip.rect_filled(canton, CornerRadius::ZERO, Color32::from_rgb(0, 0, 149));
            clip.circle_filled(canton.center(), 1.6, white);
        }
        _ => {
            clip.rect_filled(inner, CornerRadius::ZERO, Color32::from_rgb(120, 128, 138));
        }
    }

    painter.rect_stroke(rect, rounding, Stroke::new(1.0, border), StrokeKind::Inside);
}

// ---------------------------------------------------------------------------
// Widgets & layout helpers
// ---------------------------------------------------------------------------

fn section(ui: &mut Ui, p: &Palette, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    ui.label(RichText::new(title).font(theme::semibold(12.5)).color(p.text));
    Frame::NONE
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS_PANEL))
        .inner_margin(Margin::symmetric(CARD_PADDING_X, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

/// Full-bleed 1px divider inside a card.
fn card_divider(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    let pad = f32::from(CARD_PADDING_X);
    ui.painter().hline(
        (rect.left() - pad)..=(rect.right() + pad),
        rect.center().y,
        Stroke::new(1.0, p.separator),
    );
}

fn rule_row(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_height(ROW_HEIGHT);
            add_contents(ui);
        },
    );
}

fn caption(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(p.text_secondary));
}

fn metric_placeholder(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(p.text_secondary));
}

fn dialog_title(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(theme::semibold(15.0)).color(p.text));
}

fn stat_cell(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    divider: bool,
    add_contents: impl FnOnce(&mut Ui),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, STAT_HEIGHT), Sense::hover());
    if divider {
        ui.painter().vline(
            rect.left(),
            (rect.top() + 6.0)..=(rect.bottom() - 6.0),
            Stroke::new(1.0, p.separator),
        );
    }
    let inner = egui::Rect::from_min_max(
        pos2(rect.left() + if divider { 12.0 } else { 0.0 }, rect.top() + 4.0),
        pos2(rect.right() - 8.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    child.spacing_mut().item_spacing.y = 3.0;
    add_contents(&mut child);
    response
}

fn usage_bar(ui: &mut Ui, p: &Palette, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), p.track);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let filled = egui::Rect::from_min_size(rect.min, vec2(rect.width() * fraction, rect.height()));
        painter.rect_filled(filled, CornerRadius::same(2), p.metric_current);
    }
}

fn value_combo(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    value: &mut u64,
    options: &[u64],
    label: fn(u64) -> String,
) {
    let chevron = p.text_secondary;
    egui::ComboBox::from_id_salt(id)
        .width(112.0)
        .height(200.0)
        .selected_text(label(*value))
        .icon(move |ui, rect, _visuals, _open| {
            let c = rect.center();
            ui.painter().add(Shape::line(
                vec![pos2(c.x - 4.0, c.y - 2.0), pos2(c.x, c.y + 2.0), pos2(c.x + 4.0, c.y - 2.0)],
                Stroke::new(1.25, chevron),
            ));
        })
        .show_ui(ui, |ui| {
            for &option in options {
                ui.selectable_value(value, option, label(option));
            }
        });
}

/// Windows 11 style checkbox: accent fill when checked, neutral outline otherwise.
/// Automatically wraps long labels within the available width so cards never overflow.
fn checkbox(ui: &mut Ui, p: &Palette, checked: &mut bool, label: &str) -> Response {
    const BOX: f32 = 16.0;
    const GAP: f32 = 8.0;
    let max_text_w = (ui.available_width() - BOX - GAP).max(40.0);
    let galley = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(13.0),
        p.text,
        max_text_w,
    );
    let height = galley.size().y.max(24.0);
    let size = vec2(BOX + GAP + galley.size().x, height);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let box_y = if height > 26.0 {
            rect.top() + 2.0
        } else {
            rect.center().y - BOX / 2.0
        };
        let box_rect = egui::Rect::from_min_size(pos2(rect.left(), box_y), Vec2::splat(BOX));
        let radius = CornerRadius::same(3);
        if *checked {
            let fill = if response.is_pointer_button_down_on() {
                p.accent_pressed
            } else if response.hovered() {
                p.accent_hover
            } else {
                p.accent
            };
            painter.rect_filled(box_rect, radius, fill);
            let c = box_rect.center();
            painter.add(Shape::line(
                vec![
                    pos2(c.x - 4.0, c.y + 0.3),
                    pos2(c.x - 1.3, c.y + 3.0),
                    pos2(c.x + 4.0, c.y - 3.0),
                ],
                Stroke::new(1.6, p.on_accent),
            ));
        } else {
            let border = if response.hovered() {
                p.text_secondary
            } else {
                p.border_strong
            };
            painter.rect_filled(box_rect, radius, p.surface);
            painter.rect_stroke(box_rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
        }
        let text_pos = pos2(
            box_rect.right() + GAP,
            rect.top() + (height - galley.size().y) / 2.0,
        );
        painter.galley(text_pos, galley, p.text);
    }
    response
}

/// Accent-filled primary button with hover / pressed / disabled states.
fn primary_button(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(13.0), p.on_accent);
    let size = vec2((galley.size().x + 32.0).max(80.0), 28.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let fill = if !enabled {
            p.accent.gamma_multiply(0.4)
        } else if response.is_pointer_button_down_on() {
            p.accent_pressed
        } else if response.hovered() {
            p.accent_hover
        } else {
            p.accent
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(RADIUS_CONTROL), fill);
        let text_color = if enabled {
            p.on_accent
        } else {
            p.on_accent.gamma_multiply(0.8)
        };
        painter.galley(rect.center() - galley.size() / 2.0, galley, text_color);
    }
    response
}

/// Compact Active / Paused toggle with a status dot.
fn status_toggle(ui: &mut Ui, p: &Palette, active: bool, label: &str) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(13.0), p.text);
    let size = vec2(10.0 + 8.0 + 7.0 + galley.size().x + 12.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if response.is_pointer_button_down_on() {
            p.control_pressed
        } else if response.hovered() {
            p.control_hover
        } else {
            p.control_bg
        };
        let radius = CornerRadius::same(RADIUS_CONTROL);
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
        let dot = pos2(rect.left() + 14.0, rect.center().y);
        if active {
            painter.circle_filled(dot, 4.0, p.accent);
        } else {
            painter.circle_stroke(dot, 3.5, Stroke::new(1.5, p.text_secondary));
        }
        painter.galley(
            pos2(rect.left() + 25.0, rect.center().y - galley.size().y / 2.0),
            galley,
            p.text,
        );
    }
    response
}

/// Compact chevron button placed next to Browse... to open Quick-Pick Target.
fn quick_pick_chevron_button(ui: &mut Ui, p: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if response.is_pointer_button_down_on() {
            p.control_pressed
        } else if response.hovered() {
            p.control_hover
        } else {
            p.control_bg
        };
        let radius = CornerRadius::same(RADIUS_CONTROL);
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
        let c = rect.center();
        painter.add(Shape::line(
            vec![
                pos2(c.x - 4.0, c.y - 1.5),
                pos2(c.x, c.y + 2.5),
                pos2(c.x + 4.0, c.y - 1.5),
            ],
            Stroke::new(1.3, p.text_secondary),
        ));
    }
    response
}

/// Full-width segmented selector used for Quick-Pick tabs.
fn segmented_wide<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    value: &mut T,
    options: &[(T, &str)],
    total_w: f32,
) -> bool {
    const HEIGHT: f32 = 30.0;
    let seg_w = total_w / options.len().max(1) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, HEIGHT), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(RADIUS_CONTROL), p.track);

    let mut changed = false;
    for (i, (option, label)) in options.iter().enumerate() {
        let segment = egui::Rect::from_min_size(
            pos2(rect.left() + i as f32 * seg_w, rect.top()),
            vec2(seg_w, HEIGHT),
        )
        .shrink(3.0);
        let response = ui.interact(segment, ui.scope_id().with(("seg_wide", i)), Sense::click());
        let selected = *value == *option;
        if selected {
            painter.rect_filled(segment, CornerRadius::same(3), p.segment_selected);
            painter.rect_stroke(
                segment,
                CornerRadius::same(3),
                Stroke::new(1.0, p.border),
                StrokeKind::Inside,
            );
        } else if response.hovered() {
            painter.rect_filled(segment, CornerRadius::same(3), p.control_hover);
        }
        let (font, color) = if selected {
            (theme::semibold(12.5), p.text)
        } else {
            (FontId::proportional(12.5), p.text_secondary)
        };
        painter.text(segment.center(), Align2::CENTER_CENTER, *label, font, color);
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    changed
}

/// Segmented selector (used for the Light / Dark theme choice).
fn segmented<T: PartialEq + Copy>(ui: &mut Ui, p: &Palette, value: &mut T, options: &[(T, &str)]) -> bool {
    const SEGMENT_W: f32 = 100.0;
    const HEIGHT: f32 = 30.0;
    let (rect, _) = ui.allocate_exact_size(
        vec2(SEGMENT_W * options.len() as f32, HEIGHT),
        Sense::hover(),
    );
    let painter = ui.painter().clone();
    let radius = CornerRadius::same(RADIUS_CONTROL);
    painter.rect_filled(rect, radius, p.track);

    let mut changed = false;
    for (i, (option, label)) in options.iter().enumerate() {
        let segment = egui::Rect::from_min_size(
            pos2(rect.left() + i as f32 * SEGMENT_W, rect.top()),
            vec2(SEGMENT_W, HEIGHT),
        )
        .shrink(3.0);
        let response = ui.interact(segment, ui.scope_id().with(("segment", i)), Sense::click());
        let selected = *value == *option;
        if selected {
            painter.rect_filled(segment, CornerRadius::same(3), p.segment_selected);
            painter.rect_stroke(segment, CornerRadius::same(3), Stroke::new(1.0, p.border), StrokeKind::Inside);
        } else if response.hovered() {
            painter.rect_filled(segment, CornerRadius::same(3), p.control_hover);
        }
        let (font, color) = if selected {
            (theme::semibold(13.0), p.text)
        } else {
            (FontId::proportional(13.0), p.text_secondary)
        };
        painter.text(segment.center(), Align2::CENTER_CENTER, *label, font, color);
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    changed
}

/// Shortens `text` in the middle (keeping more of the file name) to fit `max_width`.
fn truncate_middle(ui: &Ui, text: &str, font: &FontId, max_width: f32) -> String {
    let measure = |s: String| {
        ui.painter()
            .layout_no_wrap(s, font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if measure(text.to_owned()) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let build = |keep: usize| {
        let front = keep * 2 / 5;
        let back = keep - front;
        let mut s: String = chars[..front].iter().collect();
        s.push('\u{2026}');
        s.extend(&chars[chars.len() - back..]);
        s
    };
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(build(mid)) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    build(lo)
}

fn format_mb(mb: f64) -> String {
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    }
}

fn format_interval(ms: u64, t: &Strings) -> String {
    if ms >= 3_600_000 {
        if ms % 3_600_000 == 0 {
            format!("{}{}", ms / 3_600_000, t.unit_hour)
        } else {
            format!("{:.1}{}", ms as f64 / 3_600_000.0, t.unit_hour)
        }
    } else if ms >= 60_000 {
        if ms % 60_000 == 0 {
            format!("{}{}", ms / 60_000, t.unit_min)
        } else {
            format!("{:.1}{}", ms as f64 / 60_000.0, t.unit_min)
        }
    } else if ms >= 1_000 {
        if ms % 1_000 == 0 {
            format!("{}{}", ms / 1_000, t.unit_sec)
        } else {
            format!("{:.1}{}", ms as f64 / 1_000.0, t.unit_sec)
        }
    } else {
        format!("{ms} ms")
    }
}

fn about_pill(ui: &mut Ui, p: &Palette, text: &str, accented: bool) {
    let (fill, stroke, text_col) = if accented {
        (p.selection, p.accent, p.text)
    } else {
        (p.surface, p.border, p.text_secondary)
    };
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(FontId::monospace(10.5))
                    .color(text_col),
            );
        });
}

fn about_link_tile(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    title: &str,
    subtitle: &str,
) -> Response {
    let height = 44.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let fill = if response.is_pointer_button_down_on() {
            p.control_pressed
        } else if response.hovered() {
            p.control_hover
        } else {
            p.surface_alt
        };
        let border = if response.hovered() {
            p.border_strong
        } else {
            p.border
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        let clip = painter.with_clip_rect(rect.shrink2(vec2(10.0, 4.0)));
        clip.text(
            pos2(rect.left() + 10.0, rect.top() + 14.0),
            Align2::LEFT_CENTER,
            title,
            theme::semibold(11.0),
            p.text_secondary,
        );
        clip.text(
            pos2(rect.left() + 10.0, rect.top() + 30.0),
            Align2::LEFT_CENTER,
            subtitle,
            FontId::proportional(11.5),
            p.accent,
        );
    }
    response
}

fn about_storage_bar(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    free_bytes: u64,
    total_bytes: u64,
    free_of_word: &str,
) {
    let total = total_bytes.max(1);
    let free_gb = free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let total_gb = total as f64 / (1024.0 * 1024.0 * 1024.0);
    let free_ratio = (free_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32;
    let free_pct = (free_ratio * 100.0).round() as u32;
    let stats_text = format!("{free_gb:.1} GB {free_of_word} {total_gb:.1} GB · {free_pct}%");

    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(stats_text)
                    .font(FontId::monospace(11.0))
                    .color(p.text_secondary),
            );
        });
    });

    let (bar_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(bar_rect, radius, p.track);
    let fill_w = (bar_rect.width() * free_ratio).clamp(0.0, bar_rect.width());
    if fill_w > 0.5 {
        let bar_color = if free_pct < 15 {
            p.error
        } else if free_pct <= 30 {
            p.warning
        } else {
            p.metric_current
        };
        let fill_rect = egui::Rect::from_min_size(bar_rect.min, vec2(fill_w, bar_rect.height()));
        ui.painter().rect_filled(fill_rect, radius, bar_color);
    }
}

fn open_config_folder() {
    let config_path = Config::config_path();
    let dir = config_path
        .parent()
        .map(std::path::Path::to_path_buf)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        });
    if let Some(folder) = dir {
        let _ = std::process::Command::new("explorer.exe")
            .arg(folder)
            .spawn();
    }
}
