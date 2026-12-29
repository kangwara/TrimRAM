//! Extracts the native Win32 icon (RGBA) and `VS_VERSIONINFO` metadata
//! (ProductName / FileDescription, FileVersion, CompanyName) from a `.exe` file,
//! with RAII cleanup for all GDI and icon handles.

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HDC, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

#[derive(Debug, Clone, Default)]
pub struct ExeMetadata {
    pub display_name: Option<String>,
    pub version: Option<String>,
    pub publisher: Option<String>,
}

pub struct ExeInfo {
    pub metadata: ExeMetadata,
    pub icon_rgba: Option<(Vec<u8>, u32, u32)>,
}

pub struct InstalledBrowser {
    pub name: String,
    pub path: String,
    pub icon_rgba: Option<(Vec<u8>, u32, u32)>,
}

/// Scans standard Windows install locations (`Program Files`, `Program Files (x86)`,
/// and `%LOCALAPPDATA%`) for popular browsers and extracts their native icons.
pub fn detect_installed_browsers() -> Vec<InstalledBrowser> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(val) = std::env::var_os(var) {
            let p = std::path::PathBuf::from(val);
            if p.is_dir()
                && !roots
                    .iter()
                    .any(|r| r.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy()))
            {
                roots.push(p);
            }
        }
    }

    let candidates: &[(&str, &str)] = &[
        ("Google Chrome", r"Google\Chrome\Application\chrome.exe"),
        ("Microsoft Edge", r"Microsoft\Edge\Application\msedge.exe"),
        ("Brave", r"BraveSoftware\Brave-Browser\Application\brave.exe"),
        ("Mozilla Firefox", r"Mozilla Firefox\firefox.exe"),
        ("Herond Browser", r"HerondLabs\Herond-Browser\Application\herond.exe"),
        ("Herond Browser", r"Herond\Application\herond.exe"),
        ("Opera", r"Opera\opera.exe"),
        ("Opera", r"Programs\Opera\opera.exe"),
        ("Opera GX", r"Programs\Opera GX\opera.exe"),
        ("Vivaldi", r"Vivaldi\Application\vivaldi.exe"),
        ("Waterfox", r"Waterfox\waterfox.exe"),
        ("LibreWolf", r"LibreWolf\librewolf.exe"),
        ("Zen Browser", r"Zen Browser\zen.exe"),
    ];

    let mut found = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    for (label, rel_path) in candidates {
        for root in &roots {
            let full = root.join(rel_path);
            if full.is_file() {
                let path_str = full.display().to_string();
                let key = path_str.to_ascii_lowercase();
                if seen_paths.insert(key) {
                    let meta = extract_exe_metadata(&path_str);
                    let display = meta.display_name.unwrap_or_else(|| (*label).to_owned());
                    let icon_rgba = extract_exe_icon(&path_str);
                    found.push(InstalledBrowser {
                        name: display,
                        path: path_str,
                        icon_rgba,
                    });
                }
            }
        }
    }

    found
}

// ---------------------------------------------------------------------------
// RAII wrappers for Win32 / GDI handles (preventing any resource leaks)
// ---------------------------------------------------------------------------

struct SafeIcon(HICON);

impl Drop for SafeIcon {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned icon returned by `SHGetFileInfoW`.
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

struct SafeGdiObj(HGDIOBJ);

impl Drop for SafeGdiObj {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned GDI bitmap from `GetIconInfo`.
            let _ = unsafe { DeleteObject(self.0) };
        }
    }
}

struct SafeScreenDc(HDC);

impl Drop for SafeScreenDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was acquired via `GetDC(None)`.
            let _ = unsafe { ReleaseDC(None, self.0) };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Loads both the native icon and version metadata for `exe_path`.
/// Never panics; missing or unreadable files gracefully return empty fields.
pub fn load_exe_info(exe_path: &str) -> ExeInfo {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() || !Path::new(trimmed).exists() {
        return ExeInfo {
            metadata: ExeMetadata::default(),
            icon_rgba: None,
        };
    }

    ExeInfo {
        metadata: extract_exe_metadata(trimmed),
        icon_rgba: extract_exe_icon(trimmed),
    }
}

/// Opens Windows Explorer with the given file highlighted.
pub fn open_in_explorer(exe_path: &str) {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() {
        return;
    }
    let arg = format!("/select,\"{trimmed}\"");
    let _ = Command::new("explorer.exe").raw_arg(arg).spawn();
}

/// Extracts the large icon from an `.exe` via `SHGetFileInfoW` and converts it to RGBA8.
fn extract_exe_icon(exe_path: &str) -> Option<(Vec<u8>, u32, u32)> {
    let wide = to_wide_null(exe_path);
    let mut sfi = SHFILEINFOW::default();

    // SAFETY: `wide` is null-terminated UTF-16 and `sfi` is a valid output struct.
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 || sfi.hIcon.is_invalid() {
        return None;
    }
    let icon = SafeIcon(sfi.hIcon);

    let mut icon_info = ICONINFO::default();
    // SAFETY: `icon.0` is valid and `icon_info` receives owned bitmap handles.
    if unsafe { GetIconInfo(icon.0, &mut icon_info) }.is_err() {
        return None;
    }
    let color_obj = SafeGdiObj(HGDIOBJ(icon_info.hbmColor.0));
    let mask_obj = SafeGdiObj(HGDIOBJ(icon_info.hbmMask.0));

    let bmp_for_size = if !color_obj.0.is_invalid() {
        color_obj.0
    } else if !mask_obj.0.is_invalid() {
        mask_obj.0
    } else {
        return None;
    };

    let mut bm = BITMAP::default();
    // SAFETY: Querying `BITMAP` metadata on a valid GDI bitmap handle.
    let got = unsafe {
        GetObjectW(
            bmp_for_size,
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }

    let w = bm.bmWidth as u32;
    let h = if color_obj.0.is_invalid() {
        // Monochrome icons pack AND+XOR masks vertically in hbmMask.
        (bm.bmHeight / 2).max(1) as u32
    } else {
        bm.bmHeight as u32
    };

    // SAFETY: Acquiring screen DC for `GetDIBits`, released by `SafeScreenDc`.
    let hdc = SafeScreenDc(unsafe { GetDC(None) });
    if hdc.0.is_invalid() {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // Top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let pixel_count = (w as usize).checked_mul(h as usize)?;
    let mut bgra = vec![0u8; pixel_count * 4];

    if color_obj.0.is_invalid() {
        return None;
    }

    // SAFETY: `bgra` has exact capacity `w * h * 4` for 32-bit top-down DIB.
    let scanlines = unsafe {
        GetDIBits(
            hdc.0,
            icon_info.hbmColor,
            0,
            h,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines == 0 {
        return None;
    }

    // Check if the icon has an all-zero alpha channel (legacy 24-bit/mask-based icon).
    let has_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
    if !has_alpha {
        if !mask_obj.0.is_invalid() {
            let mut mask_buf = vec![0u8; pixel_count * 4];
            let mut mask_bmi = bmi;
            // SAFETY: Reading mask bitmap into `mask_buf` of matching dimensions.
            let mask_lines = unsafe {
                GetDIBits(
                    hdc.0,
                    icon_info.hbmMask,
                    0,
                    h,
                    Some(mask_buf.as_mut_ptr().cast()),
                    &mut mask_bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines > 0 {
                for (px, mpx) in bgra.chunks_exact_mut(4).zip(mask_buf.chunks_exact(4)) {
                    // Black (0) in mask = opaque pixel; white (255) = transparent.
                    px[3] = if mpx[0] == 0 && mpx[1] == 0 && mpx[2] == 0 {
                        255
                    } else {
                        0
                    };
                }
            } else {
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        } else {
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    }

    // Convert BGRA -> RGBA in place.
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Some((bgra, w, h))
}

/// Extracts `ProductName` / `FileDescription`, `FileVersion`, and `CompanyName`
/// from the executable's `VS_VERSIONINFO` resource.
fn extract_exe_metadata(exe_path: &str) -> ExeMetadata {
    let wide = to_wide_null(exe_path);

    // SAFETY: `wide` is null-terminated UTF-16.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None) };
    if size == 0 {
        return ExeMetadata::default();
    }

    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` has exact length `size` returned by `GetFileVersionInfoSizeW`.
    if unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            Some(0),
            size,
            buf.as_mut_ptr().cast(),
        )
    }
    .is_err()
    {
        return ExeMetadata::default();
    }

    // Query translation table for language & codepage (fallback to US English Unicode).
    let (lang, codepage) = query_translation(&buf).unwrap_or((0x0409, 0x04B0));

    let product = query_version_string(&buf, lang, codepage, "ProductName");
    let desc = query_version_string(&buf, lang, codepage, "FileDescription");
    let file_ver = query_version_string(&buf, lang, codepage, "FileVersion");
    let prod_ver = query_version_string(&buf, lang, codepage, "ProductVersion");
    let company = query_version_string(&buf, lang, codepage, "CompanyName");

    ExeMetadata {
        display_name: product.or(desc),
        version: file_ver.or(prod_ver),
        publisher: company,
    }
}

fn query_translation(buf: &[u8]) -> Option<(u16, u16)> {
    let sub_block = to_wide_null(r"\VarFileInfo\Translation");
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len: u32 = 0;

    // SAFETY: `buf` contains valid version info data and `sub_block` is null-terminated.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr().cast(),
            PCWSTR(sub_block.as_ptr()),
            &mut ptr,
            &mut len,
        )
    };
    if !ok.as_bool() || ptr.is_null() || len < 4 {
        return None;
    }

    // SAFETY: `ptr` points to at least 4 bytes (two u16 values: lang, codepage) inside `buf`.
    let pair = unsafe { std::slice::from_raw_parts(ptr as *const u16, 2) };
    Some((pair[0], pair[1]))
}

fn query_version_string(buf: &[u8], lang: u16, codepage: u16, key: &str) -> Option<String> {
    let sub_block = to_wide_null(&format!(r"\StringFileInfo\{lang:04X}{codepage:04X}\{key}"));
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len: u32 = 0;

    // SAFETY: `buf` contains valid version info data and `sub_block` is null-terminated.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr().cast(),
            PCWSTR(sub_block.as_ptr()),
            &mut ptr,
            &mut len,
        )
    };
    if !ok.as_bool() || ptr.is_null() || len == 0 {
        return None;
    }

    // SAFETY: `ptr` points to `len` UTF-16 code units inside `buf`.
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..nul_pos]).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}
