#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod exe_info;
mod i18n;
mod icons;
mod memory;
mod single_instance;
mod theme;
mod toast;
mod tray;
mod ui;
mod update;

use eframe::egui;
use single_instance::SingleInstanceGuard;
use ui::TrimRamApp;

fn main() -> eframe::Result {
    // Enforce single instance before creating any GUI, tray icon, or auto-start browser.
    let Some(instance_guard) = SingleInstanceGuard::acquire() else {
        return Ok(());
    };

    let (startup_cfg, _) = config::Config::load();
    let cli_minimized = std::env::args().any(|a| a.eq_ignore_ascii_case("--minimized"));
    let start_hidden = startup_cfg.start_minimized || cli_minimized;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("TrimRAM")
        .with_inner_size([540.0, 775.0])
        .with_min_inner_size([540.0, 775.0])
        .with_max_inner_size([540.0, 775.0])
        .with_visible(!start_hidden)
        .with_resizable(false)
        .with_maximize_button(false)
        .with_minimize_button(true)
        .with_close_button(true);

    if let Some(icon) = theme::window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "TrimRAM",
        options,
        Box::new(move |cc| Ok(Box::new(TrimRamApp::new(cc, instance_guard, start_hidden)))),
    )
}
