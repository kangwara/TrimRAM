use crate::config::{Config, MIN_INTERVAL_MS, ProcessPriority, TargetProfile};
use eframe::egui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
    HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    QueryFullProcessImageNameW, REALTIME_PRIORITY_CLASS, SetPriorityClass,
};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::PWSTR;

/// Applies the requested Win32 priority class to the current TrimRAM process.
/// Never panics; returns an error message if Windows rejects the change.
pub fn apply_process_priority(priority: ProcessPriority) -> Result<(), String> {
    let class = match priority {
        ProcessPriority::Low => IDLE_PRIORITY_CLASS,
        ProcessPriority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        ProcessPriority::Normal => NORMAL_PRIORITY_CLASS,
        ProcessPriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        ProcessPriority::High => HIGH_PRIORITY_CLASS,
        ProcessPriority::Realtime => REALTIME_PRIORITY_CLASS,
    };

    // SAFETY: `GetCurrentProcess` returns a pseudo-handle to the current process,
    // which is always valid for `SetPriorityClass` without closing.
    unsafe { SetPriorityClass(GetCurrentProcess(), class) }
        .map_err(|e| format!("Failed to set process priority: {e}"))
}

/// Trims TrimRAM's own working set (used when hiding to the system tray to minimize footprint).
pub fn trim_self_working_set() {
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle for `EmptyWorkingSet`.
    let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
}

/// RAII wrapper for a Win32 `HANDLE` that always closes it via `CloseHandle` on drop.
struct SafeHandle(HANDLE);

impl SafeHandle {
    fn from_raw(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for SafeHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid, uniquely-owned Win32 handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

pub const RAM_HISTORY_CAP: usize = 40;
pub const ACTIVITY_LOG_CAP: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimTrigger {
    Auto,
    Manual,
    #[allow(dead_code)]
    Hotkey,
}

#[derive(Debug, Clone)]
pub struct TrimLogEntry {
    pub timestamp: String,
    pub target_name: String,
    pub trigger: TrimTrigger,
    pub before_mb: f64,
    pub after_mb: f64,
    pub freed_mb: f64,
    pub process_count: usize,
}

#[derive(Debug, Clone)]
pub struct ProcessPidEntry {
    pub pid: u32,
    pub name: String,
    pub working_set_mb: f64,
    pub excluded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub process_count: usize,
    pub before_mb: f64,
    pub after_mb: f64,
    pub trimmed_count: usize,
    pub freed_bytes: u64,
    pub pids: Vec<ProcessPidEntry>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemMemoryInfo {
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub avail_bytes: u64,
    pub load_percent: u32,
}

/// Queries live Windows physical RAM statistics via `GlobalMemoryStatusEx`.
pub fn query_system_memory() -> Option<SystemMemoryInfo> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status.dwLength` matches `MEMORYSTATUSEX` size.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() && status.ullTotalPhys > 0 {
        let used_bytes = status.ullTotalPhys.saturating_sub(status.ullAvailPhys);
        Some(SystemMemoryInfo {
            used_bytes,
            total_bytes: status.ullTotalPhys,
            avail_bytes: status.ullAvailPhys,
            load_percent: status.dwMemoryLoad,
        })
    } else {
        None
    }
}

/// Free/total space information for the Windows system drive (e.g. `C:`).
#[derive(Debug, Clone)]
pub struct DiskSpaceInfo {
    pub drive_label: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// Queries free and total bytes of the Windows system drive via `GetDiskFreeSpaceExW`.
/// Returns `None` safely without panicking if the query fails.
pub fn query_system_drive_space() -> Option<DiskSpaceInfo> {
    let drive = std::env::var("SystemDrive")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:".to_owned());
    let drive_label = drive.trim().trim_end_matches('\\').to_owned();
    let root_path = format!("{drive_label}\\");
    let mut wide: Vec<u16> = root_path.encode_utf16().collect();
    wide.push(0);

    let mut free_avail: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_avail),
            Some(&mut total_bytes),
            Some(&mut total_free),
        )
    }
    .is_ok();

    if ok && total_bytes > 0 {
        Some(DiskSpaceInfo {
            drive_label,
            free_bytes: free_avail,
            total_bytes,
        })
    } else {
        None
    }
}

/// Real-time status snapshot shared between the background worker and UI.
#[derive(Debug, Clone)]
pub struct MemoryStatus {
    pub process_count: usize,
    pub total_ram_mb: f64,
    pub last_trim_time: Option<String>,
    pub last_trimmed_count: usize,
    pub last_freed_mb: Option<f64>,
    pub total_freed_bytes: u64,
    pub trim_count: u64,
    pub lifetime_freed_bytes: u64,
    pub lifetime_trim_count: u64,
    pub ram_history: VecDeque<f32>,
    pub activity_log: VecDeque<TrimLogEntry>,
    pub active_pids: Vec<ProcessPidEntry>,
    pub fullscreen_paused: bool,
    pub foreground_skipped: bool,
    pub battery_paused: bool,
    pub waiting_system_ram: bool,
    pub system_mem: SystemMemoryInfo,
}

impl Default for MemoryStatus {
    fn default() -> Self {
        Self {
            process_count: 0,
            total_ram_mb: 0.0,
            last_trim_time: None,
            last_trimmed_count: 0,
            last_freed_mb: None,
            total_freed_bytes: 0,
            trim_count: 0,
            lifetime_freed_bytes: 0,
            lifetime_trim_count: 0,
            ram_history: VecDeque::with_capacity(RAM_HISTORY_CAP),
            activity_log: VecDeque::with_capacity(ACTIVITY_LOG_CAP),
            active_pids: Vec::new(),
            fullscreen_paused: false,
            foreground_skipped: false,
            battery_paused: false,
            waiting_system_ram: false,
            system_mem: SystemMemoryInfo::default(),
        }
    }
}

/// Summary of a running application grouped by executable filename (for Quick-Pick).
#[derive(Debug, Clone)]
pub struct RunningApp {
    pub exe_name: String,
    pub full_path: String,
    pub total_ram_mb: f64,
    pub process_count: usize,
}

/// Returns the lowercased executable filename (e.g. `herond.exe`) of the currently
/// focused foreground window, or `None` if unavailable / Access Denied.
fn foreground_process_name_lower() -> Option<String> {
    // SAFETY: `GetForegroundWindow` returns an `HWND` (or null if no foreground window).
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is non-null and `pid` receives the owning process ID.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }

    // SAFETY: `SafeHandle` guarantees `CloseHandle` is called on drop; `Access Denied` returns `None`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .and_then(SafeHandle::from_raw)?;

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `handle` has `PROCESS_QUERY_LIMITED_INFORMATION` and `buf` has length `len`.
    unsafe {
        QueryFullProcessImageNameW(
            handle.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    if len == 0 {
        return None;
    }

    let full_path = String::from_utf16_lossy(&buf[..len as usize]);
    Path::new(&full_path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

/// Checks whether a profile's target exe or extended processes match `exe_lower`.
fn profile_matches_exe(profile: &TargetProfile, extended_enabled: bool, exe_lower: &str) -> bool {
    if let Some(target_name) = Path::new(profile.target_exe.trim())
        .file_name()
        .and_then(|n| n.to_str())
    {
        if target_name.trim().eq_ignore_ascii_case(exe_lower) {
            return true;
        }
    }
    if extended_enabled {
        return profile
            .extended_processes
            .iter()
            .any(|p| p.trim().eq_ignore_ascii_case(exe_lower));
    }
    false
}

/// Checks whether the machine is currently running on laptop battery power.
/// Desktop PCs without a battery (`BatteryFlag == 128`) or plugged-in systems return `false`.
pub fn is_running_on_battery() -> bool {
    let mut sps = SYSTEM_POWER_STATUS::default();
    // SAFETY: `sps` is a valid mutable `SYSTEM_POWER_STATUS` output struct.
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_ok() {
        sps.ACLineStatus == 0 && (sps.BatteryFlag & 128) == 0 && sps.BatteryFlag != 255
    } else {
        false
    }
}

/// Checks whether a fullscreen game, D3D fullscreen app, or presentation is active.
pub fn is_fullscreen_or_busy() -> bool {
    // SAFETY: `SHQueryUserNotificationState` takes no pointers and returns a Win32 enum.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => matches!(
            state,
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_BUSY | QUNS_PRESENTATION_MODE
        ),
        Err(_) => false,
    }
}

/// Lists unique running `.exe` applications sorted by highest total working set (MB).
pub fn list_running_apps() -> Vec<RunningApp> {
    let snapshot_raw = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) => h,
        Err(_) => return Vec::new(),
    };
    let Some(snapshot) = SafeHandle::from_raw(snapshot_raw) else {
        return Vec::new();
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut map: HashMap<String, (String, String, u64, usize)> = HashMap::new();
    let mut path_buf = vec![0u16; 1024];

    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) }.is_ok() {
        loop {
            let exe_name = exe_name_from_wide(&entry.szExeFile);
            let exe_lower = exe_name.to_ascii_lowercase();
            if exe_lower.ends_with(".exe") && entry.th32ProcessID > 4 {
                if let Some(handle) =
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) }
                        .ok()
                        .and_then(SafeHandle::from_raw)
                {
                    let ws = read_working_set_bytes(&handle).unwrap_or(0) as u64;
                    let mut len = path_buf.len() as u32;
                    let full_path = if unsafe {
                        QueryFullProcessImageNameW(
                            handle.raw(),
                            PROCESS_NAME_WIN32,
                            PWSTR(path_buf.as_mut_ptr()),
                            &mut len,
                        )
                    }
                    .is_ok()
                        && len > 0
                    {
                        String::from_utf16_lossy(&path_buf[..len as usize])
                    } else {
                        String::new()
                    };

                    if !full_path.is_empty() {
                        let rec = map.entry(exe_lower).or_insert_with(|| {
                            (exe_name.clone(), full_path.clone(), 0, 0)
                        });
                        rec.2 = rec.2.saturating_add(ws);
                        rec.3 += 1;
                    }
                }
            }

            if unsafe { Process32NextW(snapshot.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    let mut list: Vec<RunningApp> = map
        .into_values()
        .map(|(exe_name, full_path, total_bytes, process_count)| RunningApp {
            exe_name,
            full_path,
            total_ram_mb: total_bytes as f64 / (1024.0 * 1024.0),
            process_count,
        })
        .collect();
    list.sort_by(|a, b| {
        b.total_ram_mb
            .partial_cmp(&a.total_ram_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    list
}

/// Collects lowercased `.exe` process names from `target_exe` and `extended_processes`.
fn collect_target_names(config: &Config) -> HashSet<String> {
    let mut targets = HashSet::new();

    let target_trimmed = config.target_exe.trim();
    if !target_trimmed.is_empty() {
        if let Some(file_name) = Path::new(target_trimmed).file_name().and_then(|n| n.to_str()) {
            let lower = file_name.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                targets.insert(lower);
            }
        }
    }

    for proc_name in &config.extended_processes {
        let lower = proc_name.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            targets.insert(lower);
        }
    }

    targets
}

/// Extracts a null-terminated UTF-16 string from `PROCESSENTRY32W::szExeFile`.
fn exe_name_from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Collects lowercased `.exe` process names from `excluded_processes`.
fn collect_excluded_names(config: &Config) -> HashSet<String> {
    config
        .excluded_processes
        .iter()
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Finds all `(pid, exe_name, lowercased_exe_name)` tuples whose executable filename matches `targets`.
fn find_matching_pids_with_names(targets: &HashSet<String>) -> Vec<(u32, String, String)> {
    if targets.is_empty() {
        return Vec::new();
    }

    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPPROCESS` returns a snapshot handle.
    let snapshot_raw = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) => h,
        Err(_) => return Vec::new(),
    };

    let Some(snapshot) = SafeHandle::from_raw(snapshot_raw) else {
        return Vec::new();
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut pids = Vec::new();

    // SAFETY: `snapshot` is valid and `entry.dwSize` is initialized.
    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) }.is_ok() {
        loop {
            let exe_name = exe_name_from_wide(&entry.szExeFile);
            let exe_lower = exe_name.to_ascii_lowercase();
            if targets.contains(&exe_lower) {
                pids.push((entry.th32ProcessID, exe_name, exe_lower));
            }

            // SAFETY: Continuing enumeration on the same valid snapshot handle.
            if unsafe { Process32NextW(snapshot.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    pids
}

/// Reads `WorkingSetSize` in bytes for a process handle.
fn read_working_set_bytes(handle: &SafeHandle) -> Option<usize> {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };

    // SAFETY: `handle` is valid and `pmc.cb` matches `PROCESS_MEMORY_COUNTERS`.
    unsafe {
        GetProcessMemoryInfo(
            handle.raw(),
            &mut pmc,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    }
    .ok()?;

    Some(pmc.WorkingSetSize)
}

/// Formats the current Windows local clock as `HH:MM:SS`.
fn format_local_time_hms() -> String {
    // SAFETY: `GetLocalTime` writes no pointers and always returns a valid `SYSTEMTIME`.
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

/// System memory load percentage (>= 80%) considered a low-memory condition.
const LOW_MEMORY_LOAD_THRESHOLD: u32 = 80;

/// Checks Windows physical memory pressure via `GlobalMemoryStatusEx`.
fn is_system_low_memory() -> bool {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status.dwLength` matches `MEMORYSTATUSEX` size.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
        status.dwMemoryLoad >= LOW_MEMORY_LOAD_THRESHOLD
    } else {
        false
    }
}

/// Runs a single scan (and optional trim) pass across all matching target processes.
/// Evaluates `threshold_mb` against the combined working set of all matching processes
/// (critical for multi-process Chromium browsers), and bypasses the threshold when
/// `force_trim` is `true` (manual "Trim Now").
/// Returns `(process_count, total_ram_mb, trimmed_count, freed_bytes)`.
pub fn scan_and_trim(config: &Config, do_trim: bool, force_trim: bool) -> ScanResult {
    let targets = collect_target_names(config);
    if targets.is_empty() {
        return ScanResult::default();
    }

    let pids = find_matching_pids_with_names(&targets);
    let excluded = collect_excluded_names(config);
    let threshold_bytes = config.threshold_mb.saturating_mul(1024 * 1024);
    let low_memory_override = do_trim && config.reduce_on_low_memory && is_system_low_memory();

    // Pass 1: open handles and measure total working set BEFORE trimming.
    let mut opened: Vec<(u32, String, bool, SafeHandle, bool, usize)> =
        Vec::with_capacity(pids.len());
    let mut total_before_bytes: u64 = 0;

    for (pid, exe_name, exe_lower) in &pids {
        let is_excluded = excluded.contains(exe_lower);
        let want_trim = do_trim && !is_excluded;
        let access = if want_trim {
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA
        } else {
            PROCESS_QUERY_LIMITED_INFORMATION
        };

        // Try opening with requested access; if trim access is denied (e.g. protected process),
        // fall back silently to query-only so RAM reporting still works without crashing.
        // SAFETY: Win32 `OpenProcess` returns a handle or an error (e.g. ERROR_ACCESS_DENIED).
        let (handle, can_trim) = match unsafe { OpenProcess(access, false, *pid) }
            .ok()
            .and_then(SafeHandle::from_raw)
        {
            Some(h) => (h, want_trim),
            None if want_trim => match unsafe {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, *pid)
            }
            .ok()
            .and_then(SafeHandle::from_raw)
            {
                Some(h) => (h, false),
                None => continue, // Skip Access Denied or exited process silently.
            },
            None => continue, // Skip Access Denied or exited process silently.
        };

        let Some(before_bytes) = read_working_set_bytes(&handle) else {
            continue;
        };

        total_before_bytes = total_before_bytes.saturating_add(before_bytes as u64);
        opened.push((*pid, exe_name.clone(), is_excluded, handle, can_trim, before_bytes));
    }

    let before_mb = total_before_bytes as f64 / (1024.0 * 1024.0);

    // Decide trimming against the combined working set of the target group.
    let should_trim_group = do_trim
        && (force_trim
            || !config.enable_threshold
            || low_memory_override
            || total_before_bytes > threshold_bytes);

    if !should_trim_group {
        let mut pid_entries: Vec<ProcessPidEntry> = opened
            .into_iter()
            .map(|(pid, name, excluded, _h, _can_trim, bytes)| ProcessPidEntry {
                pid,
                name,
                working_set_mb: bytes as f64 / (1024.0 * 1024.0),
                excluded,
            })
            .collect();
        pid_entries.sort_by(|a, b| {
            b.working_set_mb
                .partial_cmp(&a.working_set_mb)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        return ScanResult {
            process_count: pids.len(),
            before_mb,
            after_mb: before_mb,
            trimmed_count: 0,
            freed_bytes: 0,
            pids: pid_entries,
        };
    }

    // Pass 2: trim eligible handles and measure working set AFTER trimming.
    let mut total_after_bytes: u64 = 0;
    let mut freed_bytes: u64 = 0;
    let mut trimmed_count: usize = 0;
    let mut pid_entries: Vec<ProcessPidEntry> = Vec::with_capacity(opened.len());

    for (pid, name, is_excluded, handle, can_trim, before_bytes) in opened {
        let mut after_bytes = before_bytes;
        if can_trim {
            // SAFETY: `handle` was opened with `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA`.
            if unsafe { EmptyWorkingSet(handle.raw()) }.is_ok() {
                trimmed_count += 1;
                if let Some(post) = read_working_set_bytes(&handle) {
                    freed_bytes = freed_bytes.saturating_add(before_bytes.saturating_sub(post) as u64);
                    after_bytes = post;
                }
            }
        }
        total_after_bytes = total_after_bytes.saturating_add(after_bytes as u64);
        pid_entries.push(ProcessPidEntry {
            pid,
            name,
            working_set_mb: after_bytes as f64 / (1024.0 * 1024.0),
            excluded: is_excluded,
        });
    }

    pid_entries.sort_by(|a, b| {
        b.working_set_mb
            .partial_cmp(&a.working_set_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let after_mb = total_after_bytes as f64 / (1024.0 * 1024.0);
    ScanResult {
        process_count: pids.len(),
        before_mb,
        after_mb,
        trimmed_count,
        freed_bytes,
        pids: pid_entries,
    }
}

/// Runs a single scan (and optional trim) pass for a single `TargetProfile`.
pub fn scan_and_trim_profile(
    profile: &TargetProfile,
    reduce_on_low_memory: bool,
    extended_enabled: bool,
    do_trim: bool,
    force_trim: bool,
) -> ScanResult {
    let cfg = Config {
        target_exe: profile.target_exe.clone(),
        interval_ms: profile.interval_ms,
        enable_threshold: profile.enable_threshold,
        threshold_mb: profile.threshold_mb,
        extended_processes: if extended_enabled {
            profile.extended_processes.clone()
        } else {
            Vec::new()
        },
        excluded_processes: profile.excluded_processes.clone(),
        reduce_on_low_memory,
        ..Config::default()
    };
    scan_and_trim(&cfg, do_trim, force_trim)
}

struct WorkerShared {
    config: Config,
    extended_enabled: bool,
    paused: bool,
    trim_now_requested: bool,
    shutdown: bool,
    status: MemoryStatus,
}

/// Background worker that runs Win32 process scanning/trimming across all enabled profiles.
pub struct MemoryWorker {
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl MemoryWorker {
    pub fn spawn(
        initial_config: Config,
        extended_enabled: bool,
        window_visible: Arc<AtomicBool>,
        ctx: egui::Context,
    ) -> Self {
        let initial_status = MemoryStatus {
            lifetime_freed_bytes: initial_config.lifetime_freed_bytes,
            lifetime_trim_count: initial_config.lifetime_trim_count,
            ..MemoryStatus::default()
        };
        let shared = Arc::new((
            Mutex::new(WorkerShared {
                config: initial_config,
                extended_enabled,
                paused: false,
                trim_now_requested: false,
                shutdown: false,
                status: initial_status,
            }),
            Condvar::new(),
        ));

        let thread_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("trimram-memory-worker".to_string())
            .spawn(move || {
                let (lock, cvar) = &*thread_shared;
                let mut next_due: Vec<Instant> = Vec::new();
                let mut last_active_idx: usize = usize::MAX;
                let mut last_sys_mem_poll: Option<Instant> = None;
                let mut trimmed_while_hidden = false;

                loop {
                    let (cfg, ext_enabled, manual_trim, auto_trim_allowed) = {
                        let mut state = match lock.lock() {
                            Ok(guard) => guard,
                            Err(_) => break,
                        };
                        if state.shutdown {
                            break;
                        }

                        let manual_trim = state.trim_now_requested;
                        state.trim_now_requested = false;
                        let auto_trim_allowed = !state.paused;
                        (
                            state.config.clone(),
                            state.extended_enabled,
                            manual_trim,
                            auto_trim_allowed,
                        )
                    };

                    let now = Instant::now();
                    let profiles: Vec<TargetProfile> = if cfg.profiles.is_empty() {
                        vec![TargetProfile {
                            target_exe: cfg.target_exe.clone(),
                            interval_ms: cfg.interval_ms,
                            enable_threshold: cfg.enable_threshold,
                            threshold_mb: cfg.threshold_mb,
                            enabled: true,
                            extended_processes: cfg.extended_processes.clone(),
                            excluded_processes: cfg.excluded_processes.clone(),
                            ..TargetProfile::default()
                        }]
                    } else {
                        cfg.profiles.clone()
                    };

                    if next_due.len() != profiles.len() {
                        next_due = vec![now; profiles.len()];
                    }

                    let active_idx = cfg
                        .active_profile_index
                        .min(profiles.len().saturating_sub(1));

                    // Refresh system-wide physical RAM info every ~2 seconds (off the UI thread).
                    let sampled_sys_mem = if last_sys_mem_poll
                        .map(|ts| now.saturating_duration_since(ts) >= Duration::from_secs(2))
                        .unwrap_or(true)
                    {
                        last_sys_mem_poll = Some(now);
                        query_system_memory()
                    } else {
                        None
                    };
                    let current_sys_load = sampled_sys_mem
                        .map(|m| m.load_percent)
                        .unwrap_or_else(|| {
                            lock.lock()
                                .map(|s| s.status.system_mem.load_percent)
                                .unwrap_or(0)
                        });

                    let fullscreen_paused =
                        auto_trim_allowed && cfg.pause_on_fullscreen && is_fullscreen_or_busy();
                    let battery_paused =
                        auto_trim_allowed && !fullscreen_paused && cfg.pause_on_battery && is_running_on_battery();
                    let waiting_system_ram = auto_trim_allowed
                        && !fullscreen_paused
                        && !battery_paused
                        && cfg.enable_system_ram_threshold
                        && current_sys_load < cfg.system_ram_threshold_pct;
                    let fg_exe = if auto_trim_allowed
                        && !fullscreen_paused
                        && !battery_paused
                        && !waiting_system_ram
                        && cfg.skip_foreground_app
                    {
                        foreground_process_name_lower()
                    } else {
                        None
                    };

                    let mut active_count = 0usize;
                    let mut active_ram_mb = 0.0f64;
                    let mut active_pids: Vec<ProcessPidEntry> = Vec::new();
                    let mut active_in_focus = false;
                    let mut cycle_trimmed = 0usize;
                    let mut cycle_freed_bytes = 0u64;
                    let mut new_log_entries: Vec<TrimLogEntry> = Vec::new();
                    let mut soonest_wait = Duration::from_millis(1000);

                    for (idx, profile) in profiles.iter().enumerate() {
                        let interval = Duration::from_millis(profile.interval_ms.max(MIN_INTERVAL_MS));
                        let is_due = manual_trim || now >= next_due[idx];
                        let is_active = idx == active_idx;
                        let in_focus = fg_exe
                            .as_deref()
                            .map(|fg| profile_matches_exe(profile, ext_enabled, fg))
                            .unwrap_or(false);

                        if is_active {
                            active_in_focus = profile.enabled
                                && auto_trim_allowed
                                && !fullscreen_paused
                                && !battery_paused
                                && !waiting_system_ram
                                && in_focus;
                        }

                        if is_due {
                            let do_trim = if !profile.enabled {
                                false
                            } else {
                                manual_trim
                                    || (auto_trim_allowed
                                        && !fullscreen_paused
                                        && !battery_paused
                                        && !waiting_system_ram
                                        && !in_focus)
                            };
                            let res = scan_and_trim_profile(
                                profile,
                                cfg.reduce_on_low_memory,
                                ext_enabled,
                                do_trim,
                                manual_trim,
                            );
                            if is_active {
                                active_count = res.process_count;
                                active_ram_mb = res.after_mb;
                                active_pids = res.pids;
                            }
                            if do_trim && res.trimmed_count > 0 {
                                cycle_trimmed += res.trimmed_count;
                                cycle_freed_bytes =
                                    cycle_freed_bytes.saturating_add(res.freed_bytes);
                                let target_label = if !profile.name.trim().is_empty() {
                                    profile.name.clone()
                                } else {
                                    Path::new(profile.target_exe.trim())
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("Target")
                                        .to_owned()
                                };
                                new_log_entries.push(TrimLogEntry {
                                    timestamp: format_local_time_hms(),
                                    target_name: target_label,
                                    trigger: if manual_trim {
                                        TrimTrigger::Manual
                                    } else {
                                        TrimTrigger::Auto
                                    },
                                    before_mb: res.before_mb,
                                    after_mb: res.after_mb,
                                    freed_mb: (res.freed_bytes as f64 / (1024.0 * 1024.0)).max(0.0),
                                    process_count: res.trimmed_count,
                                });
                            }
                            next_due[idx] = now + interval;
                        } else if is_active {
                            // Keep active profile metrics fresh even on longer intervals.
                            let res = scan_and_trim_profile(
                                profile,
                                cfg.reduce_on_low_memory,
                                ext_enabled,
                                false,
                                false,
                            );
                            active_count = res.process_count;
                            active_ram_mb = res.after_mb;
                            active_pids = res.pids;
                        }

                        if profile.enabled {
                            let rem = next_due[idx].saturating_duration_since(now);
                            if rem < soonest_wait {
                                soonest_wait = rem;
                            }
                        }
                    }

                    // Clamp wait so active-profile sparkline updates smoothly (at most every 1s).
                    let wait_duration = soonest_wait.clamp(
                        Duration::from_millis(MIN_INTERVAL_MS),
                        Duration::from_millis(1000),
                    );

                    {
                        let mut state = match lock.lock() {
                            Ok(guard) => guard,
                            Err(_) => break,
                        };
                        if let Some(sys_mem) = sampled_sys_mem {
                            state.status.system_mem = sys_mem;
                        }
                        if last_active_idx != active_idx {
                            state.status.ram_history.clear();
                            last_active_idx = active_idx;
                        }
                        state.status.process_count = active_count;
                        state.status.total_ram_mb = active_ram_mb;
                        state.status.active_pids = active_pids;
                        state.status.fullscreen_paused = fullscreen_paused;
                        state.status.battery_paused = battery_paused;
                        state.status.waiting_system_ram = waiting_system_ram;
                        state.status.foreground_skipped = active_in_focus;
                        if state.status.ram_history.len() >= RAM_HISTORY_CAP {
                            state.status.ram_history.pop_front();
                        }
                        state.status.ram_history.push_back(active_ram_mb as f32);

                        if cycle_trimmed > 0 {
                            state.status.last_trimmed_count = cycle_trimmed;
                            state.status.last_trim_time = Some(format_local_time_hms());
                            state.status.last_freed_mb =
                                Some(cycle_freed_bytes as f64 / (1024.0 * 1024.0));
                            state.status.total_freed_bytes =
                                state.status.total_freed_bytes.saturating_add(cycle_freed_bytes);
                            state.status.trim_count = state.status.trim_count.saturating_add(1);
                            state.status.lifetime_freed_bytes = state
                                .status
                                .lifetime_freed_bytes
                                .saturating_add(cycle_freed_bytes);
                            state.status.lifetime_trim_count =
                                state.status.lifetime_trim_count.saturating_add(1);
                            for entry in new_log_entries {
                                if state.status.activity_log.len() >= ACTIVITY_LOG_CAP {
                                    state.status.activity_log.pop_back();
                                }
                                state.status.activity_log.push_front(entry);
                            }
                        }
                    }

                    // Only request UI repaints while the window is visible (keeps tray idle at ~0 CPU/RAM).
                    let is_visible = window_visible.load(Ordering::Acquire);
                    if is_visible {
                        trimmed_while_hidden = false;
                        ctx.request_repaint();
                    }

                    let mut state = match lock.lock() {
                        Ok(guard) => guard,
                        Err(_) => break,
                    };
                    if state.shutdown {
                        break;
                    }
                    if !state.trim_now_requested {
                        let effective_wait = if is_visible {
                            wait_duration
                        } else if !trimmed_while_hidden {
                            // Short settle delay so eframe finishes hiding before we trim our own working set.
                            Duration::from_millis(1200)
                        } else {
                            // When hidden in tray, sleep directly until the next due profile interval.
                            soonest_wait.max(Duration::from_millis(MIN_INTERVAL_MS))
                        };
                        let (guard, _) = match cvar.wait_timeout(state, effective_wait) {
                            Ok(res) => res,
                            Err(_) => break,
                        };
                        state = guard;
                    }
                    if state.shutdown {
                        break;
                    }
                    drop(state);

                    if !window_visible.load(Ordering::Acquire) && !trimmed_while_hidden {
                        trim_self_working_set();
                        trimmed_while_hidden = true;
                    }
                }
            })
            .ok();

        Self { shared, handle }
    }

    pub fn status(&self) -> MemoryStatus {
        let (lock, _) = &*self.shared;
        lock.lock()
            .map(|guard| guard.status.clone())
            .unwrap_or_default()
    }

    pub fn update_config(&self, config: Config, extended_enabled: bool) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.config = config;
            guard.extended_enabled = extended_enabled;
            cvar.notify_all();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.paused = paused;
            cvar.notify_all();
        }
    }

    pub fn wake(&self) {
        let (_, cvar) = &*self.shared;
        cvar.notify_all();
    }

    pub fn request_trim_now(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.trim_now_requested = true;
            cvar.notify_all();
        }
    }

    pub fn clear_activity_log(&self) {
        let (lock, _) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.status.activity_log.clear();
        }
    }

    pub fn reset_lifetime_stats(&self) {
        let (lock, _) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.status.total_freed_bytes = 0;
            guard.status.trim_count = 0;
            guard.status.lifetime_freed_bytes = 0;
            guard.status.lifetime_trim_count = 0;
        }
    }
}

impl Drop for MemoryWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
