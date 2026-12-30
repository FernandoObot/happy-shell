use chrono::{Datelike, Local, Months, NaiveDate};
use cosmic_text::Weight;

use crate::bar::{Action, Hit, HitActions};
use crate::config::{Config, Palette, Rgba};
use crate::launcher::{self, AppEntry};
use crate::render::Renderer;
use crate::state::NotifView;

pub const CALENDAR_W: u32 = 300;
pub const CALENDAR_H: u32 = 300;
pub const LAUNCHER_W: u32 = 560;
pub const LAUNCHER_H: u32 = 396;
pub const POWER_W: u32 = 260;
pub const POWER_H: u32 = 208;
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
    pub selected: usize,
}

impl LauncherState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            selected: 0,
        }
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
// Shared drawing helpers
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

fn draw_card(renderer: &mut Renderer, cfg: &Config, x: f32, y: f32, w: f32, h: f32, radius: f32) {
    renderer.fill_round_rect(x, y, w, h, radius, cfg.palette.bg.with_alpha(252));
    renderer.stroke_round_rect(x, y, w, h, radius, 1.0, cfg.palette.border);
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
    // Did we leave anything unplaced?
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
    let radius = cfg.bar.radius + 3.0;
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
// Launcher
// ---------------------------------------------------------------------------

pub fn draw_launcher(
    renderer: &mut Renderer,
    cfg: &Config,
    state: &LauncherState,
    apps: &[AppEntry],
    w: u32,
    h: u32,
) -> Vec<Hit> {
    let (wf, hf) = (w as f32, h as f32);
    let pal = &cfg.palette;
    let fs = cfg.bar.font_size;
    let radius = cfg.bar.radius + 3.0;
    let mut hits = Vec::new();
    draw_card(renderer, cfg, 0.0, 0.0, wf, hf, radius);

    let pad = 16.0;
    let search_y = pad + 14.0;
    let prompt_w = text(
        renderer,
        cfg,
        pad,
        search_y,
        "󰍉",
        fs,
        Weight::NORMAL,
        pal.accent,
    );
    let qx = pad + prompt_w.max(14.0) + 10.0;
    if state.query.is_empty() {
        text(
            renderer,
            cfg,
            qx,
            search_y,
            "buscar aplicación…",
            fs,
            Weight::NORMAL,
            pal.faint,
        );
    } else {
        let qw = text(
            renderer,
            cfg,
            qx,
            search_y,
            &state.query,
            fs,
            Weight::NORMAL,
            pal.fg,
        );
        renderer.fill_rect(qx + qw + 3.0, search_y - 8.0, 7.0, 15.0, pal.accent);
    }
    let sep_y = pad + 28.0;
    renderer.fill_rect(pad, sep_y, wf - 2.0 * pad, 1.0, pal.border);

    let results = launcher::filter(apps, &state.query);
    let row_top = sep_y + 8.0;
    let row_h = 32.0;
    let list_x = pad - 4.0;
    let list_w = wf - 2.0 * (pad - 4.0);
    let footer_space = 22.0;
    let max_rows = (((hf - row_top - footer_space) / row_h).floor() as usize).max(1);
    if results.is_empty() {
        text(
            renderer,
            cfg,
            pad + 2.0,
            row_top + row_h / 2.0,
            "sin resultados",
            fs,
            Weight::NORMAL,
            pal.muted,
        );
    } else {
        let selected = state.selected.min(results.len() - 1);
        for (i, app) in results.iter().take(max_rows).enumerate() {
            let y = row_top + i as f32 * row_h;
            let cy = y + row_h / 2.0;
            let is_sel = i == selected;
            let color = if is_sel {
                renderer.fill_round_rect(list_x, y + 1.0, list_w, row_h - 2.0, 6.0, pal.accent);
                on_color(pal)
            } else {
                pal.fg
            };
            let weight = if is_sel { Weight::BOLD } else { Weight::NORMAL };
            let name = truncate_to_width(renderer, cfg, &app.name, fs, weight, list_w - 28.0);
            text(renderer, cfg, pad + 6.0, cy, &name, fs, weight, color);
            hits.push(Hit {
                x: list_x,
                y,
                w: list_w,
                h: row_h,
                actions: HitActions {
                    click: Some(Action::LauncherLaunch(app.id.clone())),
                    ..Default::default()
                },
            });
        }
    }

    let hint = "enter abrir · ↑↓ elegir · esc cerrar";
    let hint_size = (fs - 3.0).max(8.0);
    let hw = measure(renderer, cfg, hint, hint_size, Weight::NORMAL);
    text(
        renderer,
        cfg,
        wf - pad - hw,
        hf - 13.0,
        hint,
        hint_size,
        Weight::NORMAL,
        pal.faint,
    );
    hits
}

// ---------------------------------------------------------------------------
// Power menu
// ---------------------------------------------------------------------------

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
    let radius = cfg.bar.radius + 3.0;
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
    let mut hits = Vec::new();
    let pad = TOAST_PAD as f32;
    let card_w = w as f32 - 2.0 * pad;
    let card_h = TOAST_CARD_H as f32;
    for (i, n) in notifications.iter().rev().take(MAX_TOASTS).enumerate() {
        let y = pad + i as f32 * (card_h + TOAST_GAP as f32);
        draw_card(renderer, cfg, pad, y, card_w, card_h, 6.0);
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
        // Config overrides the command.
        let mut cfg2 = cfg.clone();
        let mut wc = cfg2.widget("power");
        wc.strings
            .insert("logout".into(), "loginctl terminate-user me".into());
        cfg2.widgets.insert("power".into(), wc);
        assert_eq!(power_command(&cfg2, "logout"), "loginctl terminate-user me");
    }

    #[test]
    fn launcher_draws_rows_with_launch_actions() {
        let cfg = Config::default();
        let mut r = renderer(&cfg);
        r.resize(LAUNCHER_W, LAUNCHER_H);
        let apps = vec![
            AppEntry {
                id: "firefox".into(),
                name: "Firefox".into(),
                exec: vec!["firefox".into()],
                terminal: false,
            },
            AppEntry {
                id: "htop".into(),
                name: "Htop".into(),
                exec: vec!["htop".into()],
                terminal: true,
            },
        ];
        let mut state = LauncherState::new();
        state.query = "f".into();
        let hits = draw_launcher(&mut r, &cfg, &state, &apps, LAUNCHER_W, LAUNCHER_H);
        let ids: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::LauncherLaunch(id)) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["firefox"]);

        state.query.clear();
        let hits = draw_launcher(&mut r, &cfg, &state, &apps, LAUNCHER_W, LAUNCHER_H);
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
}
