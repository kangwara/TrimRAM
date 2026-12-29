//! Visual design tokens for TrimRAM: palettes, fonts, egui style and vector glyphs.

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id,
    Margin, Rect, Shadow, Stroke, StrokeKind, TextStyle, TextureHandle, TextureOptions, Visuals,
    pos2, vec2,
};

const LOGO_PNG: &[u8] = include_bytes!("../assets/trimram.png");
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub const RADIUS_PANEL: u8 = 6;
pub const RADIUS_CONTROL: u8 = 4;

/// Name of the semibold font family registered in [`install_fonts`].
const SEMIBOLD: &str = "semibold";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub window_bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub separator: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
    pub on_accent: Color32,
    pub metric_current: Color32,
    pub metric_peak: Color32,
    pub track: Color32,
    pub status_bar: Color32,
    pub control_bg: Color32,
    pub control_hover: Color32,
    pub control_pressed: Color32,
    pub segment_selected: Color32,
    pub selection: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub backdrop: Color32,
    pub shadow: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    fn light() -> Self {
        Self {
            window_bg: hex(0xF3F4F6),
            surface: hex(0xFFFFFF),
            surface_alt: hex(0xF8F9FA),
            border: hex(0xE2E5E9),
            border_strong: hex(0xCDD1D6),
            separator: hex(0xECEEF1),
            text: hex(0x1A1D21),
            text_secondary: hex(0x646A73),
            accent: hex(0x2563EB),
            accent_hover: hex(0x1D4ED8),
            accent_pressed: hex(0x1E40AF),
            on_accent: hex(0xFFFFFF),
            metric_current: hex(0x15803D),
            metric_peak: hex(0x8A9099),
            track: hex(0xE8EAED),
            status_bar: hex(0xEAECEF),
            control_bg: hex(0xFDFDFD),
            control_hover: hex(0xF2F4F6),
            control_pressed: hex(0xE8EBEE),
            segment_selected: hex(0xFFFFFF),
            selection: hex(0xDCE7FB),
            warning: hex(0xB45309),
            error: hex(0xB42318),
            backdrop: Color32::from_black_alpha(56),
            shadow: Color32::from_black_alpha(28),
        }
    }

    fn dark() -> Self {
        Self {
            window_bg: hex(0x1C1D1F),
            surface: hex(0x252629),
            surface_alt: hex(0x212224),
            border: hex(0x34363A),
            border_strong: hex(0x45484D),
            separator: hex(0x2E3034),
            text: hex(0xE8EAED),
            text_secondary: hex(0x9AA0A8),
            accent: hex(0x3B82F6),
            accent_hover: hex(0x5B95F8),
            accent_pressed: hex(0x2F6FDB),
            on_accent: hex(0xFFFFFF),
            metric_current: hex(0x4CB782),
            metric_peak: hex(0x80868F),
            track: hex(0x34363A),
            status_bar: hex(0x18191B),
            control_bg: hex(0x2C2E31),
            control_hover: hex(0x34363A),
            control_pressed: hex(0x3C3F43),
            segment_selected: hex(0x3C3F43),
            selection: hex(0x23395F),
            warning: hex(0xE09F3E),
            error: hex(0xF0857A),
            backdrop: Color32::from_black_alpha(120),
            shadow: Color32::from_black_alpha(90),
        }
    }

    pub fn dialog_shadow(&self) -> Shadow {
        Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: self.shadow,
        }
    }
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Returns the CJK font group required by `lang`, or `None` for Latin languages.
pub fn cjk_group(lang: &str) -> Option<&'static str> {
    match lang.trim().to_ascii_lowercase().as_str() {
        "ja" | "ja-jp" => Some("cjk-jp"),
        "ko" | "ko-kr" => Some("cjk-kr"),
        "zh-cn" | "zh-hans" | "zh" => Some("cjk-sc"),
        "zh-tw" | "zh-hant" => Some("cjk-tc"),
        _ => None,
    }
}

/// Uses the native Windows UI fonts (Segoe UI, Segoe UI Semibold, Cascadia Mono / Consolas)
/// when available, keeping egui's bundled fonts as fallbacks.
/// Loads ONLY the single CJK fallback font needed for `lang` (zero CJK fonts for Latin languages)
/// to keep RAM usage minimal.
pub fn install_fonts(ctx: &egui::Context, lang: &str) {
    let mut fonts = FontDefinitions::default();
    let font_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let load = |file: &str| std::fs::read(font_dir.join(file)).ok();

    if let Some(bytes) = load("segoeui.ttf") {
        fonts
            .font_data
            .insert("ui-regular".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "ui-regular".into());
    }

    // The semibold family must always exist, otherwise egui panics when it is used.
    let mut semibold_stack = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(bytes) = load("seguisb.ttf") {
        fonts
            .font_data
            .insert("ui-semibold".into(), Arc::new(FontData::from_owned(bytes)));
        semibold_stack.insert(0, "ui-semibold".into());
    }
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semibold_stack);

    if let Some(bytes) = load("CascadiaMono.ttf").or_else(|| load("consola.ttf")) {
        fonts
            .font_data
            .insert("ui-mono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "ui-mono".into());
    }

    // On-demand single CJK fallback font only when the active language actually uses CJK glyphs.
    let cjk_candidates: Option<(&str, &[&str])> = match cjk_group(lang) {
        Some("cjk-jp") => Some(("cjk-jp", &["meiryo.ttc", "YuGothR.ttc", "msgothic.ttc"])),
        Some("cjk-kr") => Some(("cjk-kr", &["malgun.ttf"])),
        Some("cjk-sc") => Some(("cjk-sc", &["msyh.ttc", "simsun.ttc"])),
        Some("cjk-tc") => Some(("cjk-tc", &["msjh.ttc"])),
        _ => None,
    };
    if let Some((name, candidates)) = cjk_candidates {
        if let Some(bytes) = candidates.iter().find_map(|f| load(f)) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push(name.to_owned());
            fonts
                .families
                .entry(FontFamily::Name(SEMIBOLD.into()))
                .or_default()
                .push(name.to_owned());
        }
    }

    ctx.set_fonts(fonts);
}

/// Applies the palette, typography and spacing for the given theme.
pub fn apply(ctx: &egui::Context, mode: ThemeMode) {
    let p = Palette::for_mode(mode);
    let (theme, mut visuals) = match mode {
        ThemeMode::Light => (egui::Theme::Light, Visuals::light()),
        ThemeMode::Dark => (egui::Theme::Dark, Visuals::dark()),
    };

    visuals.panel_fill = p.window_bg;
    visuals.window_fill = p.surface;
    visuals.window_stroke = Stroke::new(1.0, p.border);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_PANEL);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_PANEL);
    visuals.window_shadow = p.dialog_shadow();
    visuals.popup_shadow = Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: p.shadow,
    };
    visuals.window_highlight_topmost = false;
    visuals.faint_bg_color = p.surface_alt;
    visuals.extreme_bg_color = p.surface;
    visuals.text_edit_bg_color = Some(p.surface);
    visuals.hyperlink_color = p.accent;
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(p.text_secondary);
    visuals.error_fg_color = p.error;
    visuals.warn_fg_color = p.text_secondary;
    visuals.selection.bg_fill = p.selection;
    visuals.selection.stroke = Stroke::new(1.0, p.text);
    visuals.text_cursor.stroke = Stroke::new(1.5, p.accent);

    let control = |bg: Color32, fg: Color32| egui::style::WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0, p.border_strong),
        corner_radius: CornerRadius::same(RADIUS_CONTROL),
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    };
    visuals.widgets.noninteractive = egui::style::WidgetVisuals {
        bg_fill: p.surface,
        weak_bg_fill: p.surface,
        bg_stroke: Stroke::new(1.0, p.separator),
        corner_radius: CornerRadius::same(RADIUS_CONTROL),
        fg_stroke: Stroke::new(1.0, p.text),
        expansion: 0.0,
    };
    visuals.widgets.inactive = control(p.control_bg, p.text);
    visuals.widgets.hovered = control(p.control_hover, p.text);
    visuals.widgets.active = control(p.control_pressed, p.text);
    visuals.widgets.open = control(p.control_hover, p.text);

    let mut style = (*ctx.style_of(theme)).clone();
    style.visuals = visuals;
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(11.0)),
        (TextStyle::Body, FontId::proportional(13.0)),
        (TextStyle::Button, FontId::proportional(13.0)),
        (TextStyle::Heading, semibold(17.0)),
        (TextStyle::Monospace, FontId::monospace(12.5)),
    ]
    .into();
    style.spacing.item_spacing = vec2(8.0, 4.0);
    style.spacing.button_padding = vec2(12.0, 4.0);
    style.spacing.interact_size = vec2(40.0, 28.0);
    style.spacing.menu_margin = Margin::same(4);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.combo_width = 112.0;
    style.spacing.icon_width = 16.0;
    style.spacing.icon_width_inner = 10.0;
    style.spacing.icon_spacing = 8.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.selectable_labels = false;

    ctx.set_style_of(theme, style);
    ctx.set_theme(theme);
}

/// Decodes the statically embedded `assets/trimram.png` into RGBA8 bytes,
/// optionally resizing it with a high-quality Lanczos3 filter.
pub fn logo_rgba(size: Option<u32>) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory_with_format(LOGO_PNG, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to decode embedded logo PNG: {e}"))?;
    let rgba = match size {
        Some(s) => img
            .resize_exact(s, s, image::imageops::FilterType::Lanczos3)
            .to_rgba8(),
        None => img.to_rgba8(),
    };
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

/// Returns the embedded TrimRAM icon for `ViewportBuilder::with_icon`.
pub fn window_icon() -> Option<egui::IconData> {
    let (rgba, width, height) = logo_rgba(Some(64)).ok()?;
    Some(egui::IconData {
        rgba,
        width,
        height,
    })
}

/// Paints the embedded TrimRAM PNG logo into `rect`, caching the GPU texture per `egui::Context`.
/// In dark mode, renders a clean light backing badge (`#EAECEF`, rounding 6px) so the charcoal
/// RAM silhouette stays sharp against dark surfaces.
pub fn paint_logo(ui: &egui::Ui, rect: Rect) {
    let ctx = ui.ctx();
    let key = Id::unique("trimram_logo_texture");
    let texture = ctx
        .data(|d| d.get_temp::<TextureHandle>(key))
        .or_else(|| {
            let (rgba, w, h) = logo_rgba(None).ok()?;
            let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let handle = ctx.load_texture("trimram_logo", image, TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
            Some(handle)
        });

    if let Some(tex) = texture {
        let image_rect = if ui.visuals().dark_mode {
            let radius = if rect.width() <= 20.0 {
                CornerRadius::same(4)
            } else {
                CornerRadius::same(RADIUS_PANEL)
            };
            ui.painter()
                .rect_filled(rect, radius, Color32::from_rgb(234, 236, 239));
            let pad = (rect.width() * 0.12).clamp(2.0, 4.0);
            rect.shrink(pad)
        } else {
            rect
        };
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(tex.id(), image_rect, uv, Color32::WHITE);
    }
}

/// Draws a neutral application tile used next to the target executable.
pub fn paint_app_glyph(painter: &egui::Painter, rect: Rect, p: &Palette, has_target: bool) {
    painter.rect_filled(rect, CornerRadius::same(RADIUS_CONTROL), p.surface_alt);
    painter.rect_stroke(
        rect,
        CornerRadius::same(RADIUS_CONTROL),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );

    let color = if has_target {
        p.text_secondary
    } else {
        p.border_strong
    };
    let window = Rect::from_center_size(rect.center(), vec2(18.0, 14.0));
    let stroke = Stroke::new(1.25, color);
    painter.rect_stroke(window, CornerRadius::same(2), stroke, StrokeKind::Inside);
    let bar_y = window.top() + 4.0;
    painter.line_segment(
        [pos2(window.left() + 1.0, bar_y), pos2(window.right() - 1.0, bar_y)],
        stroke,
    );
    for i in 0..3 {
        painter.circle_filled(pos2(window.left() + 3.0 + i as f32 * 2.5, window.top() + 2.0), 0.7, color);
    }
}
