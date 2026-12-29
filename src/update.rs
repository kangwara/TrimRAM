//! Non-blocking GitHub release update checker and safe browser URL launcher.

use serde::Deserialize;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::thread;
use windows::core::{PCWSTR, w};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const GITHUB_REPO: &str = "kangwara/TrimRAM";
pub const REPO_URL: &str = "https://github.com/kangwara/TrimRAM";
pub const DOCS_URL: &str = "https://github.com/kangwara/TrimRAM#readme";
pub const ISSUES_URL: &str = "https://github.com/kangwara/TrimRAM/issues";
pub const RELEASES_URL: &str = "https://github.com/kangwara/TrimRAM/releases";

const TIMEOUT_MS: i32 = 6_000;
const MAX_RESPONSE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Checking,
    UpToDate {
        current: String,
        latest: String,
    },
    UpdateAvailable {
        current: String,
        latest: String,
        release_url: String,
    },
    NoReleasesYet,
    Failed,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: Option<String>,
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Opens a URL in the user's default Windows browser without panicking on failure.
pub fn open_url_safe(url: &str) {
    let mut wide: Vec<u16> = url.encode_utf16().collect();
    wide.push(0);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Spawns a non-blocking background thread to query the latest GitHub release.
pub fn spawn_update_check(
    current_version: &'static str,
    state: Arc<Mutex<UpdateStatus>>,
    on_done: impl FnOnce() + Send + 'static,
) {
    if let Ok(mut guard) = state.lock() {
        *guard = UpdateStatus::Checking;
    }
    thread::spawn(move || {
        let result = check_latest_release(current_version);
        if let Ok(mut guard) = state.lock() {
            *guard = result;
        }
        on_done();
    });
}

fn check_latest_release(current_version: &str) -> UpdateStatus {
    let session = unsafe {
        WinHttpHandle::new(WinHttpOpen(
            w!("TrimRAM"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .or_else(|| {
            WinHttpHandle::new(WinHttpOpen(
                w!("TrimRAM"),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))
        })
    };
    let Some(session) = session else {
        return UpdateStatus::Failed;
    };

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.raw(),
            TIMEOUT_MS,
            TIMEOUT_MS,
            TIMEOUT_MS,
            TIMEOUT_MS,
        );
    }

    let Some(connect) = (unsafe {
        WinHttpHandle::new(WinHttpConnect(
            session.raw(),
            w!("api.github.com"),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ))
    }) else {
        return UpdateStatus::Failed;
    };

    let path_str = format!("/repos/{GITHUB_REPO}/releases/latest");
    let mut path_wide: Vec<u16> = path_str.encode_utf16().collect();
    path_wide.push(0);

    let Some(request) = (unsafe {
        WinHttpHandle::new(WinHttpOpenRequest(
            connect.raw(),
            w!("GET"),
            PCWSTR(path_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))
    }) else {
        return UpdateStatus::Failed;
    };

    unsafe {
        let accept: Vec<u16> = "Accept: application/vnd.github+json\r\n"
            .encode_utf16()
            .collect();
        let _ = WinHttpAddRequestHeaders(request.raw(), &accept, WINHTTP_ADDREQ_FLAG_ADD);

        if WinHttpSendRequest(request.raw(), None, None, 0, 0, 0).is_err() {
            return UpdateStatus::Failed;
        }

        if WinHttpReceiveResponse(request.raw(), std::ptr::null_mut()).is_err() {
            return UpdateStatus::Failed;
        }

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_size,
            std::ptr::null_mut(),
        )
        .is_err()
        {
            return UpdateStatus::Failed;
        }

        if status_code == 404 {
            return UpdateStatus::NoReleasesYet;
        }
        if status_code != 200 {
            return UpdateStatus::Failed;
        }

        let mut body: Vec<u8> = Vec::with_capacity(4096);
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request.raw(), &mut avail).is_err() {
                return UpdateStatus::Failed;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(MAX_RESPONSE_BYTES.saturating_sub(body.len()));
            if to_read == 0 {
                break;
            }
            let mut buf = vec![0u8; to_read];
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.raw(),
                buf.as_mut_ptr() as *mut c_void,
                to_read as u32,
                &mut read,
            )
            .is_err()
            {
                return UpdateStatus::Failed;
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }

        let Ok(release) = serde_json::from_slice::<GitHubRelease>(&body) else {
            return UpdateStatus::Failed;
        };

        let latest_clean = release
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_owned();
        let current_clean = current_version
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_owned();

        if is_newer_version(&latest_clean, &current_clean) {
            let release_url = release
                .html_url
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| RELEASES_URL.to_owned());
            UpdateStatus::UpdateAvailable {
                current: current_clean,
                latest: latest_clean,
                release_url,
            }
        } else {
            UpdateStatus::UpToDate {
                current: current_clean,
                latest: latest_clean,
            }
        }
    }
}

fn parse_version_tuple(v: &str) -> (u64, u64, u64) {
    let core = v.split('-').next().unwrap_or(v);
    let mut parts = core.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    parse_version_tuple(latest) > parse_version_tuple(current)
}
