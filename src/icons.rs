//! Lightweight static monochrome UI icons (24-grid Kubai Line style, 32x32 PNGs).
//! Decoded once into `egui::TextureHandle` on startup and tinted dynamically per theme/state.

use eframe::egui::{self, Button, Color32, ColorImage, TextureHandle, TextureId, TextureOptions, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum UiIcon {
    Settings = 0,
    Sliders = 1,
    History = 2,
    Pause = 3,
    Play = 4,
    LogOut = 5,
    RotateCw = 6,
    BookOpen = 7,
    Bug = 8,
    Info = 9,
    Gauge = 10,
    Layers = 11,
    Globe = 12,
    Zap = 13,
    FolderOpen = 14,
    Download = 15,
    Upload = 16,
}

const ICON_COUNT: usize = 17;

const ICON_ASSETS: [(UiIcon, &str, &[u8]); ICON_COUNT] = [
    (UiIcon::Settings, "icon_settings", include_bytes!("../assets/icons/settings.png")),
    (UiIcon::Sliders, "icon_sliders", include_bytes!("../assets/icons/sliders.png")),
    (UiIcon::History, "icon_history", include_bytes!("../assets/icons/history.png")),
    (UiIcon::Pause, "icon_pause", include_bytes!("../assets/icons/pause.png")),
    (UiIcon::Play, "icon_play", include_bytes!("../assets/icons/play.png")),
    (UiIcon::LogOut, "icon_log_out", include_bytes!("../assets/icons/log-out.png")),
    (UiIcon::RotateCw, "icon_rotate_cw", include_bytes!("../assets/icons/rotate-cw.png")),
    (UiIcon::BookOpen, "icon_book_open", include_bytes!("../assets/icons/book-open.png")),
    (UiIcon::Bug, "icon_bug", include_bytes!("../assets/icons/bug.png")),
    (UiIcon::Info, "icon_info", include_bytes!("../assets/icons/info.png")),
    (UiIcon::Gauge, "icon_gauge", include_bytes!("../assets/icons/gauge.png")),
    (UiIcon::Layers, "icon_layers", include_bytes!("../assets/icons/layers.png")),
    (UiIcon::Globe, "icon_globe", include_bytes!("../assets/icons/globe.png")),
    (UiIcon::Zap, "icon_zap", include_bytes!("../assets/icons/zap.png")),
    (UiIcon::FolderOpen, "icon_folder_open", include_bytes!("../assets/icons/folder-open.png")),
    (UiIcon::Download, "icon_download", include_bytes!("../assets/icons/download.png")),
    (UiIcon::Upload, "icon_upload", include_bytes!("../assets/icons/upload.png")),
];

pub struct IconCache {
    textures: [Option<TextureHandle>; ICON_COUNT],
}

impl IconCache {
    /// Decodes and uploads all monochrome UI icons once (~68 KB GPU texture memory total).
    pub fn load(ctx: &egui::Context) -> Self {
        let mut textures: [Option<TextureHandle>; ICON_COUNT] = std::array::from_fn(|_| None);
        for (icon, name, bytes) in ICON_ASSETS {
            if let Ok(decoded) = image::load_from_memory(bytes) {
                let rgba = decoded.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                textures[icon as usize] =
                    Some(ctx.load_texture(name, color_image, TextureOptions::LINEAR));
            }
        }
        Self { textures }
    }

    pub fn texture_id(&self, icon: UiIcon) -> Option<TextureId> {
        self.textures[icon as usize].as_ref().map(|t| t.id())
    }

    pub fn image(&self, icon: UiIcon, size: f32, tint: Color32) -> Option<egui::Image<'_>> {
        self.textures[icon as usize]
            .as_ref()
            .map(|tex| egui::Image::new(tex).fit_to_exact_size(vec2(size, size)).tint(tint))
    }

    /// Creates a standard button with a leading monochrome outline icon tinted to `tint`.
    pub fn button<'a>(&'a self, icon: UiIcon, label: &'a str, size: f32, tint: Color32) -> Button<'a> {
        if let Some(img) = self.image(icon, size, tint) {
            Button::new((img, label))
        } else {
            Button::new(label)
        }
    }
}
