//! Custom floating toast notification rendered in a borderless, non-activating
//! egui viewport anchored above the Windows taskbar.

use crate::i18n;
use crate::theme::{self, Palette, ThemeMode};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportId, pos2, vec2,
};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

const TOAST_W: f32 = 330.0;
const TOAST_H: f32 = 96.0;
const SCREEN_MARGIN: f32 = 16.0;
const TOAST_DURATION: Duration = Duration::from_millis(4500);
const TOAST_RADIUS: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    None,
    ShowWindow,
    Quit,
}

struct ActiveToast {
    started_at: Instant,
    target_label: Option<String>,
    language: String,
    position: Pos2,
}

#[derive(Default)]
pub struct ToastManager {
    active: Option<ActiveToast>,
}

impl ToastManager {
    /// Displays the minimize-to-tray toast anchored at the bottom-right work area.
    pub fn show_minimized(&mut self, ctx: &egui::Context, target_exe: &str, language: &str) {
        let ppp = ctx.pixels_per_point().max(1.0);
        let position = compute_toast_position(ppp);

        self.active = Some(ActiveToast {
            started_at: Instant::now(),
            target_label: friendly_target_name(target_exe),
            language: language.to_owned(),
            position,
        });
        ctx.request_repaint();
    }

    /// Immediately closes any active toast.
    pub fn dismiss(&mut self) {
        self.active = None;
    }

    /// Renders the floating toast viewport while active and returns any user action.
    pub fn show_ui(&mut self, ctx: &egui::Context, mode: ThemeMode) -> ToastAction {
        let Some(toast) = &self.active else {
            return ToastAction::None;
        };

        let elapsed = toast.started_at.elapsed();
        if elapsed >= TOAST_DURATION {
            self.active = None;
            crate::memory::trim_self_working_set();
            return ToastAction::None;
        }

        let remaining_frac =
            (1.0 - elapsed.as_secs_f32() / TOAST_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let t = i18n::strings(&toast.language);
        let target_label = toast.target_label.clone();
        let position = toast.position;
        let p = Palette::for_mode(mode);

        // Keep animating the bottom progress bar smoothly even while the main window is hidden.
        ctx.request_repaint_after(Duration::from_millis(16));

        let builder = ViewportBuilder::default()
            .with_title("TrimRAM Notification")
            .with_inner_size([TOAST_W, TOAST_H])
            .with_position(position)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false);

        let mut action = ToastAction::None;
        let mut dismissed = false;

        ctx.show_viewport_immediate(ViewportId::from_hash_of("trimram_toast"), builder, |ui, _| {
            let bg = match mode {
                ThemeMode::Light => Color32::WHITE,
                ThemeMode::Dark => Color32::from_rgb(30, 34, 40),
            };

            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(Color32::TRANSPARENT).inner_margin(Margin::ZERO))
                .show(ui, |ui| {
                    let rect = ui.max_rect();
                    let painter = ui.painter();
                    let radius = CornerRadius::same(TOAST_RADIUS);

                    // Card surface + 1px border
                    painter.rect_filled(rect, radius, bg);
                    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);

                    // 3px vertical accent strip on the left edge
                    let accent_strip =
                        Rect::from_min_max(pos2(rect.left() + 1.0, rect.top() + 1.0), pos2(rect.left() + 4.0, rect.bottom() - 1.0));
                    painter.rect_filled(
                        accent_strip,
                        CornerRadius {
                            nw: TOAST_RADIUS.saturating_sub(1),
                            ne: 0,
                            sw: TOAST_RADIUS.saturating_sub(1),
                            se: 0,
                        },
                        p.accent,
                    );

                    // 2px shrinking progress bar along the bottom edge
                    let bar_y = rect.bottom() - 3.0;
                    let bar_left = rect.left() + 4.0;
                    let bar_max_w = (rect.width() - 5.0).max(0.0);
                    let bar_bg = Rect::from_min_size(pos2(bar_left, bar_y), vec2(bar_max_w, 2.0));
                    painter.rect_filled(bar_bg, CornerRadius::ZERO, p.track);
                    if remaining_frac > 0.0 {
                        let bar_fg = Rect::from_min_size(
                            pos2(bar_left, bar_y),
                            vec2(bar_max_w * remaining_frac, 2.0),
                        );
                        painter.rect_filled(bar_fg, CornerRadius::ZERO, p.accent);
                    }

                    // Inner content container
                    let inner_rect = Rect::from_min_max(
                        pos2(rect.left() + 12.0, rect.top() + 8.0),
                        pos2(rect.right() - 10.0, rect.bottom() - 7.0),
                    );
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(inner_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.spacing_mut().item_spacing = vec2(6.0, 3.0);

                    // Header row: small TrimRAM vector logo + title + close (×) button
                    child.horizontal(|ui| {
                        let (logo_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        theme::paint_logo(ui, logo_rect);

                        ui.label(
                            RichText::new(t.toast_title)
                                .font(theme::semibold(12.5))
                                .color(p.text),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if close_cross_button(ui, &p).clicked() {
                                dismissed = true;
                            }
                        });
                    });

                    // Body text (1–2 concise lines)
                    let body = build_body_text(target_label.as_deref(), t);
                    child.add(
                        egui::Label::new(
                            RichText::new(body)
                                .font(FontId::proportional(11.5))
                                .color(p.text_secondary),
                        )
                        .wrap(),
                    );

                    // Subtle bottom text actions: Show window | Quit
                    child.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;

                            if toast_link_button(ui, &p, t.toast_show_window, p.accent).clicked() {
                                action = ToastAction::ShowWindow;
                                dismissed = true;
                            }
                            if toast_link_button(ui, &p, t.toast_quit, p.text_secondary).clicked() {
                                action = ToastAction::Quit;
                                dismissed = true;
                            }
                        });
                    });
                });
        });

        if dismissed {
            self.active = None;
            if action == ToastAction::None {
                crate::memory::trim_self_working_set();
            }
        }
        action
    }
}

fn close_cross_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(rect, CornerRadius::same(3), p.control_hover);
        }
        let color = if resp.hovered() { p.text } else { p.text_secondary };
        let c = rect.center();
        let d = 3.5;
        let stroke = Stroke::new(1.3, color);
        painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], stroke);
        painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], stroke);
    }
    resp
}

fn toast_link_button(ui: &mut Ui, p: &Palette, label: &str, base_color: Color32) -> egui::Response {
    let font = theme::semibold(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, base_color);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + vec2(2.0, 2.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let color = if resp.hovered() {
            if base_color == p.accent {
                p.accent_hover
            } else {
                p.text
            }
        } else {
            base_color
        };
        let painter = ui.painter();
        let text_pos = pos2(rect.left() + 1.0, rect.center().y - galley.size().y / 2.0);
        painter.galley(text_pos, galley, color);
        if resp.hovered() {
            painter.hline(
                (rect.left() + 1.0)..=(rect.right() - 1.0),
                rect.bottom() - 1.0,
                Stroke::new(1.0, color),
            );
        }
    }
    resp
}

fn build_body_text(target: Option<&str>, t: &i18n::Strings) -> String {
    match target {
        Some(name) => t.toast_body_with_target.replace("{target}", name),
        None => t.toast_body_no_target.to_owned(),
    }
}

/// Converts a target executable path (e.g. `...\chrome.exe`) into a clean display label.
fn friendly_target_name(target_exe: &str) -> Option<String> {
    let trimmed = target_exe.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stem = Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let known = match stem.to_ascii_lowercase().as_str() {
        "chrome" => Some("Google Chrome"),
        "msedge" => Some("Microsoft Edge"),
        "firefox" => Some("Firefox"),
        "brave" => Some("Brave"),
        "opera" => Some("Opera"),
        "vivaldi" => Some("Vivaldi"),
        "zen" => Some("Zen Browser"),
        "waterfox" => Some("Waterfox"),
        "librewolf" => Some("LibreWolf"),
        _ => None,
    };

    if let Some(name) = known {
        Some(name.to_owned())
    } else {
        let mut chars = stem.chars();
        match chars.next() {
            Some(first) => Some(format!("{}{}", first.to_uppercase(), chars.as_str())),
            None => None,
        }
    }
}

/// Queries the Windows desktop work area (excluding the taskbar) and returns
/// the logical top-left position for the toast in the bottom-right corner.
fn compute_toast_position(pixels_per_point: f32) -> Pos2 {
    let mut work = RECT::default();
    // SAFETY: `work` is a valid mutable `RECT` pointer for `SPI_GETWORKAREA`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();

    if ok && work.right > work.left && work.bottom > work.top {
        let right = work.right as f32 / pixels_per_point;
        let bottom = work.bottom as f32 / pixels_per_point;
        pos2(
            (right - TOAST_W - SCREEN_MARGIN).max(SCREEN_MARGIN),
            (bottom - TOAST_H - SCREEN_MARGIN).max(SCREEN_MARGIN),
        )
    } else {
        pos2(800.0, 600.0)
    }
}
