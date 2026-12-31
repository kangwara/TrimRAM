use std::path::Path;
use std::process::Command;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_VALUE_NAME: &str = "TrimRAM";

/// RAII wrapper for a Win32 `HKEY` that closes it with `RegCloseKey` on drop.
struct SafeRegKey(HKEY);

impl SafeRegKey {
    fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for SafeRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid opened registry key handle.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_run_key(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Result<SafeRegKey, String> {
    let subkey_wide = to_wide_null(RUN_SUBKEY);
    let mut hkey = HKEY::default();

    // SAFETY: `subkey_wide` is null-terminated UTF-16 and `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_wide.as_ptr()),
            Some(0),
            access,
            &mut hkey,
        )
    };

    if status == ERROR_SUCCESS {
        Ok(SafeRegKey(hkey))
    } else {
        Err(format!(
            "Gagal membuka registry Run (kode: {}).",
            status.0
        ))
    }
}

/// Checks whether the `TrimRAM` entry exists in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn is_windows_autostart_enabled() -> bool {
    let Ok(key) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };

    let name_wide = to_wide_null(APP_VALUE_NAME);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut data_len: u32 = 0;

    // SAFETY: Querying presence and byte length of `TrimRAM` value on a valid `HKEY`.
    let status = unsafe {
        RegQueryValueExW(
            key.raw(),
            PCWSTR(name_wide.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut data_len),
        )
    };

    status == ERROR_SUCCESS && data_len > 2
}

/// Adds the current `TrimRAM` executable path (with `--minimized`) to `HKCU\...\Run`.
pub fn enable_windows_autostart() -> Result<(), String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Gagal mendapatkan path executable: {e}"))?;
    let launch_cmd = format!("\"{}\" --minimized", exe_path.display());

    let key = open_run_key(KEY_SET_VALUE)?;
    let name_wide = to_wide_null(APP_VALUE_NAME);
    let data_wide = to_wide_null(&launch_cmd);
    let data_bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(
            data_wide.as_ptr() as *const u8,
            data_wide.len() * std::mem::size_of::<u16>(),
        )
    };

    // SAFETY: `key` is opened with `KEY_SET_VALUE`, `name_wide` and `data_wide` are null-terminated UTF-16.
    let status = unsafe {
        RegSetValueExW(
            key.raw(),
            PCWSTR(name_wide.as_ptr()),
            Some(0),
            REG_SZ,
            Some(data_bytes),
        )
    };

    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "Gagal menulis registry auto-start (kode: {}).",
            status.0
        ))
    }
}

/// Removes the `TrimRAM` entry from `HKCU\...\Run`.
pub fn disable_windows_autostart() -> Result<(), String> {
    let key = open_run_key(KEY_SET_VALUE)?;
    let name_wide = to_wide_null(APP_VALUE_NAME);

    // SAFETY: `key` is opened with `KEY_SET_VALUE` and `name_wide` is null-terminated UTF-16.
    let status = unsafe { RegDeleteValueW(key.raw(), PCWSTR(name_wide.as_ptr())) };

    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!(
            "Gagal menghapus registry auto-start (kode: {}).",
            status.0
        ))
    }
}

/// Enables or disables Windows startup registration for `TrimRAM`.
pub fn set_windows_autostart(enabled: bool) -> Result<(), String> {
    if enabled {
        enable_windows_autostart()
    } else {
        disable_windows_autostart()
    }
}

/// Spawns the target browser executable if configured and present on disk.
pub fn launch_target_browser(target_exe: &str) -> Result<(), String> {
    let trimmed = target_exe.trim();
    if trimmed.is_empty() {
        return Err("Target browser belum diatur.".to_string());
    }

    let path = Path::new(trimmed);
    if !path.exists() {
        return Err(format!("File target tidak ditemukan: {trimmed}"));
    }

    Command::new(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Gagal menjalankan browser target: {e}"))
}
