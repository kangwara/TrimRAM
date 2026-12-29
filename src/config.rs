use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const CONFIG_FILE_NAME: &str = "trimram.json";
pub const MIN_INTERVAL_MS: u64 = 100;
pub const DEFAULT_INTERVAL_MS: u64 = 1000;
pub const DEFAULT_THRESHOLD_MB: u64 = 80;
pub const DEFAULT_SYSTEM_RAM_PCT: u32 = 70;
pub const DEFAULT_LANGUAGE: &str = "en";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPriority {
    Low,
    BelowNormal,
    #[default]
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl ProcessPriority {
    pub const ALL: [Self; 6] = [
        Self::Low,
        Self::BelowNormal,
        Self::Normal,
        Self::AboveNormal,
        Self::High,
        Self::Realtime,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::BelowNormal => "Below Normal",
            Self::Normal => "Normal",
            Self::AboveNormal => "Above Normal",
            Self::High => "High",
            Self::Realtime => "Realtime",
        }
    }

    /// 1..=6 level used by the geometric priority bar indicator.
    pub const fn level(self) -> u8 {
        match self {
            Self::Low => 1,
            Self::BelowNormal => 2,
            Self::Normal => 3,
            Self::AboveNormal => 4,
            Self::High => 5,
            Self::Realtime => 6,
        }
    }

    pub const fn is_high_or_above(self) -> bool {
        matches!(self, Self::High | Self::Realtime)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetProfile {
    pub name: String,
    pub target_exe: String,
    pub interval_ms: u64,
    pub enable_threshold: bool,
    pub threshold_mb: u64,
    pub enabled: bool,
    pub extended_processes: Vec<String>,
    pub excluded_processes: Vec<String>,
}

impl Default for TargetProfile {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            target_exe: String::new(),
            interval_ms: DEFAULT_INTERVAL_MS,
            enable_threshold: true,
            threshold_mb: DEFAULT_THRESHOLD_MB,
            enabled: true,
            extended_processes: Vec::new(),
            excluded_processes: Vec::new(),
        }
    }
}

impl TargetProfile {
    pub fn sanitize(&mut self, fallback_index: usize) {
        self.target_exe = self.target_exe.trim().to_string();
        if self.interval_ms < MIN_INTERVAL_MS {
            self.interval_ms = MIN_INTERVAL_MS;
        }
        if self.threshold_mb == 0 {
            self.threshold_mb = 1;
        }
        self.extended_processes = sanitize_process_list(&self.extended_processes);
        self.excluded_processes = sanitize_process_list(&self.excluded_processes);

        let trimmed_name = self.name.trim().to_string();
        if trimmed_name.is_empty() {
            self.name = derive_profile_name(&self.target_exe, fallback_index);
        } else {
            self.name = trimmed_name;
        }
    }
}

pub fn derive_profile_name(target_exe: &str, index: usize) -> String {
    if let Some(stem) = std::path::Path::new(target_exe.trim())
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match stem.to_ascii_lowercase().as_str() {
            "chrome" => "Google Chrome".to_string(),
            "msedge" => "Microsoft Edge".to_string(),
            "firefox" => "Firefox".to_string(),
            "brave" => "Brave".to_string(),
            "herond" => "Herond Browser".to_string(),
            "opera" => "Opera".to_string(),
            "vivaldi" => "Vivaldi".to_string(),
            "waterfox" => "Waterfox".to_string(),
            "librewolf" => "LibreWolf".to_string(),
            "zen" => "Zen Browser".to_string(),
            _ => {
                let mut chars = stem.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => format!("Profile {}", index + 1),
                }
            }
        };
    }
    if index == 0 {
        "Default".to_string()
    } else {
        format!("Profile {}", index + 1)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub target_exe: String,
    pub interval_ms: u64,
    pub enable_threshold: bool,
    pub threshold_mb: u64,
    pub extended_processes: Vec<String>,
    pub excluded_processes: Vec<String>,
    pub profiles: Vec<TargetProfile>,
    pub active_profile_index: usize,
    pub start_browser_on_launch: bool,
    pub start_with_windows: bool,
    pub show_tray_notifications: bool,
    pub start_minimized: bool,
    pub process_priority: ProcessPriority,
    pub allow_save_above_high: bool,
    pub reduce_on_low_memory: bool,
    pub pause_on_fullscreen: bool,
    pub skip_foreground_app: bool,
    pub enable_system_ram_threshold: bool,
    pub system_ram_threshold_pct: u32,
    pub pause_on_battery: bool,
    pub lifetime_freed_bytes: u64,
    pub lifetime_trim_count: u64,
    pub language: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            target_exe: String::new(),
            interval_ms: DEFAULT_INTERVAL_MS,
            enable_threshold: true,
            threshold_mb: DEFAULT_THRESHOLD_MB,
            extended_processes: Vec::new(),
            excluded_processes: Vec::new(),
            profiles: vec![TargetProfile::default()],
            active_profile_index: 0,
            start_browser_on_launch: false,
            start_with_windows: false,
            show_tray_notifications: true,
            start_minimized: false,
            process_priority: ProcessPriority::Normal,
            allow_save_above_high: false,
            reduce_on_low_memory: false,
            pause_on_fullscreen: true,
            skip_foreground_app: false,
            enable_system_ram_threshold: false,
            system_ram_threshold_pct: DEFAULT_SYSTEM_RAM_PCT,
            pause_on_battery: false,
            lifetime_freed_bytes: 0,
            lifetime_trim_count: 0,
            language: DEFAULT_LANGUAGE.to_string(),
        }
    }
}

impl Config {
    /// Returns the portable config path (`trimram.json`) next to the executable.
    pub fn config_path() -> PathBuf {
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(dir) = exe_path.parent() {
                return dir.join(CONFIG_FILE_NAME);
            }
        }
        PathBuf::from(CONFIG_FILE_NAME)
    }

    /// Normalizes and clamps config values to valid ranges, migrating legacy single-target
    /// configs into `profiles[0]` when `profiles` is empty.
    pub fn sanitize(&mut self) {
        self.target_exe = self.target_exe.trim().to_string();
        if self.interval_ms < MIN_INTERVAL_MS {
            self.interval_ms = MIN_INTERVAL_MS;
        }
        if self.threshold_mb == 0 {
            self.threshold_mb = 1;
        }

        self.extended_processes = sanitize_process_list(&self.extended_processes);
        self.excluded_processes = sanitize_process_list(&self.excluded_processes);

        if self.profiles.is_empty() {
            self.profiles.push(TargetProfile {
                name: derive_profile_name(&self.target_exe, 0),
                target_exe: self.target_exe.clone(),
                interval_ms: self.interval_ms,
                enable_threshold: self.enable_threshold,
                threshold_mb: self.threshold_mb,
                enabled: true,
                extended_processes: self.extended_processes.clone(),
                excluded_processes: self.excluded_processes.clone(),
            });
            self.active_profile_index = 0;
        } else {
            for (idx, prof) in self.profiles.iter_mut().enumerate() {
                prof.sanitize(idx);
            }
            if self.active_profile_index >= self.profiles.len() {
                self.active_profile_index = 0;
            }
            self.sync_top_level_from_active();
        }

        if !self.allow_save_above_high && self.process_priority.is_high_or_above() {
            self.process_priority = ProcessPriority::Normal;
        }
        self.system_ram_threshold_pct = self.system_ram_threshold_pct.clamp(1, 99);
        let lang = self.language.trim();
        self.language = if lang.is_empty() {
            DEFAULT_LANGUAGE.to_string()
        } else {
            lang.to_string()
        };
    }

    pub fn active_profile(&self) -> &TargetProfile {
        let idx = self
            .active_profile_index
            .min(self.profiles.len().saturating_sub(1));
        &self.profiles[idx]
    }

    /// Copies the active profile's fields into the top-level compatibility fields.
    pub fn sync_top_level_from_active(&mut self) {
        if let Some(active) = self.profiles.get(self.active_profile_index).cloned() {
            self.target_exe = active.target_exe;
            self.interval_ms = active.interval_ms;
            self.enable_threshold = active.enable_threshold;
            self.threshold_mb = active.threshold_mb;
            self.extended_processes = active.extended_processes;
            self.excluded_processes = active.excluded_processes;
        }
    }

    /// Writes the top-level compatibility fields back into the active profile.
    pub fn sync_active_from_top_level(&mut self) {
        let idx = self.active_profile_index;
        if let Some(active) = self.profiles.get_mut(idx) {
            let exe_changed = active.target_exe != self.target_exe;
            active.target_exe = self.target_exe.clone();
            active.interval_ms = self.interval_ms;
            active.enable_threshold = self.enable_threshold;
            active.threshold_mb = self.threshold_mb;
            active.extended_processes = self.extended_processes.clone();
            active.excluded_processes = self.excluded_processes.clone();
            if exe_changed && !active.target_exe.trim().is_empty() {
                active.name = derive_profile_name(&active.target_exe, idx);
            }
        }
    }

    pub fn select_profile(&mut self, new_idx: usize) {
        if new_idx >= self.profiles.len() || new_idx == self.active_profile_index {
            return;
        }
        self.sync_active_from_top_level();
        self.active_profile_index = new_idx;
        self.sync_top_level_from_active();
    }

    pub fn add_profile(&mut self) -> usize {
        self.sync_active_from_top_level();
        let new_idx = self.profiles.len();
        self.profiles.push(TargetProfile {
            name: format!("Profile {}", new_idx + 1),
            ..TargetProfile::default()
        });
        self.active_profile_index = new_idx;
        self.sync_top_level_from_active();
        new_idx
    }

    pub fn remove_active_profile(&mut self) -> bool {
        if self.profiles.len() <= 1 {
            return false;
        }
        self.profiles.remove(self.active_profile_index);
        if self.active_profile_index >= self.profiles.len() {
            self.active_profile_index = self.profiles.len() - 1;
        }
        self.sync_top_level_from_active();
        true
    }

    /// Loads `trimram.json` next to the executable.
    /// Returns `(config, optional_warning)` so missing files fall back cleanly to defaults.
    pub fn load() -> (Self, Option<String>) {
        let path = Self::config_path();
        if !path.exists() {
            return (Self::default(), None);
        }

        match fs::read_to_string(&path) {
            Ok(content) => match serde_json::from_str::<Self>(&content) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    (cfg, None)
                }
                Err(err) => (
                    Self::default(),
                    Some(format!(
                        "Gagal membaca {}: {err}. Menggunakan default.",
                        CONFIG_FILE_NAME
                    )),
                ),
            },
            Err(err) => (
                Self::default(),
                Some(format!(
                    "Tidak dapat membuka {}: {err}. Menggunakan default.",
                    CONFIG_FILE_NAME
                )),
            ),
        }
    }

    /// Saves the configuration to `trimram.json` next to the executable.
    pub fn save(&mut self) -> Result<PathBuf, String> {
        self.sync_active_from_top_level();
        self.sanitize();
        let path = Self::config_path();
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Gagal serialisasi konfigurasi: {e}"))?;
        fs::write(&path, json)
            .map_err(|e| format!("Gagal menulis {}: {e}", path.display()))?;
        Ok(path)
    }
}

fn sanitize_process_list(list: &[String]) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::with_capacity(list.len());
    for proc_name in list {
        let trimmed = proc_name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = if trimmed.to_lowercase().ends_with(".exe") {
            trimmed.to_string()
        } else {
            format!("{trimmed}.exe")
        };
        if !cleaned.iter().any(|p| p.eq_ignore_ascii_case(&normalized)) {
            cleaned.push(normalized);
        }
    }
    cleaned
}
