//! GNOME-style login / lock screen UI: wallpaper backdrop, top bar with clock
//! and power menu, user avatar + full name, password field with submit arrow.

use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, Timelike};
use cosmic_text::Weight;
use tiny_skia::{Paint, Pixmap, PixmapPaint, Transform};

use crate::bar::{Action, Hit, HitActions};
use crate::config::{Config, LockConfig, Palette, Rgba};
use crate::render::Renderer;

const WEEKDAYS_ES: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];
const MONTHS_ES: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockStatus {
    Idle,
    Checking,
    Error(String),
}

pub struct LockUi {
    pub username: String,
    pub full_name: String,
    pub password: String,
    pub status: LockStatus,
    /// Index of the selected entry while the power menu is open.
    pub power_menu: Option<usize>,
    pub clock: String,
}

impl LockUi {
    pub fn new(username: String, full_name: String) -> Self {
        Self {
            username,
            full_name,
            password: String::new(),
            status: LockStatus::Idle,
            power_menu: None,
            clock: current_clock_text(),
        }
    }

    pub fn refresh_clock(&mut self) -> bool {
        let text = current_clock_text();
        if text != self.clock {
            self.clock = text;
            true
        } else {
            false
        }
    }

    pub fn type_char(&mut self, c: char) {
        if matches!(self.status, LockStatus::Error(_)) {
            self.status = LockStatus::Idle;
        }
        self.password.push(c);
    }

    pub fn backspace(&mut self) {
        if matches!(self.status, LockStatus::Error(_)) {
            self.status = LockStatus::Idle;
        }
        self.password.pop();
    }
}

/// Top-bar clock text, e.g. "mié 31 dic  11:25".
pub fn current_clock_text() -> String {
    let now = Local::now();
    let wd = WEEKDAYS_ES[now.weekday().num_days_from_monday() as usize];
    let mo = MONTHS_ES[(now.month() - 1) as usize];
    format!(
        "{} {} {}  {:02}:{:02}",
        wd,
        now.day(),
        mo,
        now.hour(),
        now.minute()
    )
}

/// A local account entry from /etc/passwd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    pub username: String,
    pub full_name: String,
    pub home: PathBuf,
    pub shell: String,
    pub uid: u32,
}

fn parse_passwd_line(line: &str) -> Option<UserInfo> {
    let mut it = line.split(':');
    let username = it.next()?;
    let _pw = it.next()?;
    let uid: u32 = it.next()?.parse().ok()?;
    let _gid = it.next()?;
    let gecos = it.next().unwrap_or("");
    let home = PathBuf::from(it.next()?);
    let shell = it.next().unwrap_or("").to_string();
    if username.is_empty() {
        return None;
    }
    let full = gecos.split(',').next().unwrap_or("").trim();
    let full_name = if full.is_empty() {
        username.to_string()
    } else {
        full.to_string()
    };
    Some(UserInfo {
        username: username.to_string(),
        full_name,
        home,
        shell,
        uid,
    })
}

fn user_from_passwd_text(text: &str, username: &str) -> Option<UserInfo> {
    text.lines()
        .filter_map(parse_passwd_line)
        .find(|u| u.username == username)
}

fn is_regular_user(user: &UserInfo) -> bool {
    let shell = Path::new(&user.shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    (1000..60000).contains(&user.uid)
        && !matches!(shell, "nologin" | "false" | "sync" | "shutdown" | "halt")
}

fn default_regular_user_in(text: &str) -> Option<UserInfo> {
    let mut users: Vec<UserInfo> = text
        .lines()
        .filter_map(parse_passwd_line)
        .filter(is_regular_user)
        .collect();
    users.sort_by_key(|u| u.uid);
    users.into_iter().next()
}

/// Look up a local account in /etc/passwd.
pub fn passwd_user(username: &str) -> Option<UserInfo> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    user_from_passwd_text(&text, username)
}

/// First regular human account (uid 1000..60000, usable login shell).
pub fn default_regular_user() -> Option<UserInfo> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    default_regular_user_in(&text)
}

/// (username, full display name) for the current user (GECOS name from /etc/passwd).
pub fn user_identity() -> (String, String) {
    let username = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "usuario".to_string());
    let full = passwd_user(&username)
        .map(|u| u.full_name)
        .unwrap_or_else(|| username.clone());
    (username, full)
}

/// Power menu entries of the lock screen (key, label, icon).
pub const LOCK_POWER_ITEMS: [(&str, &str, &str); 3] = [
    ("suspend", "Suspender", "󰒲"),
    ("reboot", "Reiniciar", "󰜉"),
    ("shutdown", "Apagar", ""),
];

pub fn lock_power_command(cfg: &Config, key: &str) -> String {
    crate::popup::power_command(cfg, key)
}

/// Choose the smallest DCT scale whose dimensions still cover the target
/// (or None to decode at full size).
fn jpeg_cover_scale(
    w: usize,
    h: usize,
    target_w: usize,
    target_h: usize,
) -> Option<zune_jpeg::JpegScale> {
    use zune_jpeg::JpegScale;
    // (scale, numerator, denominator), smallest first.
    const CANDIDATES: [(JpegScale, usize, usize); 7] = [
        (JpegScale::Eighth, 1, 8),
        (JpegScale::Quarter, 1, 4),
        (JpegScale::ThreeEighths, 3, 8),
        (JpegScale::Half, 1, 2),
        (JpegScale::FiveEighths, 5, 8),
        (JpegScale::ThreeQuarters, 3, 4),
        (JpegScale::SevenEighths, 7, 8),
    ];
    for (scale, num, den) in CANDIDATES {
        let sw = (w * num).div_ceil(den);
        let sh = (h * num).div_ceil(den);
        if sw >= target_w && sh >= target_h {
            return Some(scale);
        }
    }
    None
}

/// Decode a PNG or JPEG image (pure Rust: tiny-skia / zune-jpeg) into RGBA.
/// JPEGs larger than the target are decoded at a reduced DCT scale so big
/// 4K wallpapers stay fast and low-memory.
fn decode_image(bytes: &[u8], target_w: u32, target_h: u32) -> Option<Pixmap> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Pixmap::decode_png(bytes).ok();
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut dec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(bytes));
        dec.decode_headers().ok()?;
        let info = dec.info()?;
        let (ow, oh) = (info.width as usize, info.height as usize);
        let scale = jpeg_cover_scale(ow, oh, target_w as usize, target_h as usize);
        if let Some(scale) = scale {
            let opts = dec.options().clone().jpeg_set_scale(Some(scale));
            dec.set_options(opts);
        }
        let (w, h) = if let Some(scale) = scale {
            dec.scaled_dimensions(scale)?
        } else {
            (ow, oh)
        };
        let pixels = dec.decode().ok()?;
        let (w, h) = (w as u32, h as u32);
        let count = (w as usize).checked_mul(h as usize)?;
        let mut pm = Pixmap::new(w, h)?;
        let dst = pm.data_mut();
        if pixels.len() == count * 3 {
            for i in 0..count {
                dst[i * 4] = pixels[i * 3];
                dst[i * 4 + 1] = pixels[i * 3 + 1];
                dst[i * 4 + 2] = pixels[i * 3 + 2];
                dst[i * 4 + 3] = 255;
            }
            return Some(pm);
        }
        if pixels.len() == count * 4 {
            dst.copy_from_slice(&pixels[..count * 4]);
            return Some(pm);
        }
        return None;
    }
    None
}

/// Load a PNG/JPEG wallpaper scaled to cover (width, height) and dimmed so
/// the lock UI stays readable (GNOME-like).
pub fn load_wallpaper(path: &str, width: u32, height: u32) -> Option<Pixmap> {
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let src = decode_image(&bytes, width, height)?;
    let (sw, sh) = (src.width() as f32, src.height() as f32);
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let (dw, dh) = (width as f32, height as f32);
    let scale = (dw / sw).max(dh / sh);
    let tx = (dw - sw * scale) / 2.0;
    let ty = (dh - sh * scale) / 2.0;

    let mut out = Pixmap::new(width, height)?;
    out.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 255));
    let paint = PixmapPaint {
        quality: tiny_skia::FilterQuality::Bilinear,
        opacity: 1.0,
        blend_mode: tiny_skia::BlendMode::SourceOver,
    };
    out.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &paint,
        Transform::from_row(scale, 0.0, 0.0, scale, tx, ty),
        None,
    );

    // Darken the wallpaper (and keep it slightly desaturated dark) for contrast.
    let mut dim = Paint::default();
    dim.set_color(tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, 0.42)?);
    dim.anti_alias = false;
    let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, dw, dh)?;
    out.fill_rect(rect, &dim, Transform::identity(), None);
    Some(out)
}

/// Avatar diameter (px) for an output of the given height.
pub fn avatar_size(height: u32) -> u32 {
    let s = (height as f32 / 1080.0).clamp(0.8, 1.6);
    (108.0 * s).round().max(1.0) as u32
}

fn avatar_path_in(
    cfg: &LockConfig,
    username: &str,
    home: Option<&Path>,
    accounts_dir: &Path,
) -> Option<String> {
    if let Some(p) = &cfg.avatar {
        let p = p.trim();
        if !p.is_empty() && Path::new(p).is_file() {
            return Some(p.to_string());
        }
    }
    // GNOME / AccountsService avatar (the one GDM shows).
    let accounts = accounts_dir.join(username);
    if accounts.is_file() {
        return Some(accounts.to_string_lossy().into_owned());
    }
    // Standard face files.
    if let Some(home) = home {
        for name in [".face", ".face.icon"] {
            let cand = home.join(name);
            if cand.is_file() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Resolve the avatar image path: config -> AccountsService -> ~/.face(.icon).
pub fn avatar_path(cfg: &LockConfig, username: &str) -> Option<String> {
    // Resolve the target user's home from /etc/passwd: in the greeter the
    // process runs as the greeter account, but ~/.face belongs to the user.
    let home = passwd_user(username)
        .map(|u| u.home)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    avatar_path_in(
        cfg,
        username,
        home.as_deref(),
        Path::new("/var/lib/AccountsService/icons"),
    )
}

/// Fade the borders of a square pixmap to a transparent circle (premultiplied).
fn circular_mask(px: &mut Pixmap) {
    let w = px.width() as usize;
    let h = px.height() as usize;
    if w == 0 || h == 0 {
        return;
    }
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = w.min(h) as f32 / 2.0 - 0.5;
    let data = px.data_mut();
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = (r - d + 0.5).clamp(0.0, 1.0);
            let i = (y * w + x) * 4;
            if cov <= 0.0 {
                data[i..i + 4].fill(0);
            } else if cov < 1.0 {
                for c in 0..4 {
                    data[i + c] = (data[i + c] as f32 * cov).round() as u8;
                }
            }
        }
    }
}

/// Load the user avatar as a circular, `size`×`size` pixmap (PNG/JPEG).
pub fn load_avatar(cfg: &LockConfig, username: &str, size: u32) -> Option<Pixmap> {
    let path = avatar_path(cfg, username)?;
    let bytes = std::fs::read(path).ok()?;
    let src = decode_image(&bytes, size, size)?;
    let mut out = crate::icons::scale_pixmap(&src, size);
    circular_mask(&mut out);
    Some(out)
}

// ---------------------------------------------------------------------------
// Drawing helpers (same text/icon conventions as the bar and popups)
// ---------------------------------------------------------------------------

fn on_color(pal: &Palette) -> Rgba {
    let a = pal.accent;
    let luma = 0.299 * a.r as f32 + 0.587 * a.g as f32 + 0.114 * a.b as f32;
    if luma > 150.0 {
        Rgba::rgb(pal.bg.r, pal.bg.g, pal.bg.b)
    } else {
        Rgba::rgb(pal.fg.r, pal.fg.g, pal.fg.b)
    }
}

fn icon_size_for(cfg: &Config, size: f32) -> f32 {
    if cfg.bar.font_size > 0.0 {
        cfg.bar.icon_size() * size / cfg.bar.font_size
    } else {
        size
    }
}

#[allow(clippy::too_many_arguments)]
fn text(
    renderer: &mut Renderer,
    cfg: &Config,
    x: f32,
    y_center: f32,
    text: &str,
    size: f32,
    weight: Weight,
    color: Rgba,
) -> f32 {
    renderer.draw_rich(
        x,
        y_center,
        text,
        size,
        icon_size_for(cfg, size),
        weight,
        color,
    )
}

fn measure(renderer: &mut Renderer, cfg: &Config, text: &str, size: f32, weight: Weight) -> f32 {
    renderer.measure_rich(text, size, icon_size_for(cfg, size), weight)
}

fn truncate_to_width(
    renderer: &mut Renderer,
    cfg: &Config,
    text: &str,
    size: f32,
    weight: Weight,
    max_w: f32,
) -> String {
    if measure(renderer, cfg, text, size, weight) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let candidate = format!("{out}{ch}…");
        if measure(renderer, cfg, &candidate, size, weight) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Render the lock / login screen. Returns the clickable regions.
/// `has_wallpaper` tells whether the pixmap already has the backdrop drawn;
/// `avatar` is an optional circular avatar already sized to `avatar_size(h)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_lock_screen(
    renderer: &mut Renderer,
    cfg: &Config,
    ui: &LockUi,
    avatar: Option<&Pixmap>,
    w: u32,
    h: u32,
    has_wallpaper: bool,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let s = (hf / 1080.0).clamp(0.8, 1.6);
    let fs = (cfg.bar.font_size as f32 * s).max(10.0);
    let mut hits = Vec::new();

    if !has_wallpaper {
        // Plain solid graphite colour (no pattern or circles).
        renderer.fill_rect(0.0, 0.0, wf, hf, Rgba::rgb(pal.bg.r, pal.bg.g, pal.bg.b));
    }

    // ----- Top bar -----
    let bar_h = (42.0 * s).round();
    renderer.fill_rect(0.0, 0.0, wf, bar_h, Rgba::rgb(0, 0, 0).with_alpha(95));
    renderer.fill_rect(0.0, bar_h - 1.0, wf, 1.0, pal.border.with_alpha(120));
    let bar_cy = bar_h / 2.0;

    // Centered clock.
    let clock_size = fs + 1.0;
    let cw = measure(renderer, cfg, &ui.clock, clock_size, Weight::NORMAL);
    text(
        renderer,
        cfg,
        (wf - cw) / 2.0,
        bar_cy,
        &ui.clock,
        clock_size,
        Weight::NORMAL,
        pal.fg,
    );

    // Power button on the right.
    let btn_cx = wf - 30.0 * s;
    let power_color = if ui.power_menu.is_some() {
        pal.accent
    } else {
        pal.fg
    };
    let icon = "";
    let iw = measure(renderer, cfg, icon, fs + 2.0, Weight::NORMAL);
    text(
        renderer,
        cfg,
        btn_cx - iw / 2.0,
        bar_cy,
        icon,
        fs + 2.0,
        Weight::NORMAL,
        power_color,
    );
    hits.push(Hit {
        x: btn_cx - 22.0 * s,
        y: 0.0,
        w: 44.0 * s,
        h: bar_h,
        actions: HitActions {
            click: Some(Action::LockPowerMenu),
            ..Default::default()
        },
    });

    // ----- Center block: avatar, name, password field -----
    let cx = wf / 2.0;
    let avatar_d = avatar_size(h) as f32;
    let avatar_cy = hf * 0.365;
    if let Some(av) = avatar {
        let av_w = av.width() as f32;
        renderer.draw_pixmap(
            av,
            (cx - av_w / 2.0).round() as i32,
            (avatar_cy - av_w / 2.0).round() as i32,
        );
    } else {
        renderer.fill_round_rect(
            cx - avatar_d / 2.0,
            avatar_cy - avatar_d / 2.0,
            avatar_d,
            avatar_d,
            avatar_d / 2.0,
            Rgba::rgb(0, 0, 0).with_alpha(120),
        );
        // Person silhouette glyph, centered in the avatar circle.
        let avatar_glyph = "󰀄";
        let glyph_size = 44.0 * s;
        let gw = measure(renderer, cfg, avatar_glyph, glyph_size, Weight::NORMAL);
        text(
            renderer,
            cfg,
            cx - gw / 2.0,
            avatar_cy,
            avatar_glyph,
            glyph_size,
            Weight::NORMAL,
            pal.fg,
        );
    }
    renderer.stroke_round_rect(
        cx - avatar_d / 2.0,
        avatar_cy - avatar_d / 2.0,
        avatar_d,
        avatar_d,
        avatar_d / 2.0,
        2.0,
        pal.accent.with_alpha(200),
    );

    // Full name.
    let name_cy = avatar_cy + avatar_d / 2.0 + 30.0 * s;
    let name_size = fs + 2.0;
    let name = truncate_to_width(
        renderer,
        cfg,
        &ui.full_name,
        name_size,
        Weight::BOLD,
        wf * 0.8,
    );
    let nw = measure(renderer, cfg, &name, name_size, Weight::BOLD);
    text(
        renderer,
        cfg,
        cx - nw / 2.0,
        name_cy,
        &name,
        name_size,
        Weight::BOLD,
        pal.fg,
    );

    // Password field.
    let field_w = (340.0 * s).clamp(260.0, wf * 0.6);
    let field_h = 46.0 * s;
    let field_x = cx - field_w / 2.0;
    let field_y = name_cy + 24.0 * s;
    let field_r = 12.0 * s;
    let text_cy = field_y + field_h / 2.0;
    let (border_color, border_w) = match &ui.status {
        LockStatus::Idle => (pal.border, 1.0),
        LockStatus::Checking => (pal.accent, 1.0),
        LockStatus::Error(_) => (pal.urgent, 2.0),
    };
    renderer.fill_round_rect(
        field_x,
        field_y,
        field_w,
        field_h,
        field_r,
        Rgba::rgb(0, 0, 0).with_alpha(140),
    );
    renderer.stroke_round_rect(
        field_x,
        field_y,
        field_w,
        field_h,
        field_r,
        border_w,
        border_color,
    );

    let arrow_d = 32.0 * s;
    let arrow_cx = field_x + field_w - 8.0 * s - arrow_d / 2.0;
    let arrow_cy = text_cy;
    let text_area_w = field_w - 24.0 * s - arrow_d - 10.0 * s;

    if ui.password.is_empty() {
        text(
            renderer,
            cfg,
            field_x + 18.0 * s,
            text_cy,
            "Contraseña",
            fs,
            Weight::NORMAL,
            pal.muted,
        );
    } else {
        let dot_d = 7.0 * s;
        let step = 12.0 * s;
        let max_dots = ((text_area_w / step).floor() as usize).max(1);
        let n = ui.password.chars().count().min(max_dots);
        let mut dx = field_x + 18.0 * s;
        for _ in 0..n {
            renderer.fill_round_rect(dx, text_cy - dot_d / 2.0, dot_d, dot_d, dot_d / 2.0, pal.fg);
            dx += step;
        }
        if ui.status != LockStatus::Checking {
            renderer.fill_rect(dx + 1.0, text_cy - 8.0 * s, 2.0, 16.0 * s, pal.accent);
        }
    }

    // Submit arrow (inside the field, right side).
    let can_submit = !ui.password.is_empty() && ui.status != LockStatus::Checking;
    let arrow_bg = if can_submit {
        pal.accent
    } else {
        pal.surface_hi.with_alpha(170)
    };
    renderer.fill_round_rect(
        arrow_cx - arrow_d / 2.0,
        arrow_cy - arrow_d / 2.0,
        arrow_d,
        arrow_d,
        arrow_d / 2.0,
        arrow_bg,
    );
    let arrow_color = if can_submit { on_color(pal) } else { pal.faint };
    let arrow_glyph = "󰁔";
    let aw = measure(renderer, cfg, arrow_glyph, fs, Weight::NORMAL);
    text(
        renderer,
        cfg,
        arrow_cx - aw / 2.0,
        arrow_cy,
        arrow_glyph,
        fs,
        Weight::NORMAL,
        arrow_color,
    );
    hits.push(Hit {
        x: arrow_cx - arrow_d / 2.0 - 4.0,
        y: arrow_cy - arrow_d / 2.0 - 4.0,
        w: arrow_d + 8.0,
        h: arrow_d + 8.0,
        actions: HitActions {
            click: Some(Action::LockSubmit),
            ..Default::default()
        },
    });

    // Status / error line under the field.
    let status_cy = field_y + field_h + 22.0 * s;
    match &ui.status {
        LockStatus::Idle => {}
        LockStatus::Checking => {
            let msg = "Comprobando…";
            let mw = measure(renderer, cfg, msg, fs, Weight::NORMAL);
            text(
                renderer,
                cfg,
                cx - mw / 2.0,
                status_cy,
                msg,
                fs,
                Weight::NORMAL,
                pal.muted,
            );
        }
        LockStatus::Error(msg) => {
            let msg = truncate_to_width(renderer, cfg, msg, fs, Weight::NORMAL, wf * 0.8);
            let mw = measure(renderer, cfg, &msg, fs, Weight::NORMAL);
            text(
                renderer,
                cfg,
                cx - mw / 2.0,
                status_cy,
                &msg,
                fs,
                Weight::NORMAL,
                pal.urgent,
            );
        }
    }

    // ----- Power menu (top right, under the power button) -----
    if let Some(selected) = ui.power_menu {
        let menu_w = 214.0 * s;
        let row_h = 38.0 * s;
        let pad = 6.0 * s;
        let menu_h = pad * 2.0 + row_h * LOCK_POWER_ITEMS.len() as f32;
        let menu_x = (wf - 12.0 * s - menu_w).max(8.0);
        let menu_y = bar_h + 8.0 * s;
        let radius = 8.0 * s;
        renderer.fill_round_rect(
            menu_x,
            menu_y,
            menu_w,
            menu_h,
            radius,
            Rgba::rgb(pal.bg.r, pal.bg.g, pal.bg.b),
        );
        renderer.stroke_round_rect(menu_x, menu_y, menu_w, menu_h, radius, 1.0, pal.border);
        let sel = selected.min(LOCK_POWER_ITEMS.len() - 1);
        for (i, (key, label, icon)) in LOCK_POWER_ITEMS.iter().enumerate() {
            let y = menu_y + pad + i as f32 * row_h;
            let cy = y + row_h / 2.0;
            let is_sel = i == sel;
            let color = if is_sel {
                renderer.fill_round_rect(
                    menu_x + 4.0,
                    y + 1.0,
                    menu_w - 8.0,
                    row_h - 2.0,
                    6.0 * s,
                    pal.accent,
                );
                on_color(pal)
            } else {
                pal.fg
            };
            let weight = if is_sel { Weight::BOLD } else { Weight::NORMAL };
            text(
                renderer,
                cfg,
                menu_x + 14.0 * s,
                cy,
                icon,
                fs,
                weight,
                color,
            );
            text(
                renderer,
                cfg,
                menu_x + 40.0 * s,
                cy,
                label,
                fs,
                weight,
                color,
            );
            hits.push(Hit {
                x: menu_x + 4.0,
                y,
                w: menu_w - 8.0,
                h: row_h,
                actions: HitActions {
                    click: Some(Action::LockPowerCommand(lock_power_command(cfg, key))),
                    ..Default::default()
                },
            });
        }
    }

    // Background hit last: clicking empty space dismisses the power menu.
    hits.push(Hit {
        x: 0.0,
        y: 0.0,
        w: wf,
        h: hf,
        actions: HitActions {
            click: Some(Action::LockBackground),
            ..Default::default()
        },
    });

    hits
}

// ---------------------------------------------------------------------------
// Greeter session selector
// ---------------------------------------------------------------------------

/// Text of the greeter's session-switch pill, e.g. "󰍹  Niri  󰓦".
pub fn session_pill_label(name: &str) -> String {
    format!("󰍹  {name}  󰓦")
}

/// Width of the pill sized for the widest of `names` at the output's scale.
pub fn session_pill_width(
    renderer: &mut Renderer,
    cfg: &Config,
    names: &[String],
    scale: f32,
) -> f32 {
    let fs = (cfg.bar.font_size as f32 * scale).max(10.0);
    let mut w = 0.0f32;
    for name in names {
        let label = session_pill_label(name);
        w = w.max(measure(renderer, cfg, &label, fs, Weight::NORMAL));
    }
    (w + 36.0 * scale).max(190.0 * scale)
}

pub fn session_pill_height(scale: f32) -> f32 {
    36.0 * scale
}

/// Draw the session-switch pill inside `rect` (full-screen coordinates; the
/// renderer may be offset to a clipped surface). The label names the current
/// desktop and is clickable to cycle sessions. Returns the clickable hit.
pub fn draw_session_pill(
    renderer: &mut Renderer,
    cfg: &Config,
    name: &str,
    rect: (f32, f32, f32, f32),
    scale: f32,
) -> Vec<Hit> {
    let (x, y, w, h) = rect;
    let pal = &cfg.palette;
    let fs = (cfg.bar.font_size as f32 * scale).max(10.0);
    renderer.fill_round_rect(x, y, w, h, h / 2.0, Rgba::rgb(0, 0, 0).with_alpha(155));
    renderer.stroke_round_rect(x, y, w, h, h / 2.0, 1.0, pal.border.with_alpha(190));
    let label = session_pill_label(name);
    let tw = measure(renderer, cfg, &label, fs, Weight::NORMAL);
    text(
        renderer,
        cfg,
        x + (w - tw) / 2.0,
        y + h / 2.0,
        &label,
        fs,
        Weight::NORMAL,
        pal.fg,
    );
    vec![Hit {
        x,
        y,
        w,
        h,
        actions: HitActions {
            click: Some(Action::SessionCycle),
            ..Default::default()
        },
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ui() -> LockUi {
        LockUi::new("fernando".into(), "Luis Fernando Gutierrez Arellano".into())
    }

    #[test]
    fn jpeg_scale_covers_target() {
        use zune_jpeg::JpegScale;
        // 4K -> 1080p: half is the smallest scale that still covers.
        assert_eq!(
            jpeg_cover_scale(3840, 2160, 1920, 1080),
            Some(JpegScale::Half)
        );
        // 6665x4374 -> 1080p: quarter is too narrow (1667px), three eighths covers.
        assert_eq!(
            jpeg_cover_scale(6665, 4374, 1920, 1080),
            Some(JpegScale::ThreeEighths)
        );
        // Small image: decode at full size.
        assert_eq!(jpeg_cover_scale(800, 600, 1920, 1080), None);
        assert_eq!(jpeg_cover_scale(1920, 1080, 1920, 1080), None);
    }

    #[test]
    fn typing_and_errors_reset_cleanly() {
        let mut ui = test_ui();
        ui.type_char('a');
        ui.type_char('b');
        assert_eq!(ui.password, "ab");
        ui.backspace();
        assert_eq!(ui.password, "a");
        ui.status = LockStatus::Error("Contraseña incorrecta".into());
        ui.type_char('x');
        assert_eq!(ui.status, LockStatus::Idle);
        assert_eq!(ui.password, "ax");
        ui.status = LockStatus::Error("x".into());
        ui.backspace();
        assert_eq!(ui.status, LockStatus::Idle);
    }

    #[test]
    fn identity_and_clock_are_non_empty() {
        let (user, full) = user_identity();
        assert!(!user.is_empty());
        assert!(!full.is_empty());
        let clock = current_clock_text();
        assert!(clock.contains(':'));
    }

    #[test]
    fn lock_screen_has_all_hits() {
        let cfg = Config::default();
        let mut r = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        r.resize(1920, 1080);
        let mut ui = test_ui();
        let hits = draw_lock_screen(&mut r, &cfg, &ui, None, 1920, 1080, false);
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::LockSubmit)))
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::LockPowerMenu)))
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::LockBackground)))
        );

        // Power menu entries appear with their commands.
        ui.power_menu = Some(1);
        let hits = draw_lock_screen(&mut r, &cfg, &ui, None, 1920, 1080, false);
        let cmds: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::LockPowerCommand(c)) => Some(c.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            cmds,
            vec![
                "systemctl suspend",
                "systemctl reboot",
                "systemctl poweroff"
            ]
        );

        // Works at other output sizes (1440x900 with scaling down).
        r.resize(1440, 900);
        ui.password = "secret".into();
        ui.status = LockStatus::Error("Contraseña incorrecta".into());
        let hits = draw_lock_screen(&mut r, &cfg, &ui, None, 1440, 900, false);
        assert_eq!(
            hits.iter()
                .filter(|h| matches!(h.actions.click, Some(Action::LockSubmit)))
                .count(),
            1
        );
    }

    #[test]
    fn wallpaper_is_darkened_and_cover_scaled() {
        let mut src = Pixmap::new(8, 8).unwrap();
        src.fill(tiny_skia::Color::WHITE);
        let png = src.encode_png().unwrap();
        let path = std::env::temp_dir().join(format!("happy-shell-wp-{}.png", std::process::id()));
        std::fs::write(&path, &png).unwrap();
        let out = load_wallpaper(path.to_string_lossy().as_ref(), 64, 36).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!((out.width(), out.height()), (64, 36));
        let px = out.pixel(32, 18).unwrap();
        // White dimmed by 42% => ~148 on every channel.
        assert!((px.red() as i32 - 148).abs() <= 4, "red={}", px.red());
        assert_eq!(px.red(), px.green());
        assert_eq!(px.green(), px.blue());
        assert!(load_wallpaper("/nonexistent/x.png", 64, 36).is_none());
    }

    #[test]
    fn passwd_lookup_and_default_regular_user() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
_systemd:x:999:999::/:/usr/sbin/nologin\n\
nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n\
fernando:x:1000:1000:Luis Fernando Gutierrez Arellano,,,:/home/fernando:/bin/bash\n\
invitado:x:1001:1001:Invitado:/home/invitado:/bin/sh\n";
        let u = user_from_passwd_text(passwd, "fernando").unwrap();
        assert_eq!(u.uid, 1000);
        assert_eq!(u.full_name, "Luis Fernando Gutierrez Arellano");
        assert_eq!(u.home, PathBuf::from("/home/fernando"));
        assert_eq!(u.shell, "/bin/bash");
        // The first regular account (not root/system/nologin) wins.
        let def = default_regular_user_in(passwd).unwrap();
        assert_eq!(def.username, "fernando");
        assert!(user_from_passwd_text(passwd, "nadie").is_none());
        // Accounts with gecos empty fall back to the username.
        let anon = user_from_passwd_text("anon:x:1002:1002::/home/anon:/bin/sh", "anon").unwrap();
        assert_eq!(anon.full_name, "anon");
    }

    #[test]
    fn avatar_path_precedence_and_mask() {
        let base = std::env::temp_dir().join(format!("happy-shell-avatar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let accounts = base.join("accounts");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&accounts).unwrap();
        let mut cfg = LockConfig::default();
        assert_eq!(avatar_path_in(&cfg, "u", Some(&home), &accounts), None);
        let face = home.join(".face");
        std::fs::write(&face, b"x").unwrap();
        assert_eq!(
            avatar_path_in(&cfg, "u", Some(&home), &accounts).as_deref(),
            Some(face.to_string_lossy().as_ref())
        );
        let acc = accounts.join("u");
        std::fs::write(&acc, b"x").unwrap();
        assert_eq!(
            avatar_path_in(&cfg, "u", Some(&home), &accounts).as_deref(),
            Some(acc.to_string_lossy().as_ref())
        );
        let custom = home.join("me.png");
        std::fs::write(&custom, b"x").unwrap();
        cfg.avatar = Some(custom.to_string_lossy().into_owned());
        assert_eq!(
            avatar_path_in(&cfg, "u", Some(&home), &accounts).as_deref(),
            Some(custom.to_string_lossy().as_ref())
        );
        let mut px = Pixmap::new(32, 32).unwrap();
        px.fill(tiny_skia::Color::WHITE);
        circular_mask(&mut px);
        assert_eq!(px.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(px.pixel(31, 31).unwrap().alpha(), 0);
        assert_eq!(px.pixel(16, 16).unwrap().alpha(), 255);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn preview_lock_screen_png() {
        let cfg = Config::load(None).unwrap_or_default();
        let (w, h) = (1920u32, 1080u32);
        let mut r = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        r.resize(w, h);
        let bg = crate::wallpaper::lock_background(&cfg.lock, None)
            .and_then(|p| load_wallpaper(&p, w, h));
        let has_bg = bg.is_some();
        if let Some(bg) = &bg {
            r.draw_pixmap(bg, 0, 0);
        }
        let user = user_identity().0;
        let avatar = load_avatar(&cfg.lock, &user, avatar_size(h));
        let mut ui = LockUi::new(user, user_identity().1);
        ui.password = "secreto".into();
        let hits = draw_lock_screen(&mut r, &cfg, &ui, avatar.as_ref(), w, h, has_bg);
        assert!(!hits.is_empty());
        r.save_png("/tmp/opencode/lock-preview.png").unwrap();
        let mut ui2 = LockUi::new("fernando".into(), user_identity().1);
        ui2.status = LockStatus::Error("Contraseña incorrecta".into());
        ui2.power_menu = Some(0);
        r.resize(w, h);
        if let Some(bg) = &bg {
            r.draw_pixmap(bg, 0, 0);
        }
        draw_lock_screen(&mut r, &cfg, &ui2, avatar.as_ref(), w, h, has_bg);
        // Solid-colour fallback variant (no wallpaper) for preview.
        r.resize(w, h);
        draw_lock_screen(&mut r, &cfg, &ui2, avatar.as_ref(), w, h, false);
        r.save_png("/tmp/opencode/lock-preview-solid.png").unwrap();
        r.save_png("/tmp/opencode/lock-preview-error.png").unwrap();
    }

    #[test]
    #[ignore]
    fn live_decodes_jpeg_wallpaper() {
        let dir = std::env::var("HOME").unwrap() + "/Imágenes/Wallpapers";
        let jpg = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg")
                })
            })
            .expect("no jpg wallpaper");
        let t = std::time::Instant::now();
        let px =
            load_wallpaper(jpg.to_string_lossy().as_ref(), 480, 270).expect("jpeg decode failed");
        eprintln!(
            "decoded {:?} -> {}x{} in {:?}",
            jpg.file_name().unwrap(),
            px.width(),
            px.height(),
            t.elapsed()
        );
        assert_eq!((px.width(), px.height()), (480, 270));
    }
}
