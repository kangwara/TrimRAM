//! Single-instance enforcement for TrimRAM using a per-user Win32 Named Mutex
//! and a Named Event to wake and focus the existing instance from the system tray.

use eframe::egui;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForMultipleObjects,
};
use windows::core::PCWSTR;

const MUTEX_NAME: &str = r"Local\TrimRAM_SingleInstance_Mutex";
const SHOW_EVENT_NAME: &str = r"Local\TrimRAM_ShowWindow_Event";

struct SafeHandle(HANDLE);

impl SafeHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for SafeHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned Win32 kernel handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Signals an already-running TrimRAM instance to restore and focus its main window.
fn signal_existing_instance() {
    let event_wide = to_wide_null(SHOW_EVENT_NAME);
    // SAFETY: `event_wide` is null-terminated UTF-16.
    if let Ok(raw) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_wide.as_ptr())) } {
        let handle = SafeHandle(raw);
        // SAFETY: `handle` was opened with `EVENT_MODIFY_STATE`.
        let _ = unsafe { SetEvent(handle.raw()) };
    }
}

/// Holds the single-instance Win32 mutex and listens for show-window signals from
/// subsequent launches. Cleans up thread and kernel handles cleanly on `Drop`.
pub struct SingleInstanceGuard {
    _mutex: SafeHandle,
    show_event: Option<SafeHandle>,
    shutdown_event: Option<SafeHandle>,
    show_requested: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the per-user single-instance mutex.
    ///
    /// - Returns `Some(guard)` if this is the first (primary) instance.
    /// - If another instance is already running (`ERROR_ALREADY_EXISTS`), signals it
    ///   to restore/focus its window and returns `None`.
    pub fn acquire() -> Option<Self> {
        let mutex_wide = to_wide_null(MUTEX_NAME);
        // SAFETY: `mutex_wide` is null-terminated UTF-16.
        let mutex_raw = match unsafe { CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr())) } {
            Ok(h) => h,
            Err(_) => return None,
        };
        let mutex = SafeHandle(mutex_raw);

        // SAFETY: `GetLastError` immediately after `CreateMutexW` reports whether the
        // named mutex already existed in another TrimRAM instance.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            signal_existing_instance();
            return None;
        }

        let event_wide = to_wide_null(SHOW_EVENT_NAME);
        // Auto-reset named event signaled by secondary launches.
        // SAFETY: `event_wide` is null-terminated UTF-16.
        let show_event = unsafe { CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) }
            .ok()
            .map(SafeHandle);

        // Manual-reset unnamed event used to stop the listener thread cleanly on Exit.
        // SAFETY: Passing `PCWSTR::null()` creates an unnamed event.
        let shutdown_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .ok()
            .map(SafeHandle);

        Some(Self {
            _mutex: mutex,
            show_event,
            shutdown_event,
            show_requested: Arc::new(AtomicBool::new(false)),
            listener: None,
        })
    }

    /// Starts the zero-polling background listener that wakes `egui` when a second
    /// instance requests the window to be shown.
    pub fn start_listener(&mut self, ctx: egui::Context) {
        if self.listener.is_some() {
            return;
        }
        let (Some(show_ev), Some(stop_ev)) = (&self.show_event, &self.shutdown_event) else {
            return;
        };

        let show_raw = show_ev.raw().0 as usize;
        let stop_raw = stop_ev.raw().0 as usize;
        let show_flag = Arc::clone(&self.show_requested);

        self.listener = thread::Builder::new()
            .name("trimram-single-instance".to_owned())
            .spawn(move || {
                let handles = [HANDLE(show_raw as *mut c_void), HANDLE(stop_raw as *mut c_void)];
                loop {
                    // SAFETY: Both handles remain valid until `Drop` signals `stop_ev`
                    // and joins this thread before closing them.
                    let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if wait == WAIT_OBJECT_0 {
                        show_flag.store(true, Ordering::Release);
                        ctx.request_repaint();
                    } else {
                        // Shutdown signaled (WAIT_OBJECT_0 + 1) or wait failed: exit cleanly.
                        break;
                    }
                }
            })
            .ok();
    }

    /// Returns `true` once if a second instance requested the main window to be shown.
    pub fn take_show_request(&self) -> bool {
        self.show_requested.swap(false, Ordering::AcqRel)
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // Signal the listener thread to stop and join it BEFORE kernel handles are closed.
        if let Some(stop_ev) = &self.shutdown_event {
            // SAFETY: `stop_ev` is a valid manual-reset event handle.
            let _ = unsafe { SetEvent(stop_ev.raw()) };
        }
        if let Some(handle) = self.listener.take() {
            let _ = handle.join();
        }
    }
}
