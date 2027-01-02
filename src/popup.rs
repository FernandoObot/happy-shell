use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Datelike, Local, Months, NaiveDate};
use cosmic_text::Weight;
use tiny_skia::Pixmap;

use crate::bar::{Action, Hit, HitActions};
use crate::config::{Config, Palette, Rgba};
use crate::launcher::{self, AppEntry};
use crate::render::Renderer;
use crate::state::{BatteryEvent, MenuNode, MenuTree, NotifView, WifiState};

pub const CALENDAR_W: u32 = 300;
pub const CALENDAR_H: u32 = 300;
pub const LAUNCHER_W: u32 = 760;
pub const LAUNCHER_H: u32 = 540;
pub const LAUNCHER_COLS: usize = 5;
pub const LAUNCHER_CELL_H: f32 = 92.0;
pub const LAUNCHER_ICON: f32 = 48.0;
const LAUNCHER_PAD: f32 = 16.0;
const LAUNCHER_SEARCH_H: f32 = 36.0;
pub const POWER_W: u32 = 260;
pub const POWER_H: u32 = 208;
pub const NETWORK_W: u32 = 340;
pub const NETWORK_H: u32 = 420;
const NET_ROW_H: f32 = 42.0;
const NET_PAD: f32 = 12.0;
const NET_HEADER_H: f32 = 38.0;
const NET_FOOTER_H: f32 = 36.0;
pub const WIFI_PASSWORD_MAX: usize = 64;
pub const TOAST_W: u32 = 352;
pub const TOAST_CARD_H: u32 = 74;
pub const TOAST_GAP: u32 = 8;
pub const TOAST_PAD: u32 = 8;
pub const MAX_TOASTS: usize = 3;

#[derive(Debug, Clone)]
pub struct CalendarState {
    pub month_offset: i32,
}

impl CalendarState {
    pub fn new() -> Self {
        Self { month_offset: 0 }
    }
}

#[derive(Debug, Clone)]
pub struct LauncherState {
    pub query: String,
    /// Index into the filtered results.
    pub selected: usize,
    /// First visible grid row.
    pub scroll: usize,
}

impl LauncherState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            selected: 0,
            scroll: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PasswordPrompt {
    pub ssid: String,
    pub input: String,
}

/// UI state of the native Wi-Fi popup. Network data itself comes from
/// `WifiState` in the shared widgets state.
#[derive(Debug, Clone, Default)]
pub struct NetworkPopupState {
    pub selected: usize,
    pub scroll: usize,
    pub password: Option<PasswordPrompt>,
}

impl NetworkPopupState {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone)]
pub struct PowerState {
    pub selected: usize,
}

impl PowerState {
    pub fn new() -> Self {
        Self { selected: 0 }
    }
}

/// One entry of the built-in power menu: config key, label and icon glyph.
pub struct PowerItem {
    pub key: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
}

pub const POWER_ITEMS: [PowerItem; 4] = [
    PowerItem {
        key: "shutdown",
        label: "Apagar",
        icon: "",
    },
    PowerItem {
        key: "reboot",
        label: "Reiniciar",
        icon: "󰜉",
    },
    PowerItem {
        key: "suspend",
        label: "Suspender",
        icon: "󰒲",
    },
    PowerItem {
        key: "logout",
        label: "Cerrar sesión",
        icon: "󰍃",
    },
];

/// Shell command for a power menu entry (overridable in `modules { power { ... } }`).
pub fn power_command(cfg: &Config, key: &str) -> String {
    let default = match key {
        "shutdown" => "systemctl poweroff",
        "reboot" => "systemctl reboot",
        "suspend" => "systemctl suspend",
        "logout" => "niri msg action quit -s",
        _ => "",
    };
    cfg.widget("power").s_or(key, default)
}

pub fn toasts_height(count: usize) -> u32 {
    let count = count.min(MAX_TOASTS) as u32;
    if count == 0 {
        return 0;
    }
    TOAST_PAD * 2 + count * TOAST_CARD_H + (count - 1) * TOAST_GAP
}

// ---------------------------------------------------------------------------
// Shared drawing helpers (same visual language as the bar)
// ---------------------------------------------------------------------------

/// Text color that reads well on top of the accent color.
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

/// Opaque popup panel: same graphite, 1px outline and corner radius as the bar.
fn draw_card(renderer: &mut Renderer, cfg: &Config, x: f32, y: f32, w: f32, h: f32, radius: f32) {
    let pal = &cfg.palette;
    let bg = Rgba::rgb(pal.bg.r, pal.bg.g, pal.bg.b);
    renderer.fill_round_rect(x, y, w, h, radius, bg);
    renderer.stroke_round_rect(x, y, w, h, radius, 1.0, pal.border);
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

/// Greedy word wrap to `max_lines` lines of at most `max_w` pixels; if the text
/// does not fit, the last line is elided with an ellipsis.
fn wrap_text(
    renderer: &mut Renderer,
    cfg: &Config,
    text: &str,
    size: f32,
    weight: Weight,
    max_w: f32,
    max_lines: usize,
) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    for paragraph in text.split('\n') {
        let mut cur = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if measure(renderer, cfg, &candidate, size, weight) <= max_w || cur.is_empty() {
                cur = candidate;
            } else {
                lines.push(std::mem::take(&mut cur));
                if lines.len() >= max_lines {
                    truncated = true;
                    break;
                }
                cur = word.to_string();
            }
        }
        if truncated {
            break;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        if lines.len() >= max_lines {
            break;
        }
    }
    let placed: usize = lines.iter().map(|l| l.split_whitespace().count()).sum();
    let total = text.split_whitespace().count();
    if placed < total && !lines.is_empty() {
        truncated = true;
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        truncated = true;
    }
    if truncated {
        if let Some(last) = lines.pop() {
            let elided =
                truncate_to_width(renderer, cfg, &format!("{last} …"), size, weight, max_w);
            lines.push(elided);
        }
    }
    lines
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

const MONTHS_ES: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];

pub fn add_months(date: NaiveDate, delta: i32) -> NaiveDate {
    if delta >= 0 {
        date.checked_add_months(Months::new(delta as u32))
            .unwrap_or(date)
    } else {
        date.checked_sub_months(Months::new(delta.unsigned_abs()))
            .unwrap_or(date)
    }
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(30)
}

pub fn draw_calendar(
    renderer: &mut Renderer,
    cfg: &Config,
    state: &CalendarState,
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, radius);

    let pad = 14.0;
    let today = Local::now().date_naive();
    let first = today.with_day(1).unwrap_or(today);
    let month_date = add_months(first, state.month_offset);
    let (year, month) = (month_date.year(), month_date.month());
    let title = format!("{} {}", MONTHS_ES[(month - 1) as usize], year);

    // Header: prev / title / next.
    let header_y = pad + 11.0;
    text(
        renderer,
        cfg,
        pad,
        header_y,
        "󰁍",
        fs,
        Weight::NORMAL,
        pal.accent,
    );
    hits.push(Hit {
        x: pad - 4.0,
        y: pad,
        w: 28.0,
        h: 24.0,
        actions: HitActions {
            click: Some(Action::CalendarShift(-1)),
            ..Default::default()
        },
    });
    let next_x = wf - pad - measure(renderer, cfg, "󰁔", fs, Weight::NORMAL).max(14.0);
    text(
        renderer,
        cfg,
        next_x,
        header_y,
        "󰁔",
        fs,
        Weight::NORMAL,
        pal.accent,
    );
    hits.push(Hit {
        x: next_x - 8.0,
        y: pad,
        w: 30.0,
        h: 24.0,
        actions: HitActions {
            click: Some(Action::CalendarShift(1)),
            ..Default::default()
        },
    });
    let tw = measure(renderer, cfg, &title, fs, Weight::BOLD);
    text(
        renderer,
        cfg,
        (wf - tw) / 2.0,
        header_y,
        &title,
        fs,
        Weight::BOLD,
        pal.fg,
    );

    let sep_y = pad + 27.0 + 2.0;
    renderer.fill_rect(pad, sep_y, wf - 2.0 * pad, 1.0, pal.border);

    // Weekday header (Monday first).
    let col_w = (wf - 2.0 * pad) / 7.0;
    let wk_y = sep_y + 15.0;
    const WDAYS: [&str; 7] = ["L", "M", "X", "J", "V", "S", "D"];
    for (i, day) in WDAYS.iter().enumerate() {
        let dw = measure(renderer, cfg, day, fs - 3.0, Weight::NORMAL);
        let cx = pad + col_w * i as f32 + (col_w - dw) / 2.0;
        text(
            renderer,
            cfg,
            cx,
            wk_y,
            day,
            fs - 3.0,
            Weight::NORMAL,
            pal.muted,
        );
    }

    // Day grid.
    let grid_top = wk_y + 14.0;
    let row_h = ((hf - grid_top - 10.0) / 6.0).floor().min(34.0).max(20.0);
    let first_weekday = month_date.weekday().num_days_from_monday() as i32;
    let total_days = days_in_month(year, month);
    let is_current_month = today.year() == year && today.month() == month;
    for day in 1..=total_days {
        let idx = first_weekday + day as i32 - 1;
        let col = (idx % 7) as f32;
        let row = (idx / 7) as f32;
        let cell_x = pad + col * col_w;
        let cell_y = grid_top + row * row_h;
        let cy = cell_y + row_h / 2.0;
        let is_today = is_current_month && day == today.day();
        if is_today {
            let pill_w = 22.0;
            let pill_h = (row_h - 8.0).min(20.0).max(14.0);
            renderer.fill_round_rect(
                cell_x + (col_w - pill_w) / 2.0,
                cy - pill_h / 2.0,
                pill_w,
                pill_h,
                pill_h / 2.0,
                pal.accent,
            );
        }
        let label = day.to_string();
        let weight = if is_today {
            Weight::BOLD
        } else {
            Weight::NORMAL
        };
        let dw = measure(renderer, cfg, &label, fs, weight);
        text(
            renderer,
            cfg,
            cell_x + (col_w - dw) / 2.0,
            cy,
            &label,
            fs,
            weight,
            if is_today { on_color(pal) } else { pal.fg },
        );
        hits.push(Hit {
            x: cell_x,
            y: cell_y,
            w: col_w,
            h: row_h,
            actions: HitActions {
                click: Some(Action::ClosePopup),
                ..Default::default()
            },
        });
    }
    hits
}

// ---------------------------------------------------------------------------
// Launcher (icon grid + search field)
// ---------------------------------------------------------------------------

/// Cell width and number of visible rows for the launcher at a given size.
pub fn launcher_grid_metrics(w: u32, h: u32) -> (f32, usize) {
    let wf = w as f32;
    let hf = h as f32;
    let cell_w = (wf - 2.0 * LAUNCHER_PAD) / LAUNCHER_COLS as f32;
    let grid_top = LAUNCHER_PAD + LAUNCHER_SEARCH_H + 12.0;
    let rows = (((hf - grid_top - LAUNCHER_PAD) / LAUNCHER_CELL_H).floor() as usize).max(1);
    (cell_w, rows)
}

/// Clamp selection/scroll into bounds and scroll so the selection is visible.
pub fn launcher_clamp(state: &mut LauncherState, total: usize, w: u32, h: u32) {
    let (_, rows) = launcher_grid_metrics(w, h);
    if total == 0 {
        state.selected = 0;
        state.scroll = 0;
        return;
    }
    if state.selected >= total {
        state.selected = total - 1;
    }
    let total_rows = total.div_ceil(LAUNCHER_COLS);
    let max_scroll = total_rows.saturating_sub(rows);
    let sel_row = state.selected / LAUNCHER_COLS;
    if sel_row < state.scroll {
        state.scroll = sel_row;
    } else if sel_row >= state.scroll + rows {
        state.scroll = sel_row + 1 - rows;
    }
    state.scroll = state.scroll.min(max_scroll);
}

/// Scroll the grid by `delta` rows (mouse wheel). Keeps the selection visible.
pub fn launcher_scroll(state: &mut LauncherState, total: usize, w: u32, h: u32, delta: i32) {
    let (_, rows) = launcher_grid_metrics(w, h);
    if total == 0 {
        return;
    }
    let total_rows = total.div_ceil(LAUNCHER_COLS);
    let max_scroll = total_rows.saturating_sub(rows);
    let new_scroll = (state.scroll as i32 + delta).clamp(0, max_scroll as i32) as usize;
    state.scroll = new_scroll;
    // If the selection scrolled out of view, move it into the visible window.
    let sel_row = state.selected / LAUNCHER_COLS;
    let col = state.selected % LAUNCHER_COLS;
    if sel_row < state.scroll {
        state.selected = (state.scroll * LAUNCHER_COLS + col).min(total - 1);
    } else if sel_row >= state.scroll + rows {
        state.selected = ((state.scroll + rows - 1) * LAUNCHER_COLS + col).min(total - 1);
    }
    launcher_clamp(state, total, w, h);
}

pub fn draw_launcher(
    renderer: &mut Renderer,
    cfg: &Config,
    state: &LauncherState,
    apps: &[AppEntry],
    icons: &HashMap<String, Option<Arc<Pixmap>>>,
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, radius);

    let pad = LAUNCHER_PAD;
    let field_h = LAUNCHER_SEARCH_H;
    let field_x = pad;
    let field_y = pad;
    let field_w = wf - 2.0 * pad;
    // Search field: raised surface with a 1px border, like the bar panels.
    renderer.fill_round_rect(field_x, field_y, field_w, field_h, 6.0, pal.surface);
    renderer.stroke_round_rect(field_x, field_y, field_w, field_h, 6.0, 1.0, pal.border);
    let sy = field_y + field_h / 2.0;
    let prompt_w = text(
        renderer,
        cfg,
        field_x + 12.0,
        sy,
        "󰍉",
        fs,
        Weight::NORMAL,
        pal.accent,
    )
    .max(14.0);
    let qx = field_x + 12.0 + prompt_w + 8.0;
    let qmax = field_w - 24.0 - prompt_w - 8.0;
    if state.query.is_empty() {
        text(
            renderer,
            cfg,
            qx,
            sy,
            "Buscar aplicaciones…",
            fs,
            Weight::NORMAL,
            pal.faint,
        );
    } else {
        let shown = truncate_to_width(
            renderer,
            cfg,
            &state.query,
            fs,
            Weight::NORMAL,
            (qmax - 12.0).max(20.0),
        );
        let qw = text(renderer, cfg, qx, sy, &shown, fs, Weight::NORMAL, pal.fg);
        renderer.fill_rect(qx + qw + 3.0, sy - 8.0, 7.0, 15.0, pal.accent);
    }

    let results = launcher::filter(apps, &state.query);
    let total = results.len();
    let (cell_w, rows) = launcher_grid_metrics(w, h);
    let grid_top = pad + field_h + 12.0;
    let grid_h = (hf - grid_top - pad).max(0.0);

    if total == 0 {
        let msg = "sin resultados";
        let mw = measure(renderer, cfg, msg, fs, Weight::NORMAL);
        text(
            renderer,
            cfg,
            (wf - mw) / 2.0,
            grid_top + 60.0,
            msg,
            fs,
            Weight::NORMAL,
            pal.muted,
        );
        return hits;
    }

    // Background hit for mouse wheel scrolling over the grid.
    hits.push(Hit {
        x: pad,
        y: grid_top,
        w: wf - 2.0 * pad,
        h: grid_h,
        actions: HitActions {
            scroll_up: Some(Action::LauncherScroll(-1)),
            scroll_down: Some(Action::LauncherScroll(1)),
            ..Default::default()
        },
    });

    let visible = rows * LAUNCHER_COLS;
    let start = state.scroll * LAUNCHER_COLS;
    let end = total.min(start + visible);
    let selected = state.selected.min(total - 1);
    for (slot, idx) in (start..end).enumerate() {
        let app = &results[idx];
        let col = slot % LAUNCHER_COLS;
        let row = slot / LAUNCHER_COLS;
        let cx0 = pad + col as f32 * cell_w;
        let cy0 = grid_top + row as f32 * LAUNCHER_CELL_H;
        let center_x = cx0 + cell_w / 2.0;
        let is_sel = idx == selected;

        if is_sel {
            renderer.fill_round_rect(
                cx0 + 3.0,
                cy0 + 2.0,
                cell_w - 6.0,
                LAUNCHER_CELL_H - 6.0,
                6.0,
                pal.accent.with_alpha(44),
            );
            renderer.stroke_round_rect(
                cx0 + 3.0,
                cy0 + 2.0,
                cell_w - 6.0,
                LAUNCHER_CELL_H - 6.0,
                6.0,
                1.0,
                pal.accent,
            );
        }

        let icon_x = center_x - LAUNCHER_ICON / 2.0;
        let icon_y = cy0 + 10.0;
        let icon = app
            .icon
            .as_ref()
            .and_then(|name| icons.get(name))
            .and_then(|o| o.clone());
        if let Some(px) = icon {
            let ps = px.width() as f32;
            renderer.draw_pixmap(
                &px,
                (center_x - ps / 2.0).round() as i32,
                (icon_y + (LAUNCHER_ICON - ps) / 2.0).round() as i32,
            );
        } else {
            // Placeholder tile with the first letter of the app name.
            renderer.fill_round_rect(
                icon_x,
                icon_y,
                LAUNCHER_ICON,
                LAUNCHER_ICON,
                8.0,
                pal.surface_hi,
            );
            renderer.stroke_round_rect(
                icon_x,
                icon_y,
                LAUNCHER_ICON,
                LAUNCHER_ICON,
                8.0,
                1.0,
                pal.border,
            );
            let letter: String = app
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_default();
            let lsize = fs + 6.0;
            let lw = measure(renderer, cfg, &letter, lsize, Weight::BOLD);
            text(
                renderer,
                cfg,
                center_x - lw / 2.0,
                icon_y + LAUNCHER_ICON / 2.0,
                &letter,
                lsize,
                Weight::BOLD,
                pal.fg,
            );
        }

        let weight = if is_sel { Weight::BOLD } else { Weight::NORMAL };
        let label = truncate_to_width(
            renderer,
            cfg,
            &app.name,
            fs,
            weight,
            (cell_w - 16.0).max(20.0),
        );
        let lw = measure(renderer, cfg, &label, fs, weight);
        text(
            renderer,
            cfg,
            center_x - lw / 2.0,
            cy0 + 76.0,
            &label,
            fs,
            weight,
            pal.fg,
        );

        hits.push(Hit {
            x: cx0 + 3.0,
            y: cy0 + 2.0,
            w: cell_w - 6.0,
            h: LAUNCHER_CELL_H - 6.0,
            actions: HitActions {
                click: Some(Action::LauncherLaunch(app.id.clone())),
                ..Default::default()
            },
        });
    }
    hits
}

// ---------------------------------------------------------------------------
// Power menu
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Network / Wi-Fi popup
// ---------------------------------------------------------------------------

fn wifi_signal_icon(strength: u8) -> &'static str {
    match strength {
        80..=255 => "󰤨",
        60..80 => "󰤥",
        40..60 => "󰤢",
        20..40 => "󰤟",
        _ => "󰤯",
    }
}

fn network_list_top() -> f32 {
    NET_PAD + NET_HEADER_H
}

pub fn network_visible_rows(h: u32) -> usize {
    let top = network_list_top();
    let bottom = h as f32 - NET_PAD - NET_FOOTER_H;
    let rows = ((bottom - top) / NET_ROW_H).floor();
    rows.max(1.0) as usize
}

/// Keep the selection inside the visible list window.
pub fn network_clamp(state: &mut NetworkPopupState, total: usize, h: u32) {
    let rows = network_visible_rows(h);
    if total == 0 {
        state.selected = 0;
        state.scroll = 0;
        return;
    }
    if state.selected >= total {
        state.selected = total - 1;
    }
    let max_scroll = total.saturating_sub(rows);
    if state.selected < state.scroll {
        state.scroll = state.selected;
    } else if state.selected >= state.scroll + rows {
        state.scroll = state.selected + 1 - rows;
    }
    state.scroll = state.scroll.min(max_scroll);
}

/// Scroll the list by `delta` rows with the mouse wheel.
pub fn network_scroll(state: &mut NetworkPopupState, total: usize, h: u32, delta: i32) {
    let rows = network_visible_rows(h);
    if total == 0 {
        return;
    }
    let max_scroll = total.saturating_sub(rows);
    let new_scroll = (state.scroll as i32 + delta).clamp(0, max_scroll as i32) as usize;
    state.scroll = new_scroll;
    if state.selected < state.scroll {
        state.selected = state.scroll;
    } else if state.selected >= state.scroll + rows {
        state.selected = (state.scroll + rows - 1).min(total - 1);
    }
    network_clamp(state, total, h);
}

pub fn draw_network(
    renderer: &mut Renderer,
    cfg: &Config,
    state: &NetworkPopupState,
    wifi: &WifiState,
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, radius);

    // Header: title + Wi-Fi toggle switch.
    let header_cy = NET_PAD + 14.0;
    text(
        renderer,
        cfg,
        NET_PAD + 4.0,
        header_cy,
        "Wi-Fi",
        fs,
        Weight::BOLD,
        pal.fg,
    );
    let sw_w = 34.0;
    let sw_h = 18.0;
    let sw_x = wf - NET_PAD - sw_w - 2.0;
    let sw_y = header_cy - sw_h / 2.0;
    if wifi.enabled {
        renderer.fill_round_rect(sw_x, sw_y, sw_w, sw_h, sw_h / 2.0, pal.accent);
        let knob = sw_h - 5.0;
        renderer.fill_round_rect(
            sw_x + sw_w - sw_h / 2.0 - knob / 2.0,
            header_cy - knob / 2.0,
            knob,
            knob,
            knob / 2.0,
            on_color(pal),
        );
    } else {
        renderer.stroke_round_rect(sw_x, sw_y, sw_w, sw_h, sw_h / 2.0, 1.0, pal.muted);
        let knob = sw_h - 5.0;
        renderer.fill_round_rect(
            sw_x + sw_h / 2.0 - knob / 2.0,
            header_cy - knob / 2.0,
            knob,
            knob,
            knob / 2.0,
            pal.muted,
        );
    }
    hits.push(Hit {
        x: sw_x - 6.0,
        y: sw_y - 6.0,
        w: sw_w + 12.0,
        h: sw_h + 12.0,
        actions: HitActions {
            click: Some(Action::WifiToggle),
            ..Default::default()
        },
    });
    let sep_y = NET_PAD + NET_HEADER_H - 6.0;
    renderer.fill_rect(
        NET_PAD + 2.0,
        sep_y,
        wf - 2.0 * (NET_PAD + 2.0),
        1.0,
        pal.border,
    );

    let list_top = network_list_top();
    let list_bottom = hf - NET_PAD - NET_FOOTER_H;

    if let Some(prompt) = &state.password {
        // Password entry for a secured network without a saved profile.
        let title_y = list_top + 16.0;
        let title = format!("Conectar a «{}»", prompt.ssid);
        let title = truncate_to_width(
            renderer,
            cfg,
            &title,
            fs,
            Weight::BOLD,
            wf - 2.0 * NET_PAD - 8.0,
        );
        text(
            renderer,
            cfg,
            NET_PAD + 4.0,
            title_y,
            &title,
            fs,
            Weight::BOLD,
            pal.fg,
        );

        let box_x = NET_PAD;
        let box_y = list_top + 36.0;
        let box_w = wf - 2.0 * NET_PAD;
        let box_h = 34.0;
        renderer.fill_round_rect(box_x, box_y, box_w, box_h, 6.0, pal.surface);
        renderer.stroke_round_rect(box_x, box_y, box_w, box_h, 6.0, 1.0, pal.accent);
        let text_cy = box_y + box_h / 2.0;
        if prompt.input.is_empty() {
            text(
                renderer,
                cfg,
                box_x + 10.0,
                text_cy,
                "Contraseña",
                fs,
                Weight::NORMAL,
                pal.faint,
            );
        } else {
            let masked: String = "•".repeat(prompt.input.chars().count());
            let masked =
                truncate_to_width(renderer, cfg, &masked, fs, Weight::NORMAL, box_w - 40.0);
            let end_x = text(
                renderer,
                cfg,
                box_x + 10.0,
                text_cy,
                &masked,
                fs,
                Weight::NORMAL,
                pal.fg,
            );
            renderer.fill_rect(end_x + 2.0, text_cy - fs * 0.55, 1.5, fs * 1.1, pal.accent);
        }

        let help_y = box_y + box_h + 20.0;
        text(
            renderer,
            cfg,
            NET_PAD + 4.0,
            help_y,
            "Introduce la contraseña Wi-Fi (WPA/WPA2)",
            (fs - 2.0).max(8.0),
            Weight::NORMAL,
            pal.muted,
        );

        // Buttons: Conectar / Cancelar.
        let btn_y = help_y + 18.0;
        let btn_h = 32.0;
        let connect_w = 92.0;
        let cancel_w = 88.0;
        renderer.fill_round_rect(NET_PAD + 4.0, btn_y, connect_w, btn_h, 6.0, pal.accent);
        let label = "Conectar";
        let lw = measure(renderer, cfg, label, fs, Weight::BOLD);
        text(
            renderer,
            cfg,
            NET_PAD + 4.0 + (connect_w - lw) / 2.0,
            btn_y + btn_h / 2.0,
            label,
            fs,
            Weight::BOLD,
            on_color(pal),
        );
        hits.push(Hit {
            x: NET_PAD + 4.0,
            y: btn_y,
            w: connect_w,
            h: btn_h,
            actions: HitActions {
                click: Some(Action::WifiPasswordSubmit),
                ..Default::default()
            },
        });
        let cx = NET_PAD + 4.0 + connect_w + 10.0;
        renderer.stroke_round_rect(cx, btn_y, cancel_w, btn_h, 6.0, 1.0, pal.border);
        let label = "Cancelar";
        let lw = measure(renderer, cfg, label, fs, Weight::NORMAL);
        text(
            renderer,
            cfg,
            cx + (cancel_w - lw) / 2.0,
            btn_y + btn_h / 2.0,
            label,
            fs,
            Weight::NORMAL,
            pal.muted,
        );
        hits.push(Hit {
            x: cx,
            y: btn_y,
            w: cancel_w,
            h: btn_h,
            actions: HitActions {
                click: Some(Action::WifiPasswordCancel),
                ..Default::default()
            },
        });
    } else if !wifi.available {
        let cy = (list_top + list_bottom) / 2.0;
        let msg = "No se encontró adaptador Wi-Fi";
        let tw = measure(renderer, cfg, msg, fs, Weight::NORMAL);
        text(
            renderer,
            cfg,
            (wf - tw) / 2.0,
            cy,
            msg,
            fs,
            Weight::NORMAL,
            pal.muted,
        );
    } else if !wifi.enabled {
        let cy = (list_top + list_bottom) / 2.0;
        let msg = "Wi-Fi desactivado";
        let tw = measure(renderer, cfg, msg, fs, Weight::BOLD);
        text(
            renderer,
            cfg,
            (wf - tw) / 2.0,
            cy - 8.0,
            msg,
            fs,
            Weight::BOLD,
            pal.fg,
        );
        let sub = "Activa el interruptor para ver redes";
        let sw = measure(renderer, cfg, sub, (fs - 2.0).max(8.0), Weight::NORMAL);
        text(
            renderer,
            cfg,
            (wf - sw) / 2.0,
            cy + 14.0,
            sub,
            (fs - 2.0).max(8.0),
            Weight::NORMAL,
            pal.muted,
        );
    } else {
        let total = wifi.networks.len();
        let rows = network_visible_rows(h);
        // Wheel scrolling over the list area.
        hits.push(Hit {
            x: NET_PAD,
            y: list_top,
            w: wf - 2.0 * NET_PAD,
            h: (list_bottom - list_top).max(NET_ROW_H),
            actions: HitActions {
                scroll_up: Some(Action::WifiScroll(-1)),
                scroll_down: Some(Action::WifiScroll(1)),
                ..Default::default()
            },
        });
        if total == 0 {
            let cy = (list_top + list_bottom) / 2.0;
            let msg = "Buscando redes…";
            let tw = measure(renderer, cfg, msg, fs, Weight::NORMAL);
            text(
                renderer,
                cfg,
                (wf - tw) / 2.0,
                cy,
                msg,
                fs,
                Weight::NORMAL,
                pal.muted,
            );
        } else {
            let start = state.scroll.min(total.saturating_sub(1));
            let end = total.min(start + rows);
            let selected = state.selected.min(total - 1);
            for (vis, idx) in (start..end).enumerate() {
                let net = &wifi.networks[idx];
                let y = list_top + vis as f32 * NET_ROW_H;
                let cy = y + NET_ROW_H / 2.0;
                let is_sel = idx == selected;
                let is_connecting = wifi.connecting.as_deref() == Some(net.ssid.as_str());
                let color = if is_sel {
                    renderer.fill_round_rect(
                        NET_PAD,
                        y + 2.0,
                        wf - 2.0 * NET_PAD,
                        NET_ROW_H - 4.0,
                        6.0,
                        pal.accent,
                    );
                    on_color(pal)
                } else if net.connected {
                    pal.accent
                } else {
                    pal.fg
                };
                let weight = if is_sel || net.connected {
                    Weight::BOLD
                } else {
                    Weight::NORMAL
                };
                let sig_color = if is_sel { color } else { pal.muted };
                text(
                    renderer,
                    cfg,
                    NET_PAD + 10.0,
                    cy,
                    wifi_signal_icon(net.strength),
                    fs,
                    Weight::NORMAL,
                    sig_color,
                );
                let right_space = 66.0;
                let max_w = wf - 2.0 * NET_PAD - 34.0 - right_space;
                let label = truncate_to_width(renderer, cfg, &net.ssid, fs, weight, max_w);
                text(renderer, cfg, NET_PAD + 34.0, cy, &label, fs, weight, color);
                let right_x = wf - NET_PAD - 12.0;
                if is_connecting {
                    let dots = "…";
                    let dw = measure(renderer, cfg, dots, fs, Weight::BOLD);
                    text(
                        renderer,
                        cfg,
                        right_x - dw,
                        cy,
                        dots,
                        fs,
                        Weight::BOLD,
                        color,
                    );
                } else if net.connected {
                    let mark = "󰄬";
                    let mw = measure(renderer, cfg, mark, fs, Weight::BOLD);
                    text(
                        renderer,
                        cfg,
                        right_x - mw,
                        cy,
                        mark,
                        fs,
                        Weight::BOLD,
                        color,
                    );
                } else if net.secured {
                    let lock = "󰌾";
                    let lw = measure(renderer, cfg, lock, (fs - 2.0).max(8.0), Weight::NORMAL);
                    text(
                        renderer,
                        cfg,
                        right_x - lw,
                        cy,
                        lock,
                        (fs - 2.0).max(8.0),
                        Weight::NORMAL,
                        if is_sel { color } else { pal.muted },
                    );
                }
                hits.push(Hit {
                    x: NET_PAD,
                    y,
                    w: wf - 2.0 * NET_PAD,
                    h: NET_ROW_H,
                    actions: HitActions {
                        click: Some(Action::WifiSelect(net.ssid.clone())),
                        ..Default::default()
                    },
                });
            }
        }
    }

    // Footer: refresh button + status/error message.
    let footer_sep = hf - NET_PAD - NET_FOOTER_H - 2.0;
    renderer.fill_rect(
        NET_PAD + 2.0,
        footer_sep,
        wf - 2.0 * (NET_PAD + 2.0),
        1.0,
        pal.border,
    );
    let foot_cy = footer_sep + NET_FOOTER_H / 2.0;
    let refresh_label = "󰑐 Actualizar";
    let rw = measure(renderer, cfg, refresh_label, fs, Weight::NORMAL);
    text(
        renderer,
        cfg,
        NET_PAD + 4.0,
        foot_cy,
        refresh_label,
        fs,
        Weight::NORMAL,
        if wifi.enabled { pal.accent } else { pal.muted },
    );
    hits.push(Hit {
        x: NET_PAD,
        y: footer_sep,
        w: rw + 16.0,
        h: NET_FOOTER_H,
        actions: HitActions {
            click: Some(Action::WifiScan),
            ..Default::default()
        },
    });
    let status = if state.password.is_some() {
        Some(("Enter: conectar · Esc: cancelar".to_string(), pal.muted))
    } else if let Some(err) = &wifi.error {
        let msg = truncate_to_width(
            renderer,
            cfg,
            err,
            (fs - 2.0).max(8.0),
            Weight::NORMAL,
            wf - NET_PAD * 2.0 - rw - 22.0,
        );
        Some((msg, pal.urgent))
    } else if let Some(name) = &wifi.connecting {
        let msg = format!("Conectando a {name}…");
        let msg = truncate_to_width(
            renderer,
            cfg,
            &msg,
            (fs - 2.0).max(8.0),
            Weight::NORMAL,
            wf - NET_PAD * 2.0 - rw - 22.0,
        );
        Some((msg, pal.muted))
    } else {
        None
    };
    if let Some((msg, color)) = status {
        let size = (fs - 2.0).max(8.0);
        let mw = measure(renderer, cfg, &msg, size, Weight::NORMAL);
        text(
            renderer,
            cfg,
            wf - NET_PAD - 4.0 - mw,
            foot_cy,
            &msg,
            size,
            Weight::NORMAL,
            color,
        );
    }
    hits
}

pub fn draw_power(
    renderer: &mut Renderer,
    cfg: &Config,
    state: &PowerState,
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, radius);

    let pad = 12.0;
    let title_y = pad + 11.0;
    text(
        renderer,
        cfg,
        pad + 4.0,
        title_y,
        "Energía",
        fs,
        Weight::BOLD,
        pal.fg,
    );
    let sep_y = pad + 26.0;
    renderer.fill_rect(pad + 2.0, sep_y, wf - 2.0 * (pad + 2.0), 1.0, pal.border);

    let row_top = sep_y + 8.0;
    let row_h = 34.0;
    let selected = state.selected.min(POWER_ITEMS.len() - 1);
    for (i, item) in POWER_ITEMS.iter().enumerate() {
        let y = row_top + i as f32 * row_h;
        let cy = y + row_h / 2.0;
        let is_sel = i == selected;
        let color = if is_sel {
            renderer.fill_round_rect(pad, y + 1.0, wf - 2.0 * pad, row_h - 2.0, 6.0, pal.accent);
            on_color(pal)
        } else {
            pal.fg
        };
        let weight = if is_sel { Weight::BOLD } else { Weight::NORMAL };
        text(renderer, cfg, pad + 10.0, cy, item.icon, fs, weight, color);
        text(renderer, cfg, pad + 38.0, cy, item.label, fs, weight, color);
        hits.push(Hit {
            x: pad,
            y,
            w: wf - 2.0 * pad,
            h: row_h,
            actions: HitActions {
                click: Some(Action::PowerCommand(power_command(cfg, item.key))),
                ..Default::default()
            },
        });
    }
    hits
}

// ---------------------------------------------------------------------------
// Notification toasts
// ---------------------------------------------------------------------------

pub fn draw_toasts(
    renderer: &mut Renderer,
    cfg: &Config,
    notifications: &[NotifView],
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let _ = h;
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius;
    let mut hits = Vec::new();
    let pad = TOAST_PAD as f32;
    let card_w = w as f32 - 2.0 * pad;
    let card_h = TOAST_CARD_H as f32;
    for (i, n) in notifications.iter().rev().take(MAX_TOASTS).enumerate() {
        let y = pad + i as f32 * (card_h + TOAST_GAP as f32);
        draw_card(renderer, cfg, pad, y, card_w, card_h, radius);
        // Accent stripe on the left.
        renderer.fill_round_rect(pad + 8.0, y + 12.0, 3.0, card_h - 24.0, 1.5, pal.accent);
        let tx = pad + 19.0;
        let max_w = card_w - 30.0;
        let app_size = (fs - 3.0).max(8.0);
        let body_size = (fs - 2.0).max(8.0);
        let app = truncate_to_width(
            renderer,
            cfg,
            &n.app_name.to_lowercase(),
            app_size,
            Weight::NORMAL,
            max_w,
        );
        text(
            renderer,
            cfg,
            tx,
            y + 14.0,
            &app,
            app_size,
            Weight::NORMAL,
            pal.muted,
        );
        let summary = truncate_to_width(renderer, cfg, &n.summary, fs, Weight::BOLD, max_w);
        text(
            renderer,
            cfg,
            tx,
            y + 31.0,
            &summary,
            fs,
            Weight::BOLD,
            pal.fg,
        );
        if !n.body.trim().is_empty() {
            let lines = wrap_text(renderer, cfg, &n.body, body_size, Weight::NORMAL, max_w, 2);
            for (li, line) in lines.iter().enumerate() {
                text(
                    renderer,
                    cfg,
                    tx,
                    y + 48.0 + li as f32 * 13.0,
                    line,
                    body_size,
                    Weight::NORMAL,
                    pal.muted,
                );
            }
        }
        hits.push(Hit {
            x: pad,
            y,
            w: card_w,
            h: card_h,
            actions: HitActions {
                click: Some(Action::DismissNotification(n.id)),
                ..Default::default()
            },
        });
    }
    hits
}

// ---------------------------------------------------------------------------
// Tray DBusMenu popup
// ---------------------------------------------------------------------------

const MENU_PAD_X: f32 = 10.0;
const MENU_PAD_Y: f32 = 8.0;
const MENU_ROW_H: f32 = 30.0;
const MENU_SEP_H: f32 = 9.0;

/// Current visible item list of a tray menu for the given submenu stack.
pub fn tray_menu_level<'a>(tree: &'a MenuTree, stack: &[usize]) -> &'a [MenuNode] {
    let mut items: &[MenuNode] = &tree.root;
    for &idx in stack {
        match items.get(idx) {
            Some(node) if !node.children.is_empty() => items = &node.children,
            _ => break,
        }
    }
    items
}

/// Width/height needed to show a tray menu level.
pub fn tray_menu_size(
    renderer: &mut Renderer,
    cfg: &Config,
    items: &[MenuNode],
    has_back: bool,
) -> (u32, u32) {
    let fs = cfg.bar.font_size;
    let mut w: f32 = 190.0;
    let mut h = MENU_PAD_Y * 2.0;
    if has_back {
        h += MENU_ROW_H;
        w = w.max(measure(renderer, cfg, "󰁍 atrás", fs, Weight::NORMAL) + 40.0);
    }
    for node in items {
        if node.separator {
            h += MENU_SEP_H;
            continue;
        }
        h += MENU_ROW_H;
        let mut tw = measure(renderer, cfg, &node.label, fs, Weight::NORMAL);
        if node.icon.is_some() {
            tw += 24.0;
        }
        if node.toggle.is_some() {
            tw += 18.0;
        }
        if node.has_children {
            tw += 18.0;
        }
        w = w.max(tw + MENU_PAD_X * 2.0 + 14.0);
    }
    let w = w.ceil().clamp(180.0, 380.0) as u32;
    let h = h.ceil().max(24.0) as u32;
    (w, h)
}

pub fn draw_tray_menu(
    renderer: &mut Renderer,
    cfg: &Config,
    items: &[MenuNode],
    has_back: bool,
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, cfg.bar.radius);

    let mut y = MENU_PAD_Y;
    if has_back {
        let cy = y + MENU_ROW_H / 2.0;
        text(
            renderer,
            cfg,
            MENU_PAD_X,
            cy,
            "󰁍",
            fs,
            Weight::NORMAL,
            pal.accent,
        );
        text(
            renderer,
            cfg,
            MENU_PAD_X + 22.0,
            cy,
            "atrás",
            fs,
            Weight::NORMAL,
            pal.muted,
        );
        hits.push(Hit {
            x: 4.0,
            y,
            w: wf - 8.0,
            h: MENU_ROW_H,
            actions: HitActions {
                click: Some(Action::TrayMenuNavigate(-1)),
                ..Default::default()
            },
        });
        y += MENU_ROW_H;
    }

    for node in items {
        if node.separator {
            let sy = (y + MENU_SEP_H / 2.0).round();
            renderer.fill_rect(MENU_PAD_X, sy, wf - MENU_PAD_X * 2.0, 1.0, pal.border);
            y += MENU_SEP_H;
            continue;
        }
        let cy = y + MENU_ROW_H / 2.0;
        let mut tx = MENU_PAD_X;
        if let Some(icon) = &node.icon {
            renderer.draw_pixmap(icon, tx as i32, (cy - 8.0).round() as i32);
            tx += 24.0;
        }
        if let Some(checked) = node.toggle {
            if checked {
                renderer.fill_round_rect(tx + 1.0, cy - 5.0, 10.0, 10.0, 2.0, pal.accent);
            } else {
                renderer.stroke_round_rect(tx + 1.0, cy - 5.0, 10.0, 10.0, 2.0, 1.0, pal.muted);
            }
            tx += 18.0;
        }
        let label_color = if node.enabled { pal.fg } else { pal.muted };
        let arrow_space = if node.has_children { 18.0 } else { 0.0 };
        let avail = (wf - tx - MENU_PAD_X - arrow_space).max(20.0);
        let label = truncate_to_width(renderer, cfg, &node.label, fs, Weight::NORMAL, avail);
        text(
            renderer,
            cfg,
            tx,
            cy,
            &label,
            fs,
            Weight::NORMAL,
            label_color,
        );
        if node.has_children {
            let arrow_x = wf - MENU_PAD_X - 10.0;
            text(
                renderer,
                cfg,
                arrow_x,
                cy,
                "󰁔",
                fs,
                Weight::NORMAL,
                if node.enabled { pal.muted } else { pal.faint },
            );
        }
        if node.enabled && (!node.label.is_empty() || node.has_children) {
            let action = if node.has_children {
                Action::TrayMenuNavigate(node.id)
            } else {
                Action::TrayMenuClick(node.id)
            };
            hits.push(Hit {
                x: 4.0,
                y,
                w: wf - 8.0,
                h: MENU_ROW_H,
                actions: HitActions {
                    click: Some(action),
                    ..Default::default()
                },
            });
        }
        y += MENU_ROW_H;
    }
    hits
}

// ---------------------------------------------------------------------------
// Bottom OSD (volume / brightness) — GNOME-like, happy-shell style
// ---------------------------------------------------------------------------

pub const OSD_W: u32 = 360;
pub const OSD_H: u32 = 80;
/// Margin from the bottom of the output in logical pixels.
pub const OSD_BOTTOM: i32 = 72;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
    Battery(BatteryEvent),
}

/// Amber colour used for over-amplified volume (> 100 %), high brightness
/// (> 60 %, where it can be harsh/damaging) and low-battery warnings.
const OVER_VOLUME: Rgba = Rgba::rgb(0xff, 0x9f, 0x43);
/// Red used for critical battery.
const BATTERY_DANGER: Rgba = Rgba::rgb(0xff, 0x5c, 0x6c);
/// Brightness above this percentage is drawn in amber as a warning.
pub const BRIGHTNESS_WARN: u8 = 60;

const OSD_VOL_ICONS: [&str; 3] = ["󰕿", "󰖀", "󰕾"];
const OSD_BL_ICONS: [&str; 7] = ["󰃚", "󰃛", "󰃜", "󰃝", "󰃞", "󰃟", "󰃠"];
const OSD_BATT_ICONS: [&str; 11] = ["󰂎", "󰁺", "󰁻", "󰁼", "󰁽", "󰁾", "󰁿", "󰂀", "󰂁", "󰂂", "󰁹"];

fn osd_battery_icon(capacity: u8) -> &'static str {
    let idx = ((capacity as usize * OSD_BATT_ICONS.len()) / 100).min(OSD_BATT_ICONS.len() - 1);
    OSD_BATT_ICONS[idx]
}

/// Draw the bottom OSD card (volume, brightness or battery event).
///
/// - Volume: 0–200 % scale, 100 % midpoint tick; >100 % is amber.
/// - Brightness: 0–100 % scale, 60 % tick; >60 % is amber.
/// - Battery: connected (green), disconnected (accent), low (amber), critical
///   (red); bar shows the charge level.
pub fn draw_osd(
    renderer: &mut Renderer,
    cfg: &Config,
    kind: OsdKind,
    value: u8,
    muted: bool,
    w: u32,
    h: u32,
) {
    let pal = &cfg.palette;
    let (wf, hf) = (w as f32, h as f32);
    // Leave a 2 px margin so the rounded border is not clipped.
    let (px, py) = (2.0f32, 2.0f32);
    let (pw, ph) = (wf - 4.0, hf - 4.0);
    renderer.fill_round_rect(px, py, pw, ph, 18.0, pal.bg);

    let warning = cfg.widget("battery").i_or("warning", 20).clamp(1, 100) as u8;
    let critical = cfg
        .widget("battery")
        .i_or("critical", 10)
        .clamp(0, warning as i64) as u8;
    let alert_col = match kind {
        OsdKind::Volume if !muted && value > 100 => Some(OVER_VOLUME),
        OsdKind::Brightness if value > BRIGHTNESS_WARN => Some(OVER_VOLUME),
        OsdKind::Battery(BatteryEvent::Low) => Some(OVER_VOLUME),
        OsdKind::Battery(BatteryEvent::Critical) => Some(BATTERY_DANGER),
        // Unplugged below the safe range keeps the warning colours; above it
        // falls through to the neutral grey below.
        OsdKind::Battery(BatteryEvent::Disconnected) if value <= critical => Some(BATTERY_DANGER),
        OsdKind::Battery(BatteryEvent::Disconnected) if value <= warning => Some(OVER_VOLUME),
        _ => None,
    };
    let accent_col = match kind {
        // Connected: accent purple. Unplugged with enough charge: palette grey.
        OsdKind::Battery(BatteryEvent::Disconnected) => pal.muted,
        _ => pal.accent,
    };
    let primary = alert_col.unwrap_or(accent_col);
    let highlight = alert_col.is_some() || matches!(kind, OsdKind::Battery(_));
    let border_col = if highlight {
        pal.border.lerp(primary, 0.5)
    } else {
        pal.border
    };
    renderer.stroke_round_rect(px, py, pw, ph, 18.0, 1.5, border_col);

    // Icon bubble on the left.
    let bubble = 46.0f32;
    let bx = px + 16.0;
    let by = py + (ph - bubble) / 2.0;
    renderer.fill_round_rect(bx, by, bubble, bubble, bubble / 2.0, pal.surface_hi);
    renderer.stroke_round_rect(
        bx,
        by,
        bubble,
        bubble,
        bubble / 2.0,
        1.0,
        if highlight {
            primary.with_alpha(160)
        } else {
            pal.border.with_alpha(160)
        },
    );
    let (icon, icon_col) = match kind {
        OsdKind::Volume => {
            if muted {
                ("󰖁", pal.muted)
            } else if value > 100 {
                ("󰕾", OVER_VOLUME)
            } else {
                let idx =
                    ((value as usize * OSD_VOL_ICONS.len()) / 100).min(OSD_VOL_ICONS.len() - 1);
                (OSD_VOL_ICONS[idx], pal.fg)
            }
        }
        OsdKind::Brightness => {
            let idx = ((value as usize * OSD_BL_ICONS.len()) / 100).min(OSD_BL_ICONS.len() - 1);
            (
                OSD_BL_ICONS[idx],
                if value > BRIGHTNESS_WARN {
                    OVER_VOLUME
                } else {
                    pal.fg
                },
            )
        }
        OsdKind::Battery(BatteryEvent::Connected) => {
            (if value >= 100 { "󰁹" } else { "󰂄" }, primary)
        }
        OsdKind::Battery(_) => (osd_battery_icon(value), primary),
    };
    let icon_size = 26.0f32;
    // Center by the glyph's actual ink bounds, not font metrics: sun/gear
    // icons otherwise sit a few pixels right/up from the bubble centre.
    renderer.draw_icon_centered(
        icon,
        icon_size,
        Weight::NORMAL,
        icon_col,
        bx + bubble / 2.0,
        by + bubble / 2.0,
    );

    // Text area on the right: label, value, progress bar.
    let x0 = bx + bubble + 16.0;
    let x1 = px + pw - 18.0;
    let bw = (x1 - x0).max(1.0);
    let label_size = 13.0f32;
    let value_size = 15.0f32;
    let top_cy = py + 23.0;
    let label = match kind {
        OsdKind::Volume => "Volumen",
        OsdKind::Brightness => "Brillo",
        OsdKind::Battery(BatteryEvent::Connected) => "Cargador conectado",
        OsdKind::Battery(BatteryEvent::Disconnected) => "Cargador desconectado",
        OsdKind::Battery(BatteryEvent::Low) => "Batería baja",
        OsdKind::Battery(BatteryEvent::Critical) => "Batería crítica",
    };
    renderer.draw_rich(
        x0,
        top_cy,
        label,
        label_size,
        label_size,
        Weight::NORMAL,
        pal.muted,
    );
    let value_text = if muted {
        "Silenciado".to_string()
    } else {
        format!("{value}%")
    };
    let value_col = if muted {
        pal.muted
    } else if let Some(c) = alert_col {
        c
    } else if matches!(kind, OsdKind::Battery(_)) {
        primary
    } else {
        pal.fg
    };
    let vw = renderer.measure_rich(&value_text, value_size, value_size, Weight::BOLD);
    renderer.draw_rich(
        x1 - vw,
        top_cy,
        &value_text,
        value_size,
        value_size,
        Weight::BOLD,
        value_col,
    );

    // Progress bar.
    let bar_y = py + 45.0;
    let bar_h = 10.0f32;
    let track = pal.surface_hi.lerp(pal.border, 0.28);
    renderer.fill_round_rect(x0, bar_y, bw, bar_h, bar_h / 2.0, track);
    let bar_r = |width: f32| (bar_h / 2.0).min(width / 2.0).max(0.0);
    match kind {
        OsdKind::Volume => {
            // 0–200 % scale: 100 % is the midpoint tick.
            let frac = (value as f32 / 200.0).clamp(0.0, 1.0);
            let half = bw * 0.5;
            let normal = if muted {
                (value as f32 / 200.0).clamp(0.0, 0.5)
            } else {
                (value.min(100) as f32 / 200.0).clamp(0.0, 0.5)
            };
            let nw = bw * normal;
            if nw > 0.0 {
                let col = if muted {
                    pal.muted.with_alpha(170)
                } else {
                    pal.accent
                };
                renderer.fill_round_rect(x0, bar_y, nw, bar_h, bar_r(nw), col);
            }
            if !muted && value > 100 {
                let ow = (bw * frac - half).max(0.0);
                if ow > 0.0 {
                    renderer.fill_round_rect(x0 + half, bar_y, ow, bar_h, bar_r(ow), OVER_VOLUME);
                }
            }
            // 100 % threshold tick.
            renderer.fill_rect(
                x0 + half - 1.0,
                bar_y - 3.0,
                2.0,
                bar_h + 6.0,
                pal.fg.with_alpha(90),
            );
        }
        OsdKind::Brightness => {
            // 0–100 % scale; up to 60 % safe (accent), above that amber.
            let frac = (value as f32 / 100.0).clamp(0.0, 1.0);
            let safe = bw * (BRIGHTNESS_WARN as f32 / 100.0);
            let safe_w = (bw * frac).min(safe);
            if safe_w > 0.0 {
                renderer.fill_round_rect(x0, bar_y, safe_w, bar_h, bar_r(safe_w), pal.accent);
            }
            if value > BRIGHTNESS_WARN {
                let ow = (bw * frac - safe).max(0.0);
                if ow > 0.0 {
                    renderer.fill_round_rect(x0 + safe, bar_y, ow, bar_h, bar_r(ow), OVER_VOLUME);
                }
            }
            // 60 % threshold tick.
            renderer.fill_rect(
                x0 + safe - 1.0,
                bar_y - 3.0,
                2.0,
                bar_h + 6.0,
                pal.fg.with_alpha(90),
            );
        }
        OsdKind::Battery(_) => {
            let frac = (value as f32 / 100.0).clamp(0.0, 1.0);
            let fw = bw * frac;
            if fw > 0.0 {
                renderer.fill_round_rect(x0, bar_y, fw, bar_h, bar_r(fw), primary);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn renderer(cfg: &Config) -> Renderer {
        Renderer::new(&cfg.bar.font, &cfg.bar.icon_font)
    }

    #[test]
    fn month_arithmetic_crosses_years_and_days_in_month() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        assert_eq!(
            add_months(d, 1),
            NaiveDate::from_ymd_opt(2027, 1, 15).unwrap()
        );
        assert_eq!(
            add_months(d, -12),
            NaiveDate::from_ymd_opt(2025, 12, 15).unwrap()
        );
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(days_in_month(2026, 12), 31);
        assert_eq!(days_in_month(2026, 4), 30);
    }

    #[test]
    fn calendar_has_navigation_and_day_hits() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        r.resize(CALENDAR_W, CALENDAR_H);
        let state = CalendarState::new();
        let hits = draw_calendar(&mut r, &cfg, &state, CALENDAR_W, CALENDAR_H);
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::CalendarShift(-1))))
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::CalendarShift(1))))
        );
        let day_hits = hits
            .iter()
            .filter(|h| matches!(h.actions.click, Some(Action::ClosePopup)))
            .count();
        let today = Local::now().date_naive();
        assert_eq!(day_hits as u32, days_in_month(today.year(), today.month()));
        for hit in &hits {
            assert!(hit.x >= 0.0 && hit.x + hit.w <= CALENDAR_W as f32 + 0.01);
        }
    }

    #[test]
    fn network_popup_lists_and_prompts_password() {
        use crate::state::WifiNetwork;
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        r.resize(NETWORK_W, NETWORK_H);
        let wifi = WifiState {
            available: true,
            enabled: true,
            networks: vec![
                WifiNetwork {
                    ssid: "Casa".into(),
                    strength: 90,
                    secured: true,
                    connected: true,
                    known: true,
                },
                WifiNetwork {
                    ssid: "Abierta".into(),
                    strength: 40,
                    secured: false,
                    connected: false,
                    known: false,
                },
                WifiNetwork {
                    ssid: "Vecina".into(),
                    strength: 70,
                    secured: true,
                    connected: false,
                    known: false,
                },
            ],
            error: None,
            connecting: None,
        };
        let hits = draw_network(
            &mut r,
            &cfg,
            &NetworkPopupState::new(),
            &wifi,
            NETWORK_W,
            NETWORK_H,
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiToggle)))
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiScan)))
        );
        for ssid in ["Casa", "Abierta", "Vecina"] {
            assert!(hits.iter().any(|h| matches!(
                &h.actions.click,
                Some(Action::WifiSelect(s)) if s == ssid
            )));
        }
        assert!(
            hits.iter()
                .any(|h| matches!(&h.actions.scroll_down, Some(Action::WifiScroll(1))))
        );

        // Password prompt replaces the list and exposes submit/cancel.
        let state = NetworkPopupState {
            password: Some(PasswordPrompt {
                ssid: "Vecina".into(),
                input: "secreto".into(),
            }),
            ..Default::default()
        };
        let hits = draw_network(&mut r, &cfg, &state, &wifi, NETWORK_W, NETWORK_H);
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiPasswordSubmit)))
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiPasswordCancel)))
        );
        assert!(
            !hits
                .iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiSelect(_))))
        );

        // Disabled radio keeps toggle/refresh but shows no networks.
        let off = WifiState {
            enabled: false,
            ..wifi.clone()
        };
        let hits = draw_network(
            &mut r,
            &cfg,
            &NetworkPopupState::new(),
            &off,
            NETWORK_W,
            NETWORK_H,
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiToggle)))
        );
        assert!(
            !hits
                .iter()
                .any(|h| matches!(h.actions.click, Some(Action::WifiSelect(_))))
        );

        let mut st = NetworkPopupState::new();
        network_clamp(&mut st, 3, NETWORK_H);
        network_scroll(&mut st, 20, NETWORK_H, 1);
        assert_eq!(st.scroll, 1);
        st.selected = 19;
        network_clamp(&mut st, 20, NETWORK_H);
        assert_eq!(st.selected, 19);
        let rows = network_visible_rows(NETWORK_H);
        assert!(st.scroll + rows >= 20);
    }

    #[test]
    fn power_menu_has_four_commands() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        r.resize(POWER_W, POWER_H);
        let hits = draw_power(&mut r, &cfg, &PowerState::new(), POWER_W, POWER_H);
        let cmds: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::PowerCommand(c)) => Some(c.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            cmds,
            vec![
                "systemctl poweroff",
                "systemctl reboot",
                "systemctl suspend",
                "niri msg action quit -s"
            ]
        );
        let mut cfg2 = cfg.clone();
        let mut wc = cfg2.widget("power");
        wc.strings
            .insert("logout".into(), "loginctl terminate-user me".into());
        cfg2.widgets.insert("power".into(), wc);
        assert_eq!(power_command(&cfg2, "logout"), "loginctl terminate-user me");
    }

    #[test]
    fn launcher_grid_draws_cells_and_scroll_hit() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        r.resize(LAUNCHER_W, LAUNCHER_H);
        let apps: Vec<AppEntry> = (0..12)
            .map(|i| AppEntry {
                id: format!("app{i}"),
                name: format!("App {i}"),
                exec: vec!["true".into()],
                terminal: false,
                icon: None,
            })
            .collect();
        let icons = HashMap::new();
        let mut state = LauncherState::new();
        state.query = "app".into();
        let hits = draw_launcher(&mut r, &cfg, &state, &apps, &icons, LAUNCHER_W, LAUNCHER_H);
        // One background scroll hit + one hit per visible result (all 12 fit in 5x5).
        let ids: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::LauncherLaunch(id)) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 12);
        assert_eq!(ids[0], "app0");
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.scroll_down, Some(Action::LauncherScroll(1))))
        );
        // Filtering narrows the grid.
        state.query = "App 1".into();
        let hits = draw_launcher(&mut r, &cfg, &state, &apps, &icons, LAUNCHER_W, LAUNCHER_H);
        let ids: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::LauncherLaunch(id)) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["app1", "app10", "app11"]);
    }

    #[test]
    fn launcher_scroll_and_clamp_keep_selection_visible() {
        let (_, rows) = launcher_grid_metrics(LAUNCHER_W, LAUNCHER_H);
        assert_eq!(rows, 5);
        let mut state = LauncherState::new();
        // 60 apps = 12 rows; page 5 rows.
        launcher_clamp(&mut state, 60, LAUNCHER_W, LAUNCHER_H);
        assert_eq!((state.selected, state.scroll), (0, 0));
        launcher_scroll(&mut state, 60, LAUNCHER_W, LAUNCHER_H, 2);
        assert_eq!(state.scroll, 2);
        assert!(state.selected / LAUNCHER_COLS >= 2);
        // Clamp at the bottom.
        launcher_scroll(&mut state, 60, LAUNCHER_W, LAUNCHER_H, 100);
        assert_eq!(state.scroll, 12 - rows);
        // Moving selection to the last cell scrolls the grid.
        state.selected = 59;
        launcher_clamp(&mut state, 60, LAUNCHER_W, LAUNCHER_H);
        assert_eq!(state.scroll, 12 - rows);
    }

    fn sample_menu() -> MenuTree {
        let leaf = |id: i32, label: &str, enabled: bool| MenuNode {
            id,
            label: label.into(),
            enabled,
            separator: false,
            has_children: false,
            toggle: None,
            icon: None,
            children: vec![],
        };
        let mut sub = leaf(20, "Desconectar", true);
        sub.children = vec![];
        let parent = MenuNode {
            id: 10,
            label: "Wifi".into(),
            enabled: true,
            separator: false,
            has_children: true,
            toggle: None,
            icon: None,
            children: vec![leaf(21, "Desconectar", true), leaf(22, "Info", false)],
        };
        MenuTree {
            service: ":1.5".into(),
            path: "/Menu".into(),
            root: vec![
                leaf(1, "Cabecera", false),
                MenuNode {
                    id: 2,
                    label: String::new(),
                    enabled: true,
                    separator: true,
                    has_children: false,
                    toggle: None,
                    icon: None,
                    children: vec![],
                },
                parent,
                leaf(3, "Salir", true),
            ],
        }
    }

    #[test]
    fn tray_menu_navigates_submenus_and_clicks() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        let tree = sample_menu();
        let root = tray_menu_level(&tree, &[]);
        let (w, h) = tray_menu_size(&mut r, &cfg, root, false);
        r.resize(w, h);
        let hits = draw_tray_menu(&mut r, &cfg, root, false, w, h);
        // Disabled header has no hit; separator neither; parent navigates; leaf clicks.
        assert!(
            hits.iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuNavigate(10))))
        );
        assert!(
            hits.iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuClick(3))))
        );
        assert!(
            !hits
                .iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuClick(1))))
        );
        assert_eq!(hits.len(), 2);

        // Enter the submenu: the second child is disabled, so only one click hit + back.
        let sub = tray_menu_level(&tree, &[2]);
        assert_eq!(sub.len(), 2);
        let (w2, h2) = tray_menu_size(&mut r, &cfg, sub, true);
        r.resize(w2, h2);
        let hits = draw_tray_menu(&mut r, &cfg, sub, true, w2, h2);
        assert!(
            hits.iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuNavigate(-1))))
        );
        assert!(
            hits.iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuClick(21))))
        );
        assert!(
            !hits
                .iter()
                .any(|x| matches!(x.actions.click, Some(Action::TrayMenuClick(22))))
        );
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn toasts_draw_newest_first_with_dismiss_actions() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        let notifs = vec![
            NotifView {
                id: 1,
                app_name: "App".into(),
                summary: "Primera".into(),
                body: "cuerpo".into(),
            },
            NotifView {
                id: 2,
                app_name: "App".into(),
                summary: "Segunda".into(),
                body: String::new(),
            },
        ];
        let h = toasts_height(notifs.len());
        assert_eq!(h, 16 + 2 * 74 + 8);
        r.resize(TOAST_W, h);
        let hits = draw_toasts(&mut r, &cfg, &notifs, TOAST_W, h);
        let ids: Vec<u32> = hits
            .iter()
            .filter_map(|hit| match hit.actions.click {
                Some(Action::DismissNotification(id)) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![2, 1]);
        assert_eq!(toasts_height(0), 0);
        assert_eq!(toasts_height(10), 16 + 3 * 74 + 2 * 8);
    }
    #[test]
    fn osd_draws_normal_over_and_muted_volume() {
        let cfg = Config::default();
        let mut r = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let (w, h) = (OSD_W, OSD_H);
        let sample = |r: &Renderer, x: u32, y: u32| -> (u8, u8, u8) {
            let mut buf = vec![0u8; (w * h * 4) as usize];
            r.copy_to_argb(&mut buf);
            let i = ((y * w + x) * 4) as usize;
            (buf[i + 2], buf[i + 1], buf[i])
        };
        // Bar geometry: x0=80, bw=260; midpoint (100%) at x=210; y=52.
        // 50% volume -> accent fill at x=100, no amber anywhere.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Volume, 50, false, w, h);
        let c = sample(&r, 100, 52);
        let a = cfg.palette.accent;
        assert!((c.0 as i32 - a.r as i32).abs() <= 2 && (c.1 as i32 - a.g as i32).abs() <= 2);
        // 150% volume -> amber over-amplified segment at x=260 (inside 50-75%).
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Volume, 150, false, w, h);
        let c = sample(&r, 260, 52);
        assert!(
            c.0 > 240 && (120..=190).contains(&c.1) && c.2 < 100,
            "amber expected: {c:?}"
        );
        // Normal part stays accent.
        let c = sample(&r, 100, 52);
        assert!((c.0 as i32 - a.r as i32).abs() <= 2 && (c.1 as i32 - a.g as i32).abs() <= 2);
        // Muted draws without panicking.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Volume, 75, true, w, h);
        // Brightness full and zero draw without panicking.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 100, false, w, h);
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 0, false, w, h);
    }
    #[test]
    fn osd_brightness_warns_in_amber_above_60_and_icon_is_centered() {
        let cfg = Config::default();
        let mut r = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let (w, h) = (OSD_W, OSD_H);
        let pixels = |r: &Renderer| -> Vec<u8> {
            let mut buf = vec![0u8; (w * h * 4) as usize];
            r.copy_to_argb(&mut buf);
            buf
        };
        let rgb = |buf: &[u8], x: u32, y: u32| -> (u8, u8, u8) {
            let i = ((y * w + x) * 4) as usize;
            (buf[i + 2], buf[i + 1], buf[i])
        };
        // Bar geometry: x0=80, bw=260; 60% threshold at x=236.
        // 50% is entirely accent.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 50, false, w, h);
        let buf = pixels(&r);
        let c = rgb(&buf, 100, 52);
        let acc = cfg.palette.accent;
        assert!((c.0 as i32 - acc.r as i32).abs() <= 2 && (c.1 as i32 - acc.g as i32).abs() <= 2);
        // 60% (not above threshold) still has no amber segment.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 60, false, w, h);
        let buf = pixels(&r);
        let c = rgb(&buf, 260, 52);
        assert!(
            !(c.0 > 220 && c.1 < 190 && c.2 < 110),
            "unexpected amber at 60%: {c:?}"
        );
        // 80%: 60-80% segment is amber, 0-60% stays accent.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 80, false, w, h);
        let buf = pixels(&r);
        let c = rgb(&buf, 260, 52);
        assert!(
            c.0 > 240 && (120..=190).contains(&c.1) && c.2 < 100,
            "amber expected: {c:?}"
        );
        let c = rgb(&buf, 100, 52);
        assert!((c.0 as i32 - acc.r as i32).abs() <= 2 && (c.1 as i32 - acc.g as i32).abs() <= 2);

        // Icon ink center matches the bubble center (41, 40) within 1 px.
        // Use 50% so the icon is drawn in the normal light foreground colour.
        r.resize(w, h);
        draw_osd(&mut r, &cfg, OsdKind::Brightness, 50, false, w, h);
        let buf = pixels(&r);
        let mut minx = u32::MAX;
        let mut maxx = 0u32;
        let mut miny = u32::MAX;
        let mut maxy = 0u32;
        for y in 15..65u32 {
            for x in 16..66u32 {
                let (rr, gg, bb) = rgb(&buf, x, y);
                if rr > 140 && gg > 140 && bb > 140 && rr.abs_diff(gg) < 40 {
                    minx = minx.min(x);
                    maxx = maxx.max(x);
                    miny = miny.min(y);
                    maxy = maxy.max(y);
                }
            }
        }
        assert!(minx != u32::MAX, "no icon ink found");
        let cx = (minx + maxx + 1) as f32 / 2.0;
        let cy = (miny + maxy + 1) as f32 / 2.0;
        assert!((cx - 41.0).abs() <= 1.0, "icon x center {cx} vs 41");
        assert!((cy - 40.0).abs() <= 1.0, "icon y center {cy} vs 40");
    }
    #[test]
    fn osd_battery_events_use_distinct_colors() {
        let cfg = Config::default();
        let mut r = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let (w, h) = (OSD_W, OSD_H);
        let sample = |r: &Renderer, x: u32, y: u32| -> (u8, u8, u8) {
            let mut buf = vec![0u8; (w * h * 4) as usize];
            r.copy_to_argb(&mut buf);
            let i = ((y * w + x) * 4) as usize;
            (buf[i + 2], buf[i + 1], buf[i])
        };
        // Bar: x0=80, bw=260, y=52. At 80% the fill reaches x=288.
        let cases = [
            (BatteryEvent::Connected, 80, 100, cfg.palette.accent),
            (BatteryEvent::Disconnected, 80, 100, cfg.palette.muted),
            (BatteryEvent::Low, 15, 90, Rgba::rgb(0xff, 0x9f, 0x43)),
            (BatteryEvent::Critical, 5, 85, Rgba::rgb(0xff, 0x5c, 0x6c)),
            // Unplugged inside the warning/critical range keeps warning colours.
            (
                BatteryEvent::Disconnected,
                15,
                90,
                Rgba::rgb(0xff, 0x9f, 0x43),
            ),
            (
                BatteryEvent::Disconnected,
                5,
                85,
                Rgba::rgb(0xff, 0x5c, 0x6c),
            ),
        ];
        for (event, value, sx, expected) in cases {
            r.resize(w, h);
            draw_osd(&mut r, &cfg, OsdKind::Battery(event), value, false, w, h);
            let c = sample(&r, sx, 52);
            assert!(
                (c.0 as i32 - expected.r as i32).abs() <= 2
                    && (c.1 as i32 - expected.g as i32).abs() <= 2
                    && (c.2 as i32 - expected.b as i32).abs() <= 2,
                "{event:?} at {value}%: got {c:?}, expected {expected:?}"
            );
        }
    }
}
