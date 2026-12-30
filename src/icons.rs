use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tiny_skia::Pixmap;

const SIZES: &[&str] = &[
    "48x48", "64x64", "32x32", "128x128", "96x96", "24x24", "22x22", "16x16", "256x256", "512x512",
];
const SVG_SIZES: &[&str] = &["64x64", "48x48", "scalable", "128x128", "32x32", "22x22"];
const CONTEXTS: &[&str] = &[
    "apps",
    "status",
    "panel",
    "devices",
    "places",
    "actions",
    "notifications",
    "mimetypes",
];
const PREFERRED_THEMES: &[&str] = &[
    "hicolor",
    "Papirus",
    "Papirus-Dark",
    "Adwaita",
    "Yaru",
    "gnome",
    "desktop-base",
    "default",
];

fn icon_bases(theme_path: &str) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if !theme_path.is_empty() {
        bases.push(PathBuf::from(theme_path));
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME") {
        bases.push(PathBuf::from(xdg).join("icons"));
    }
    if let Some(home) = env::var_os("HOME") {
        bases.push(PathBuf::from(&home).join(".local/share/icons"));
        bases.push(PathBuf::from(&home).join(".icons"));
    }
    match env::var_os("XDG_DATA_DIRS") {
        Some(dirs) => {
            for p in env::split_paths(&dirs) {
                bases.push(p.join("icons"));
            }
        }
        None => {
            bases.push(PathBuf::from("/usr/local/share/icons"));
            bases.push(PathBuf::from("/usr/share/icons"));
        }
    }
    // Flatpak exports.
    bases.push(PathBuf::from("/var/lib/flatpak/exports/share/icons"));
    if let Some(home) = env::var_os("HOME") {
        bases.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/icons"));
    }
    bases
}

/// Load an application icon by desktop `Icon=` value: either an absolute path
/// (PNG/SVG, extension optional) or an icon theme name.
pub fn load_icon(name_or_path: &str, target: u32) -> Option<Pixmap> {
    let trimmed = name_or_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        let candidates = [
            PathBuf::from(trimmed),
            PathBuf::from(format!("{trimmed}.png")),
            PathBuf::from(format!("{trimmed}.svg")),
        ];
        for candidate in candidates {
            if candidate.is_file() {
                if let Some(px) = read_icon_file(&candidate, target) {
                    return Some(px);
                }
            }
        }
        return None;
    }
    lookup_theme_icon(trimmed, "", target)
}

/// Look up an icon in the icon themes (PNG first, SVG rendered via rsvg-convert).
pub fn lookup_theme_icon(icon_name: &str, theme_path: &str, target: u32) -> Option<Pixmap> {
    let mut names = vec![icon_name.to_string()];
    if let Some(stripped) = icon_name.strip_suffix("-symbolic") {
        if !stripped.is_empty() {
            names.push(stripped.to_string());
        }
    }

    for name in &names {
        let mut svg_candidate: Option<PathBuf> = None;
        for base in icon_bases(theme_path) {
            if !base.is_dir() {
                continue;
            }
            // Theme directories sorted by preference (hicolor, Papirus, ...).
            let mut theme_dirs: Vec<(usize, PathBuf)> = Vec::new();
            if !theme_path.is_empty() && &base == &PathBuf::from(theme_path) {
                // IconThemePath itself is a theme root.
                theme_dirs.push((0, base.clone()));
            }
            if let Ok(entries) = fs::read_dir(&base) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        if let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) {
                            let rank = PREFERRED_THEMES
                                .iter()
                                .position(|t| *t == dir_name)
                                .unwrap_or(PREFERRED_THEMES.len());
                            theme_dirs.push((rank, path));
                        }
                    }
                }
            }
            theme_dirs.sort_by_key(|(rank, _)| *rank);

            for (_, theme_dir) in &theme_dirs {
                for size in SIZES {
                    for ctx in CONTEXTS {
                        let path = theme_dir.join(size).join(ctx).join(format!("{name}.png"));
                        if let Some(px) = read_png(&path, target) {
                            return Some(px);
                        }
                    }
                }
                if svg_candidate.is_none() {
                    'svg: for size in SVG_SIZES {
                        for ctx in CONTEXTS {
                            let path = theme_dir.join(size).join(ctx).join(format!("{name}.svg"));
                            if path.is_file() {
                                svg_candidate = Some(path);
                                break 'svg;
                            }
                        }
                    }
                }
            }
        }
        if let Some(svg) = svg_candidate {
            if let Some(px) = render_svg(&svg, target.max(64)) {
                return Some(scale_pixmap(&px, target));
            }
        }
    }
    None
}

fn read_png(path: &Path, target: u32) -> Option<Pixmap> {
    let bytes = fs::read(path).ok()?;
    let px = Pixmap::decode_png(&bytes).ok()?;
    Some(scale_pixmap(&px, target))
}

fn read_icon_file(path: &Path, target: u32) -> Option<Pixmap> {
    let bytes = fs::read(path).ok()?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let px = Pixmap::decode_png(&bytes).ok()?;
        return Some(scale_pixmap(&px, target));
    }
    if bytes.iter().take(256).any(|&b| b == b'<') {
        return render_svg(path, target.max(64)).map(|px| scale_pixmap(&px, target));
    }
    None
}

/// Rasterize an SVG icon with rsvg-convert (when installed).
fn render_svg(path: &Path, size: u32) -> Option<Pixmap> {
    let out = Command::new("rsvg-convert")
        .args([
            "-w",
            &size.to_string(),
            "-h",
            &size.to_string(),
            "-f",
            "png",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Pixmap::decode_png(&out.stdout).ok()
}

/// Convert a StatusNotifierItem IconPixmap (ARGB32, network byte order,
/// premultiplied) into a tiny-skia pixmap (premultiplied RGBA).
pub fn pixmap_from_argb(w: u32, h: u32, data: &[u8]) -> Option<Pixmap> {
    let mut px = Pixmap::new(w, h)?;
    let dst = px.data_mut();
    for i in 0..(w as usize * h as usize) {
        let s = i * 4;
        if s + 3 >= data.len() {
            break;
        }
        dst[s] = data[s + 1];
        dst[s + 1] = data[s + 2];
        dst[s + 2] = data[s + 3];
        dst[s + 3] = data[s];
    }
    Some(px)
}

/// Bilinear resize of a premultiplied RGBA pixmap to a square target size.
pub fn scale_pixmap(src: &Pixmap, target: u32) -> Pixmap {
    let (sw, sh) = (src.width(), src.height());
    let target = target.max(1);
    if sw == target && sh == target {
        return src.clone();
    }
    if sw == 0 || sh == 0 {
        return src.clone();
    }
    let Some(mut dst) = Pixmap::new(target, target) else {
        return src.clone();
    };
    let sdata = src.data();
    let ddata = dst.data_mut();
    let tw = target as usize;
    let (sw, sh) = (sw as usize, sh as usize);
    for y in 0..tw {
        let fy = (((y as f32 + 0.5) * sh as f32 / target as f32) - 0.5).clamp(0.0, sh as f32 - 1.0);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;
        for x in 0..tw {
            let fx =
                (((x as f32 + 0.5) * sw as f32 / target as f32) - 0.5).clamp(0.0, sw as f32 - 1.0);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f32;
            let di = (y * tw + x) * 4;
            for c in 0..4 {
                let p00 = sdata[(y0 * sw + x0) * 4 + c] as f32;
                let p10 = sdata[(y0 * sw + x1) * 4 + c] as f32;
                let p01 = sdata[(y1 * sw + x0) * 4 + c] as f32;
                let p11 = sdata[(y1 * sw + x1) * 4 + c] as f32;
                let top = p00 + (p10 - p00) * wx;
                let bottom = p01 + (p11 - p01) * wx;
                ddata[di + c] = (top + (bottom - top) * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_pixmaps_to_target_size() {
        let src = Pixmap::new(22, 22).unwrap();
        let out = scale_pixmap(&src, 16);
        assert_eq!((out.width(), out.height()), (16, 16));
        let same = scale_pixmap(&out, 16);
        assert_eq!((same.width(), same.height()), (16, 16));
    }

    #[test]
    fn converts_argb_pixmap() {
        let data = [0x80u8, 0x40, 0x20, 0x10];
        let px = pixmap_from_argb(1, 1, &data).unwrap();
        assert_eq!(&px.data()[..4], &[0x40, 0x20, 0x10, 0x80]);
    }

    #[test]
    fn empty_icon_name_yields_none() {
        assert!(load_icon("", 48).is_none());
        assert!(load_icon("/nonexistent/icon/path", 48).is_none());
    }
}
