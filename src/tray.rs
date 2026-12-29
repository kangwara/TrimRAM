use crate::i18n;
use eframe::egui;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    TrimNow,
    TogglePause,
    Exit,
}

/// Manages the Windows system tray icon and forwards menu/click events to the UI.
pub struct TrayManager {
    _tray_icon: TrayIcon,
    open_item: MenuItem,
    trim_item: MenuItem,
    pause_item: MenuItem,
    exit_item: MenuItem,
    actions: Arc<Mutex<Vec<TrayAction>>>,
}

impl TrayManager {
    /// Creates the tray icon and right-click context menu.
    /// Must be called on the main UI thread (which owns the Win32 message loop).
    pub fn new(ctx: egui::Context, lang: &str) -> Result<Self, String> {
        let icon = create_embedded_icon()?;
        let t = i18n::strings(lang);

        let menu = Menu::new();
        let open_item = MenuItem::new(t.tray_open, true, None);
        let trim_item = MenuItem::new(t.tray_trim_now, true, None);
        let pause_item = MenuItem::new(t.tray_pause_resume, true, None);
        let separator = PredefinedMenuItem::separator();
        let exit_item = MenuItem::new(t.tray_exit, true, None);

        menu.append_items(&[&open_item, &trim_item, &pause_item, &separator, &exit_item])
            .map_err(|e| format!("Gagal menyusun menu tray: {e}"))?;

        let open_id = open_item.id().clone();
        let trim_id = trim_item.id().clone();
        let pause_id = pause_item.id().clone();
        let exit_id = exit_item.id().clone();

        let actions = Arc::new(Mutex::new(Vec::<TrayAction>::new()));

        // Handle right-click context menu selections.
        let menu_actions = Arc::clone(&actions);
        let menu_ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let action = if event.id == open_id {
                Some(TrayAction::Open)
            } else if event.id == trim_id {
                Some(TrayAction::TrimNow)
            } else if event.id == pause_id {
                Some(TrayAction::TogglePause)
            } else if event.id == exit_id {
                Some(TrayAction::Exit)
            } else {
                None
            };

            if let Some(action) = action {
                if let Ok(mut queue) = menu_actions.lock() {
                    queue.push(action);
                }
                menu_ctx.request_repaint();
            }
        })));

        // Handle double-click on the tray icon to restore the main window.
        let icon_actions = Arc::clone(&actions);
        let icon_ctx = ctx;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                if let Ok(mut queue) = icon_actions.lock() {
                    queue.push(TrayAction::Open);
                }
                icon_ctx.request_repaint();
            }
        }));

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("TrimRAM")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Gagal membuat tray icon: {e}"))?;

        Ok(Self {
            _tray_icon: tray_icon,
            open_item,
            trim_item,
            pause_item,
            exit_item,
            actions,
        })
    }

    /// Updates tray menu labels immediately when the UI language changes.
    pub fn set_language(&self, lang: &str) {
        let t = i18n::strings(lang);
        self.open_item.set_text(t.tray_open);
        self.trim_item.set_text(t.tray_trim_now);
        self.pause_item.set_text(t.tray_pause_resume);
        self.exit_item.set_text(t.tray_exit);
    }

    /// Drains all pending tray actions without blocking.
    pub fn drain_actions(&self) -> Vec<TrayAction> {
        self.actions
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }
}

/// Loads the statically embedded TrimRAM logo resized to 32x32 RGBA for the system tray.
fn create_embedded_icon() -> Result<Icon, String> {
    let (rgba, width, height) = crate::theme::logo_rgba(Some(32))?;
    Icon::from_rgba(rgba, width, height)
        .map_err(|e| format!("Gagal membuat data ikon tray: {e}"))
}
