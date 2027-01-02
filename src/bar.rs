use chrono::Local;
use cosmic_text::Weight;
use niri_ipc::Workspace;

use crate::config::{Config, Rgba, Separator, WidgetCfg};
use crate::niri;
use crate::render::Renderer;
use crate::state::{BatteryStatus, NetworkKind, PlaybackStatus, Widgets};

const WS_PAD: f32 = 7.0;
const WS_GAP: f32 = 3.0;

// Yami-style block gauges (6 segments of 8px slots with 2px gaps = 48x10).
const GAUGE_SEG_W: f32 = 8.0;
const GAUGE_GAP: f32 = 2.0;
const GAUGE_HEIGHT: f32 = 10.0;
/// Horizontal space between a gauge and the text next to it.
const GAUGE_TEXT_GAP: f32 = 6.0;
const SEPARATOR_LINE_HEIGHT: f32 = 12.0;
const SEPARATOR_DOT: f32 = 2.0;

// Default formats: graphite + block gauges for system stats, icons elsewhere.
const CPU_FMT: &str = "cpu {gauge} {usage}%";
const MEM_FMT: &str = "ram {gauge} {used:0.1f}G";
const TEMP_FMT: &str = "temp {gauge} {temperatureC}°C";
const TEMP_CRIT_FMT: &str = "temp {gauge} {temperatureC}°C";
const BT_FMT: &str = "󰂯";
const BT_CONNECTED_FMT: &str = "󰂱";
const NET_WIFI: &str = "󰖩";
const NET_ETH: &str = "󰈀 wired";
const NET_DISCONNECTED: &str = "󰤮";
const VOL_FMT: &str = "{icon} {volume}%";
/// Maximum sink volume allowed by the scroll-up action (200 %).
const VOLUME_MAX: u8 = 200;
const VOL_MUTED: &str = "󰖁";
const VOL_ICONS: &[&str] = &["󰕿", "󰖀", "󰕾"];
const MIC_FMT: &str = "{format_source}";
const MIC_ON: &str = "󰍬";
const MIC_MUTED: &str = "󰍭";
const BAT_FMT: &str = "{icon} {capacity}%";
const BAT_CHARGING: &str = "󰂄 {capacity}%";
const BAT_PLUGGED: &str = "󰚥 {capacity}%";
const BAT_FULL: &str = "󰁹 {capacity}%";
const BAT_ICONS: &[&str] = &["󰂎", "󰁺", "󰁻", "󰁼", "󰁽", "󰁾", "󰁿", "󰂀", "󰂁", "󰂂", "󰁹"];
const BL_ICONS: &[&str] = &["󰃚", "󰃛", "󰃜", "󰃝", "󰃞", "󰃟", "󰃠"];
const MPRIS_FMT: &str = "{player_icon} {title} - {artist}";
const MPRIS_PAUSED_FMT: &str = "{status_icon} {title} - {artist}";
const MPRIS_PLAYER_ICON: &str = "󰝚";
const MPRIS_PAUSED_ICON: &str = "󰏤";
const POWER_FMT: &str = "";
const PREV_FMT: &str = "󰙣";
const NEXT_FMT: &str = "󰙡";
const PLAY_ICON: &str = "";
const PAUSE_ICON: &str = "";
const LAUNCHER_FMT: &str = "󰍉";
const READING_FMT: &str = "󰌵";

/// Which overlay popup to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupRequest {
    Calendar,
    Launcher,
    Power,
    Network,
}

/// Something the bar can do on click or scroll.
#[derive(Debug, Clone)]
pub enum Action {
    FocusWorkspace(u64),
    /// Run a shell command detached (`sh -c`).
    Run(String),
    ToggleBluetooth,
    /// Toggle Wi-Fi radio power through NetworkManager.
    WifiToggle,
    /// Request a fresh Wi-Fi scan.
    WifiScan,
    /// Pick a Wi-Fi network from the popup list.
    WifiSelect(String),
    /// Confirm the password prompt and connect.
    WifiPasswordSubmit,
    WifiPasswordCancel,
    /// Scroll the Wi-Fi list by N rows.
    WifiScroll(i32),
    TrayCall {
        service: String,
        path: String,
        method: TrayMethod,
    },
    /// Open (or toggle) an overlay popup.
    OpenPopup(PopupRequest),
    ClosePopup,
    /// Move the calendar month by a delta.
    CalendarShift(i32),
    /// Launch the application with this desktop id.
    LauncherLaunch(String),
    /// Run a power menu command.
    PowerCommand(String),
    /// Close the notification with this id.
    DismissNotification(u32),
    /// Open the DBusMenu of a tray item, anchored at anchor_x (bar-local px).
    TrayMenu {
        service: String,
        path: String,
        anchor_x: f32,
    },
    /// Enter a submenu by item id (or go back with -1).
    TrayMenuNavigate(i32),
    /// Click a DBusMenu item.
    TrayMenuClick(i32),
    /// Lock screen actions.
    LockSubmit,
    LockBackground,
    LockPowerMenu,
    LockPowerCommand(String),
    /// Cycle to the next desktop session in the greeter.
    SessionCycle,
    /// Force an immediate refresh of CPU / memory / temperature.
    RefreshSysMetrics,
    /// Raise/lower the backlight by 10 % (with OSD).
    BrightnessStep(i32),
    /// Toggle the warm reading / night-light mode.
    ToggleReading,
    /// Scroll the launcher grid by N rows.
    LauncherScroll(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMethod {
    Activate,
    ContextMenu,
}

#[derive(Debug, Clone, Default)]
pub struct HitActions {
    pub click: Option<Action>,
    pub right_click: Option<Action>,
    pub scroll_up: Option<Action>,
    pub scroll_down: Option<Action>,
    /// Text shown in a small tooltip while the pointer hovers this region.
    pub tooltip: Option<String>,
}

impl HitActions {
    pub fn is_empty(&self) -> bool {
        self.click.is_none()
            && self.right_click.is_none()
            && self.scroll_up.is_none()
            && self.scroll_down.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub actions: HitActions,
}

impl Hit {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

struct Ctx<'a> {
    cfg: &'a Config,
    widgets: &'a Widgets,
    workspaces: &'a [&'a Workspace],
    clock: &'a str,
}

enum Run {
    Text {
        text: String,
        color: Rgba,
        weight: Weight,
    },
    /// Fixed horizontal gap in pixels.
    Space(f32),
    /// Pixel block gauge (yami-style segmented bar).
    Gauge {
        fraction: f32,
        segments: usize,
        filled: Rgba,
        empty: Rgba,
        highlight: Rgba,
    },
}

impl Run {
    fn text(text: String, color: Rgba, weight: Weight) -> Self {
        Run::Text {
            text,
            color,
            weight,
        }
    }
}

struct WidgetContent {
    runs: Vec<Run>,
    actions: HitActions,
}

/// Render the full bar into the renderer and return clickable regions.
pub fn draw_bar(
    renderer: &mut Renderer,
    cfg: &Config,
    widgets: &Widgets,
    workspaces: &[&Workspace],
    width: f32,
    height: f32,
    clock: &str,
) -> Vec<Hit> {
    let bar = &cfg.bar;
    let mut hits = Vec::new();
    let ctx = Ctx {
        cfg,
        widgets,
        workspaces,
        clock,
    };

    // Build every module (layout + text shaping) once for this frame, then draw.
    let left = build_section(renderer, &ctx, &bar.modules_left);
    let center = build_section(renderer, &ctx, &bar.modules_center);
    let right = build_section(renderer, &ctx, &bar.modules_right);

    // Graphite panel with a crisp 1px outline.
    renderer.fill_round_rect(0.0, 0.0, width, height, bar.radius, cfg.palette.bg);
    if bar.border_width > 0 {
        renderer.stroke_round_rect(
            0.0,
            0.0,
            width,
            height,
            bar.radius,
            bar.border_width as f32,
            cfg.palette.border,
        );
    }

    let pad = bar.padding;
    let mut x = pad;
    draw_section(renderer, &ctx, &left, &mut x, height, &mut hits);

    let center_w = section_width(&center, cfg);
    let mut x = ((width - center_w) / 2.0).max(pad);
    draw_section(renderer, &ctx, &center, &mut x, height, &mut hits);

    let right_w = section_width(&right, cfg);
    let mut x = (width - pad - right_w).max(pad);
    draw_section(renderer, &ctx, &right, &mut x, height, &mut hits);

    hits
}

enum ModuleKind {
    Workspaces(Vec<WsItem>),
    Tray,
    Content(WidgetContent),
}

/// A module laid out (and text-shaped) for the current frame.
struct BuiltModule {
    name: String,
    kind: ModuleKind,
    width: f32,
}

/// Transport buttons hug the media widget: tight gap and no separator.
fn attaches_to_previous(name: &str) -> bool {
    matches!(name, "media-prev" | "media-play" | "media-next")
}

const TIGHT_GAP: f32 = 5.0;

fn build_section(renderer: &mut Renderer, ctx: &Ctx, names: &[String]) -> Vec<BuiltModule> {
    names
        .iter()
        .filter_map(|name| build_module(renderer, ctx, name))
        .collect()
}

fn build_module(renderer: &mut Renderer, ctx: &Ctx, name: &str) -> Option<BuiltModule> {
    let (kind, width) = match name {
        "workspaces" => {
            let items = measure_workspaces(renderer, ctx);
            let width = ws_total(&items);
            (ModuleKind::Workspaces(items), width)
        }
        "tray" => (ModuleKind::Tray, tray_width(ctx)),
        _ => {
            let content = widget_content(ctx, name)?;
            let width = content_width(renderer, ctx, &content);
            (ModuleKind::Content(content), width)
        }
    };
    (width > 0.0).then(|| BuiltModule {
        name: name.to_string(),
        kind,
        width,
    })
}

fn gauge_width(segments: usize) -> f32 {
    segments as f32 * GAUGE_SEG_W
}

fn separator_width(cfg: &Config) -> f32 {
    match cfg.bar.separator {
        Separator::None => 0.0,
        Separator::Line => 1.0,
        Separator::Dot => SEPARATOR_DOT,
    }
}

/// Space between two modules inside a section: gap + separator + gap.
fn module_spacing(cfg: &Config) -> f32 {
    2.0 * cfg.bar.gap + separator_width(cfg)
}

fn spacing_before(modules: &[BuiltModule], index: usize, cfg: &Config) -> f32 {
    if index == 0 {
        return 0.0;
    }
    if attaches_to_previous(&modules[index].name) {
        TIGHT_GAP
    } else {
        module_spacing(cfg)
    }
}

fn section_width(modules: &[BuiltModule], cfg: &Config) -> f32 {
    let mut total = 0.0;
    for (i, module) in modules.iter().enumerate() {
        total += module.width + spacing_before(modules, i, cfg);
    }
    total
}

fn run_width(renderer: &mut Renderer, ctx: &Ctx, run: &Run) -> f32 {
    match run {
        Run::Text { text, weight, .. } => renderer.measure_rich(
            text,
            ctx.cfg.bar.font_size,
            ctx.cfg.bar.icon_size(),
            *weight,
        ),
        Run::Space(w) => *w,
        Run::Gauge { segments, .. } => gauge_width(*segments),
    }
}

fn content_width(renderer: &mut Renderer, ctx: &Ctx, content: &WidgetContent) -> f32 {
    content
        .runs
        .iter()
        .map(|run| run_width(renderer, ctx, run))
        .sum()
}

fn draw_separator(renderer: &mut Renderer, cfg: &Config, x: f32, height: f32) {
    match cfg.bar.separator {
        Separator::None => {}
        Separator::Line => {
            let h = SEPARATOR_LINE_HEIGHT.min(height - 8.0).max(2.0);
            let y = ((height - h) / 2.0).round();
            renderer.fill_rect(x, y, 1.0, h, cfg.palette.border);
        }
        Separator::Dot => {
            let y = ((height - SEPARATOR_DOT) / 2.0).round();
            renderer.fill_rect(x, y, SEPARATOR_DOT, SEPARATOR_DOT, cfg.palette.faint);
        }
    }
}

/// Draw a segmented pixel gauge. Each segment fills partially; filled pixels
/// get a 1px top highlight, like yami's bar gauges.
#[allow(clippy::too_many_arguments)]
fn draw_gauge(
    renderer: &mut Renderer,
    x: f32,
    height: f32,
    fraction: f32,
    segments: usize,
    filled: Rgba,
    empty: Rgba,
    highlight: Rgba,
) {
    if segments == 0 {
        return;
    }
    let total = gauge_width(segments);
    let usable = total - GAUGE_GAP * (segments as f32 - 1.0);
    let base = (usable / segments as f32).floor();
    let rem = (usable - base * segments as f32).round() as usize;
    let y = ((height - GAUGE_HEIGHT) / 2.0).round();
    let value = fraction.clamp(0.0, 1.0);
    let mut cx = x;
    for i in 0..segments {
        let cw = base + if i < rem { 1.0 } else { 0.0 };
        renderer.fill_rect(cx, y, cw, GAUGE_HEIGHT, empty);
        let amount = (value * segments as f32 - i as f32).clamp(0.0, 1.0);
        let fw = (cw * amount).round();
        if fw > 0.0 {
            renderer.fill_rect(cx, y, fw, GAUGE_HEIGHT, filled);
            renderer.fill_rect(cx, y, fw, 1.0, highlight);
        }
        cx += cw + GAUGE_GAP;
    }
}

fn draw_section(
    renderer: &mut Renderer,
    ctx: &Ctx,
    modules: &[BuiltModule],
    x: &mut f32,
    height: f32,
    hits: &mut Vec<Hit>,
) {
    for (i, module) in modules.iter().enumerate() {
        if i > 0 {
            if attaches_to_previous(&module.name) {
                *x += TIGHT_GAP;
            } else {
                *x += ctx.cfg.bar.gap;
                draw_separator(renderer, ctx.cfg, *x, height);
                *x += separator_width(ctx.cfg) + ctx.cfg.bar.gap;
            }
        }
        match &module.kind {
            ModuleKind::Workspaces(items) => {
                draw_workspaces(renderer, ctx, items, *x, height, hits);
            }
            ModuleKind::Tray => {
                draw_tray(renderer, ctx, *x, height, hits);
            }
            ModuleKind::Content(content) => {
                draw_content(renderer, ctx, content, *x, height, hits);
            }
        }
        *x += module.width;
    }
}

fn draw_content(
    renderer: &mut Renderer,
    ctx: &Ctx,
    content: &WidgetContent,
    x: f32,
    height: f32,
    hits: &mut Vec<Hit>,
) {
    let font_size = ctx.cfg.bar.font_size;
    let icon_size = ctx.cfg.bar.icon_size();
    let mut cx = x;
    for run in &content.runs {
        match run {
            Run::Text {
                text,
                color,
                weight,
            } => {
                cx += renderer.draw_rich(
                    cx,
                    height / 2.0,
                    text,
                    font_size,
                    icon_size,
                    *weight,
                    *color,
                );
            }
            Run::Space(w) => cx += *w,
            Run::Gauge {
                fraction,
                segments,
                filled,
                empty,
                highlight,
            } => {
                draw_gauge(
                    renderer, cx, height, *fraction, *segments, *filled, *empty, *highlight,
                );
                cx += gauge_width(*segments);
            }
        }
    }
    let w = cx - x;
    if w > 0.0 && (!content.actions.is_empty() || content.actions.tooltip.is_some()) {
        hits.push(Hit {
            x,
            y: 0.0,
            w,
            h: height,
            actions: content.actions.clone(),
        });
    }
}

fn one(text: String, color: Rgba, actions: HitActions) -> Option<WidgetContent> {
    if text.is_empty() {
        return None;
    }
    Some(WidgetContent {
        runs: vec![Run::text(text, color, Weight::NORMAL)],
        actions,
    })
}

struct GaugeValue {
    fraction: f32,
    segments: usize,
    filled: Rgba,
}

/// Build a widget from a format template that may contain `{gauge}`.
/// Text before the gauge is drawn dimmed (label), the gauge in the middle and
/// the text after it as the value.
fn content_with_gauge(
    ctx: &Ctx,
    tpl: &str,
    vars: &[(&str, String)],
    gauge: Option<GaugeValue>,
    value_color: Rgba,
    actions: HitActions,
) -> Option<WidgetContent> {
    let pal = &ctx.cfg.palette;
    let mut runs: Vec<Run> = Vec::new();
    match (tpl.split_once("{gauge}"), gauge) {
        (Some((prefix, suffix)), Some(g)) => {
            let label = render_template(prefix.trim_end(), vars);
            if !label.is_empty() {
                runs.push(Run::text(label, pal.muted, Weight::NORMAL));
                runs.push(Run::Space(GAUGE_TEXT_GAP));
            }
            runs.push(Run::Gauge {
                fraction: g.fraction,
                segments: g.segments,
                filled: g.filled,
                empty: pal.gauge_empty(),
                highlight: pal.gauge_highlight(g.filled),
            });
            let value = render_template(suffix.trim_start(), vars);
            if !value.is_empty() {
                runs.push(Run::Space(GAUGE_TEXT_GAP));
                runs.push(Run::text(value, value_color, Weight::NORMAL));
            }
        }
        (Some(_), None) => {
            // Gauge disabled (or zero segments): fall back to plain text.
            let plain = tpl.replace("{gauge}", "");
            let text = render_template(&plain, vars)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                return None;
            }
            runs.push(Run::text(text, value_color, Weight::NORMAL));
        }
        (None, _) => {
            let text = render_template(tpl, vars);
            if text.is_empty() {
                return None;
            }
            runs.push(Run::text(text, value_color, Weight::NORMAL));
        }
    }
    if runs.is_empty() {
        None
    } else {
        Some(WidgetContent { runs, actions })
    }
}

fn gauge_segments(wc: &WidgetCfg, default: i64) -> usize {
    wc.i_or("gauge", default).clamp(0, 32) as usize
}

fn action_or(wc: &WidgetCfg, key: &str, default: Option<Action>) -> Option<Action> {
    match wc.s(key) {
        // An empty string explicitly disables the action.
        Some("") => None,
        Some(cmd) => Some(Action::Run(cmd.to_string())),
        None => default,
    }
}

fn cmd(s: &str) -> Option<Action> {
    Some(Action::Run(s.to_string()))
}

fn widget_actions(ctx: &Ctx, name: &str) -> HitActions {
    let wc = ctx.cfg.widget(name);
    HitActions {
        click: action_or(
            &wc,
            "click",
            match name {
                "bluetooth" => Some(Action::ToggleBluetooth),
                "clock" => Some(Action::OpenPopup(PopupRequest::Calendar)),
                "power" => Some(Action::OpenPopup(PopupRequest::Power)),
                "launcher" => Some(Action::OpenPopup(PopupRequest::Launcher)),
                "reading" => Some(Action::ToggleReading),
                // Click on the system stats refreshes them immediately (one-shot).
                "cpu" | "memory" | "temperature" => Some(Action::RefreshSysMetrics),
                "volume" | "pulseaudio" => cmd("wpctl set-mute @DEFAULT_SINK@ toggle"),
                "microphone" | "pulseaudio#microphone" => {
                    cmd("wpctl set-mute @DEFAULT_SOURCE@ toggle")
                }
                "network" => Some(Action::OpenPopup(PopupRequest::Network)),
                "media-prev" => cmd("playerctl previous"),
                "media-play" | "media-pause" => cmd("playerctl play-pause"),
                "media-next" => cmd("playerctl next"),
                _ => None,
            },
        ),
        right_click: action_or(
            &wc,
            "click-right",
            match name {
                "cpu" | "memory" | "temperature" => cmd("kitty -e btop"),
                "bluetooth" => cmd("blueman-manager"),
                "network" => cmd("nm-connection-editor"),
                "volume" | "pulseaudio" => cmd("pavucontrol"),
                _ => None,
            },
        ),
        scroll_up: action_or(
            &wc,
            "scroll-up",
            match name {
                // WirePlumber clamps the resulting volume at 200 %.
                "volume" | "pulseaudio" => cmd("wpctl set-volume -l 2.0 @DEFAULT_SINK@ 5%+"),
                "backlight" => Some(Action::BrightnessStep(1)),
                _ => None,
            },
        ),
        scroll_down: action_or(
            &wc,
            "scroll-down",
            match name {
                "volume" | "pulseaudio" => cmd("wpctl set-volume @DEFAULT_SINK@ 5%-"),
                "backlight" => Some(Action::BrightnessStep(-1)),
                _ => None,
            },
        ),
        tooltip: None,
    }
}

/// Expand `{name}` and `{name:0.1f}` placeholders in a format string.
pub fn render_template(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let key = &after[..end];
        let (name, spec) = match key.split_once(':') {
            Some((n, s)) => (n, Some(s)),
            None => (key, None),
        };
        if let Some((_, value)) = vars.iter().find(|(k, _)| *k == name) {
            match spec {
                Some(spec) if spec.ends_with('f') => {
                    let precision = spec
                        .trim_end_matches('f')
                        .split('.')
                        .nth(1)
                        .and_then(|p| p.parse::<usize>().ok())
                        .unwrap_or(0);
                    match value.parse::<f64>() {
                        Ok(num) => out.push_str(&format!("{num:.precision$}")),
                        Err(_) => out.push_str(value),
                    }
                }
                _ => out.push_str(value),
            }
        } else {
            out.push('{');
            out.push_str(key);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn pick_icon(icons: &[String], value: usize) -> String {
    if icons.is_empty() {
        return String::new();
    }
    let idx = (value * icons.len() / 100).min(icons.len() - 1);
    icons.get(idx).cloned().unwrap_or_default()
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn format_minutes(minutes: u32) -> String {
    if minutes >= 60 {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

fn widget_content(ctx: &Ctx, name: &str) -> Option<WidgetContent> {
    let mut content = widget_content_inner(ctx, name)?;
    content.actions.tooltip = widget_tooltip(ctx, name);
    Some(content)
}

/// Hover tooltip text for a widget (empty widgets return None).
fn widget_tooltip(ctx: &Ctx, name: &str) -> Option<String> {
    let w = ctx.widgets;
    let text = match name {
        "cpu" => format!("CPU: {}%", w.sys.cpu_usage),
        "memory" => {
            let used = w.sys.mem_used as f64 / 1_073_741_824.0;
            let total = w.sys.mem_total as f64 / 1_073_741_824.0;
            let pct = if total > 0.0 {
                used / total * 100.0
            } else {
                0.0
            };
            format!("RAM: {used:.1} GB / {total:.1} GB ({pct:.0}%)")
        }
        "temperature" => format!("Temperatura: {} °C", w.sys.temp_c?),
        "backlight" => format!("Brillo: {}%", w.sys.backlight_percent?),
        "volume" | "pulseaudio" => {
            let v = w.audio.sink_volume;
            if w.audio.sink_muted {
                format!("Volumen: silenciado ({v}%)")
            } else if v >= VOLUME_MAX {
                format!("Volumen: {v}% (máximo)")
            } else {
                format!("Volumen: {v}%")
            }
        }
        "microphone" | "pulseaudio#microphone" => {
            if w.audio.source_muted {
                "Micrófono: silenciado".to_string()
            } else {
                "Micrófono: activo".to_string()
            }
        }
        "battery" => {
            let bat = &w.sys.battery;
            if !bat.present {
                return None;
            }
            let state = match bat.status {
                BatteryStatus::Charging => "cargando".to_string(),
                BatteryStatus::Full => "completa".to_string(),
                BatteryStatus::NotCharging => "enchufada, sin cargar".to_string(),
                BatteryStatus::Discharging => match bat.minutes_left {
                    Some(min) => format!("{} restantes", format_minutes(min)),
                    None => "descargando".to_string(),
                },
                BatteryStatus::Unknown => String::new(),
            };
            if state.is_empty() {
                format!("Batería: {}%", bat.capacity)
            } else {
                format!("Batería: {}% · {state}", bat.capacity)
            }
        }
        "network" => match w.network.kind {
            NetworkKind::Wifi => match w.network.name.as_deref().filter(|s| !s.is_empty()) {
                Some(essid) => format!("Wi-Fi: {essid}"),
                None => "Wi-Fi conectado".to_string(),
            },
            NetworkKind::Ethernet => match w.network.name.as_deref().filter(|s| !s.is_empty()) {
                Some(dev) => format!("Red: {dev}"),
                None => "Red cableada".to_string(),
            },
            NetworkKind::Disconnected => "Sin conexión".to_string(),
        },
        "bluetooth" => {
            let bt = &w.bluetooth;
            if !bt.powered {
                "Bluetooth: apagado".to_string()
            } else if bt.connected.is_empty() {
                "Bluetooth: encendido".to_string()
            } else {
                format!("Bluetooth: {}", bt.connected.join(", "))
            }
        }
        "clock" => format!(
            "{} · clic para abrir el calendario",
            Local::now().format("%d/%m/%Y %H:%M")
        ),
        "reading" => match w.reading {
            crate::state::ReadingMode::Off => "Modo lectura: apagado".to_string(),
            crate::state::ReadingMode::Warm => "Modo lectura: luz cálida".to_string(),
            crate::state::ReadingMode::Mono => "Modo lectura: blanco y negro".to_string(),
        },
        "mpris" => {
            let m = &w.mpris;
            if !m.active || m.status == PlaybackStatus::Stopped {
                return None;
            }
            if m.artist.is_empty() {
                m.title.clone()
            } else {
                format!("{} — {}", m.title, m.artist)
            }
        }
        "media-prev" => "Anterior".to_string(),
        "media-play" | "media-pause" => {
            if w.mpris.active && w.mpris.status == PlaybackStatus::Playing {
                "Pausar".to_string()
            } else {
                "Reproducir".to_string()
            }
        }
        "media-next" => "Siguiente".to_string(),
        "launcher" => "Lanzador de aplicaciones".to_string(),
        "power" => "Menú de energía".to_string(),
        _ => return None,
    };
    Some(text)
}

fn widget_content_inner(ctx: &Ctx, name: &str) -> Option<WidgetContent> {
    let w = ctx.widgets;
    let pal = &ctx.cfg.palette;
    let fg = pal.fg;
    let muted = pal.muted;
    let urgent = pal.urgent;
    let accent = pal.accent;
    let actions = widget_actions(ctx, name);
    let wc = ctx.cfg.widget(name);

    match name {
        "cpu" => {
            let usage = w.sys.cpu_usage;
            let hot = usage >= 90;
            let segments = gauge_segments(&wc, 6);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: usage as f32 / 100.0,
                segments,
                filled: if hot { urgent } else { accent },
            });
            content_with_gauge(
                ctx,
                &wc.s_or("format", CPU_FMT),
                &[("usage", usage.to_string())],
                gauge,
                if hot { urgent } else { fg },
                actions,
            )
        }
        "memory" => {
            let used_gb = w.sys.mem_used as f64 / 1_073_741_824.0;
            let total_gb = w.sys.mem_total as f64 / 1_073_741_824.0;
            let fraction = if total_gb > 0.0 {
                used_gb / total_gb
            } else {
                0.0
            };
            let pct = fraction * 100.0;
            let hot = pct >= 90.0;
            let segments = gauge_segments(&wc, 6);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: fraction as f32,
                segments,
                filled: if hot { urgent } else { accent },
            });
            content_with_gauge(
                ctx,
                &wc.s_or("format", MEM_FMT),
                &[
                    ("used", used_gb.to_string()),
                    ("total", total_gb.to_string()),
                    ("percentage", format!("{pct:.0}")),
                ],
                gauge,
                if hot { urgent } else { fg },
                actions,
            )
        }
        "temperature" => {
            let temp = w.sys.temp_c?;
            let critical = wc.i_or("critical-threshold", 80) as i32;
            let hot = temp >= critical;
            let segments = gauge_segments(&wc, 6);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: (temp as f32 / 100.0).clamp(0.0, 1.0),
                segments,
                filled: if hot { urgent } else { accent },
            });
            let tpl = if hot {
                wc.s_or("format-critical", TEMP_CRIT_FMT)
            } else {
                wc.s_or("format", TEMP_FMT)
            };
            content_with_gauge(
                ctx,
                &tpl,
                &[("temperatureC", temp.to_string())],
                gauge,
                if hot { urgent } else { fg },
                actions,
            )
        }
        "bluetooth" => {
            let bt = &w.bluetooth;
            if !bt.powered {
                let tpl = wc.s_or("format-disabled", "");
                if tpl.is_empty() {
                    return None;
                }
                return one(render_template(&tpl, &[]), muted, actions);
            }
            if let Some(device) = bt.connected.first() {
                let tpl = wc.s_or("format-connected", BT_CONNECTED_FMT);
                let text = render_template(
                    &tpl,
                    &[
                        ("device_alias", device.clone()),
                        ("num_connections", bt.connected.len().to_string()),
                    ],
                );
                one(text, fg, actions)
            } else {
                one(wc.s_or("format", BT_FMT), fg, actions)
            }
        }
        "network" => {
            let net = &w.network;
            match net.kind {
                NetworkKind::Wifi => {
                    let essid = net.name.clone().unwrap_or_default();
                    let text = render_template(
                        &wc.s_or("format-wifi", NET_WIFI),
                        &[("essid", essid.clone()), ("name", essid)],
                    );
                    one(text, fg, actions)
                }
                NetworkKind::Ethernet => {
                    let name = net.name.clone().unwrap_or_default();
                    let text =
                        render_template(&wc.s_or("format-ethernet", NET_ETH), &[("name", name)]);
                    one(text, fg, actions)
                }
                NetworkKind::Disconnected => {
                    let text =
                        render_template(&wc.s_or("format-disconnected", NET_DISCONNECTED), &[]);
                    one(text, muted, actions)
                }
            }
        }
        "volume" | "pulseaudio" => {
            let audio = &w.audio;
            let segments = gauge_segments(&wc, 0);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: if audio.sink_muted {
                    0.0
                } else {
                    audio.sink_volume as f32 / 100.0
                },
                segments,
                filled: accent,
            });
            if audio.sink_muted {
                return content_with_gauge(
                    ctx,
                    &wc.s_or("format-muted", VOL_MUTED),
                    &[],
                    gauge,
                    muted,
                    actions,
                );
            }
            let icons = wc.list_or("format-icons", VOL_ICONS);
            let icon = pick_icon(&icons, audio.sink_volume as usize);
            content_with_gauge(
                ctx,
                &wc.s_or("format", VOL_FMT),
                &[("icon", icon), ("volume", audio.sink_volume.to_string())],
                gauge,
                fg,
                actions,
            )
        }
        "microphone" | "pulseaudio#microphone" => {
            let muted_icon = wc.s_or("format-source-muted", MIC_MUTED);
            let on_icon = wc.s_or("format-source", MIC_ON);
            let source_icon = if w.audio.source_muted {
                muted_icon
            } else {
                on_icon
            };
            let text = render_template(
                &wc.s_or("format", MIC_FMT),
                &[("format_source", source_icon)],
            );
            one(
                text,
                if w.audio.source_muted { urgent } else { fg },
                actions,
            )
        }
        "battery" => {
            let bat = &w.sys.battery;
            if !bat.present {
                return None;
            }
            let icons = wc.list_or("format-icons", BAT_ICONS);
            let icon = pick_icon(&icons, bat.capacity as usize);
            let time = bat.minutes_left.map(format_minutes).unwrap_or_default();
            let (tpl, color) = match bat.status {
                BatteryStatus::Full => (wc.s_or("format-full", BAT_FULL), fg),
                BatteryStatus::Charging => (wc.s_or("format-charging", BAT_CHARGING), fg),
                BatteryStatus::NotCharging => (wc.s_or("format-plugged", BAT_PLUGGED), fg),
                BatteryStatus::Discharging | BatteryStatus::Unknown => {
                    let critical = wc.i_or("critical", 10);
                    let color = if (bat.capacity as i64) <= critical {
                        urgent
                    } else {
                        fg
                    };
                    (wc.s_or("format", BAT_FMT), color)
                }
            };
            let segments = gauge_segments(&wc, 0);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: bat.capacity as f32 / 100.0,
                segments,
                filled: match bat.status {
                    BatteryStatus::Charging => pal.ok,
                    _ if color == urgent => urgent,
                    _ => accent,
                },
            });
            content_with_gauge(
                ctx,
                &tpl,
                &[
                    ("icon", icon),
                    ("capacity", bat.capacity.to_string()),
                    ("timeTo", time.clone()),
                    ("time", time),
                ],
                gauge,
                color,
                actions,
            )
        }
        "backlight" => {
            let pct = w.sys.backlight_percent?;
            let icons = wc.list_or("format-icons", BL_ICONS);
            let icon = pick_icon(&icons, pct as usize);
            let segments = gauge_segments(&wc, 0);
            let gauge = (segments > 0).then(|| GaugeValue {
                fraction: pct as f32 / 100.0,
                segments,
                filled: accent,
            });
            content_with_gauge(
                ctx,
                &wc.s_or("format", "{icon}"),
                &[("icon", icon), ("percent", pct.to_string())],
                gauge,
                fg,
                actions,
            )
        }
        "clock" => one(ctx.clock.to_string(), fg, actions),
        "mpris" => {
            let m = &w.mpris;
            if !m.active || m.status == PlaybackStatus::Stopped {
                return None;
            }
            let paused = m.status == PlaybackStatus::Paused;
            let player_key = m.player.to_lowercase();
            let icon = if paused {
                wc.map("status-icons")
                    .and_then(|map| map.get("paused"))
                    .cloned()
                    .unwrap_or_else(|| MPRIS_PAUSED_ICON.to_string())
            } else {
                wc.map("player-icons")
                    .and_then(|map| map.get(&player_key).or_else(|| map.get("default")))
                    .cloned()
                    .unwrap_or_else(|| MPRIS_PLAYER_ICON.to_string())
            };
            let max_len = wc.i_or("max-length", 18).max(0) as usize;
            let title = if max_len > 0 {
                truncate_chars(&m.title, max_len)
            } else {
                m.title.clone()
            };
            let tpl = if paused {
                wc.s_or("format-paused", MPRIS_PAUSED_FMT)
            } else {
                wc.s_or("format", MPRIS_FMT)
            };
            let rendered = render_template(
                &tpl,
                &[
                    ("player_icon", icon.clone()),
                    ("status_icon", icon.clone()),
                    ("title", title),
                    ("artist", m.artist.clone()),
                ],
            );
            let mut runs = Vec::new();
            if !icon.is_empty() && rendered.starts_with(&icon) {
                runs.push(Run::text(
                    icon.clone(),
                    if paused { muted } else { accent },
                    Weight::NORMAL,
                ));
                let rest = &rendered[icon.len()..];
                if !rest.is_empty() {
                    runs.push(Run::text(rest.to_string(), fg, Weight::NORMAL));
                }
            } else {
                runs.push(Run::text(rendered, fg, Weight::NORMAL));
            }
            if runs.is_empty() {
                return None;
            }
            Some(WidgetContent { runs, actions })
        }
        "media-prev" => one(wc.s_or("format", PREV_FMT), fg, actions),
        "media-next" => one(wc.s_or("format", NEXT_FMT), fg, actions),
        "media-play" | "media-pause" => {
            let playing = w.mpris.active && w.mpris.status == PlaybackStatus::Playing;
            let text = if playing {
                wc.s_or("format-playing", PAUSE_ICON)
            } else {
                wc.s_or("format-paused", PLAY_ICON)
            };
            one(text, fg, actions)
        }
        "launcher" => one(wc.s_or("format", LAUNCHER_FMT), fg, actions),
        "reading" => {
            // Normal: bright white · warm: accent · black & white: gray.
            let color = match w.reading {
                crate::state::ReadingMode::Off => fg,
                crate::state::ReadingMode::Warm => accent,
                crate::state::ReadingMode::Mono => muted,
            };
            one(wc.s_or("format", READING_FMT), color, actions)
        }
        "power" => one(wc.s_or("format", POWER_FMT), fg, actions),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Workspaces
// ---------------------------------------------------------------------------

struct WsItem {
    label: String,
    id: u64,
    text_w: f32,
    focused: bool,
    urgent: bool,
}

impl WsItem {
    fn pill_w(&self) -> f32 {
        self.text_w + 2.0 * WS_PAD
    }
}

fn measure_workspaces(renderer: &mut Renderer, ctx: &Ctx) -> Vec<WsItem> {
    ctx.workspaces
        .iter()
        .map(|ws| {
            let label = niri::workspace_label(ws);
            let weight = if ws.is_focused {
                Weight::BOLD
            } else {
                Weight::NORMAL
            };
            let text_w = renderer.measure_text(&label, ctx.cfg.bar.font_size, weight);
            WsItem {
                label,
                id: ws.id,
                text_w,
                focused: ws.is_focused,
                urgent: ws.is_urgent,
            }
        })
        .collect()
}

fn ws_total(items: &[WsItem]) -> f32 {
    let mut total = 0.0;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            total += WS_GAP;
        }
        total += item.pill_w();
    }
    total
}

fn draw_workspaces(
    renderer: &mut Renderer,
    ctx: &Ctx,
    items: &[WsItem],
    start_x: f32,
    height: f32,
    hits: &mut Vec<Hit>,
) {
    let pal = &ctx.cfg.palette;
    let font_size = ctx.cfg.bar.font_size;
    let line_h = renderer.line_height(font_size);
    let pill_h = (height - 8.0).min(line_h + 10.0);
    let pill_y = (height - pill_h) / 2.0;

    let mut x = start_x;
    for item in items {
        let w = item.pill_w();
        let (text_color, weight) = if item.focused {
            renderer.fill_round_rect(x, pill_y, w, pill_h, pill_h / 2.0, pal.accent);
            (pal.bg, Weight::BOLD)
        } else if item.urgent {
            (pal.urgent, Weight::NORMAL)
        } else {
            (pal.fg, Weight::NORMAL)
        };
        renderer.draw_rich(
            x + WS_PAD,
            height / 2.0,
            &item.label,
            font_size,
            font_size,
            weight,
            text_color,
        );
        hits.push(Hit {
            x: (x - WS_GAP / 2.0).max(0.0),
            y: 0.0,
            w: w + WS_GAP,
            h: height,
            actions: HitActions {
                click: Some(Action::FocusWorkspace(item.id)),
                tooltip: Some(format!("Escritorio {}", item.label)),
                ..Default::default()
            },
        });
        x += w + WS_GAP;
    }
}

// ---------------------------------------------------------------------------
// Tray
// ---------------------------------------------------------------------------

fn tray_metrics(cfg: &Config) -> (f32, f32) {
    let wc = cfg.widget("tray");
    let size = wc.i_or("icon-size", 16).clamp(8, 64) as f32;
    let spacing = wc.i_or("spacing", 6).max(0) as f32;
    (size, spacing)
}

fn tray_width(ctx: &Ctx) -> f32 {
    let n = ctx.widgets.tray.len();
    if n == 0 {
        return 0.0;
    }
    let (size, spacing) = tray_metrics(ctx.cfg);
    n as f32 * size + (n - 1) as f32 * spacing
}

fn draw_tray(renderer: &mut Renderer, ctx: &Ctx, start_x: f32, height: f32, hits: &mut Vec<Hit>) {
    let (size, spacing) = tray_metrics(ctx.cfg);
    let y = ((height - size) / 2.0).round();
    let mut x = start_x;
    for item in &ctx.widgets.tray {
        if let Some(icon) = &item.icon {
            renderer.draw_pixmap(icon, x.round() as i32, y as i32);
        } else {
            // Placeholder when no icon could be loaded.
            renderer.fill_round_rect(
                x + size * 0.2,
                y + size * 0.2,
                size * 0.6,
                size * 0.6,
                3.0,
                ctx.cfg.palette.muted,
            );
        }
        // Items with a DBusMenu open it on click (like waybar); the rest use
        // the SNI Activate / ContextMenu methods.
        let (click, right_click) = match &item.menu {
            Some(menu_path) => {
                let open = Action::TrayMenu {
                    service: item.service.clone(),
                    path: menu_path.clone(),
                    anchor_x: x + size / 2.0,
                };
                (Some(open.clone()), Some(open))
            }
            None => (
                Some(Action::TrayCall {
                    service: item.service.clone(),
                    path: item.path.clone(),
                    method: TrayMethod::Activate,
                }),
                Some(Action::TrayCall {
                    service: item.service.clone(),
                    path: item.path.clone(),
                    method: TrayMethod::ContextMenu,
                }),
            ),
        };
        let tooltip = if item.title.trim().is_empty() {
            "Bandeja del sistema".to_string()
        } else {
            item.title.clone()
        };
        hits.push(Hit {
            x,
            y: 0.0,
            w: size,
            h: height,
            actions: HitActions {
                click,
                right_click,
                tooltip: Some(tooltip),
                ..Default::default()
            },
        });
        x += size + spacing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AudioState, MprisState, SysState};
    use niri_ipc::Workspace;

    fn ws(id: u64, idx: u8, focused: bool) -> Workspace {
        Workspace {
            id,
            idx,
            name: None,
            output: Some("eDP-1".to_string()),
            is_urgent: false,
            is_active: focused,
            is_focused: focused,
            active_window_id: None,
        }
    }

    #[test]
    fn template_handles_plain_and_precision_placeholders() {
        let vars = [
            ("used", "4.96".to_string()),
            ("capacity", "87".to_string()),
            ("name", "abc".to_string()),
        ];
        assert_eq!(render_template("{capacity}%", &vars), "87%");
        assert_eq!(
            render_template("{used:0.1f}G / {used}G", &vars),
            "5.0G / 4.96G"
        );
        assert_eq!(render_template("x {unknown} y", &vars), "x {unknown} y");
        assert_eq!(render_template("no placeholders", &vars), "no placeholders");
        assert_eq!(render_template("{name:0.1f}", &vars), "abc");
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("hello world", 6), "hello…");
        assert_eq!(truncate_chars("ñandú gigante", 5).chars().count(), 5);
        assert_eq!(truncate_chars("hello", 0), "");
    }

    #[test]
    fn picks_icons_by_percentage() {
        let icons: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pick_icon(&icons, 0), "a");
        assert_eq!(pick_icon(&icons, 50), "c");
        assert_eq!(pick_icon(&icons, 100), "d");
        assert_eq!(pick_icon(&[], 50), "");
    }

    fn widgets_with_everything() -> Widgets {
        let mut w = Widgets::default();
        w.sys = SysState {
            cpu_usage: 14,
            mem_used: 5 * 1024 * 1024 * 1024,
            mem_total: 16 * 1024 * 1024 * 1024,
            temp_c: Some(47),
            backlight_percent: Some(30),
            battery: crate::state::BatteryState {
                present: true,
                capacity: 80,
                status: BatteryStatus::Discharging,
                minutes_left: Some(125),
            },
        };
        w.audio = AudioState {
            sink_volume: 60,
            sink_muted: false,
            source_muted: false,
        };
        w.network = crate::state::NetworkState {
            kind: NetworkKind::Wifi,
            name: Some("INFINITUM62AF".to_string()),
        };
        w.bluetooth = crate::state::BluetoothState {
            powered: true,
            connected: vec!["K68 BT5.0".to_string()],
        };
        w.mpris = MprisState {
            active: true,
            status: PlaybackStatus::Playing,
            title: "Una canción muy larga que se trunca".to_string(),
            artist: "Artista".to_string(),
            player: "chromium".to_string(),
        };
        w
    }

    #[test]
    fn layout_produces_hits_for_every_workspace() {
        // Workspaces are optional: add the module explicitly for this test.
        let mut cfg = Config::default();
        cfg.bar.modules_left.insert(0, "workspaces".to_string());
        let mut renderer = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let widgets = widgets_with_everything();
        let wss = [ws(10, 1, true), ws(11, 2, false)];
        let refs: Vec<&Workspace> = wss.iter().collect();

        renderer.resize(1600, cfg.bar.height);
        let hits = draw_bar(
            &mut renderer,
            &cfg,
            &widgets,
            &refs,
            1600.0,
            cfg.bar.height as f32,
            "12:34",
        );

        let ws_ids: Vec<u64> = hits
            .iter()
            .filter_map(|h| match &h.actions.click {
                Some(Action::FocusWorkspace(id)) => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(ws_ids, vec![10, 11]);

        // First pill sits right after the left padding and is clickable.
        let first = hits
            .iter()
            .find(|h| matches!(h.actions.click, Some(Action::FocusWorkspace(10))))
            .unwrap();
        assert!(first.contains(cfg.bar.padding + 2.0, cfg.bar.height as f32 / 2.0));
        assert!(!first.contains(400.0, cfg.bar.height as f32 / 2.0));
        for hit in &hits {
            assert!(hit.x >= 0.0);
            assert!(hit.x + hit.w <= 1600.01, "hit out of bounds: {hit:?}");
            assert!(hit.y >= 0.0 && hit.y + hit.h <= cfg.bar.height as f32 + 0.01);
        }

        // Modules with default actions produced clickable regions.
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.click, Some(Action::ToggleBluetooth)))
        );
        assert!(
            hits.iter().any(
                |h| matches!(&h.actions.right_click, Some(Action::Run(c)) if c.contains("btop"))
            )
        );
        assert!(
            hits.iter()
                .any(|h| matches!(h.actions.scroll_up, Some(Action::Run(_))))
        );
        assert!(
            hits.iter().any(
                |h| matches!(&h.actions.click, Some(Action::Run(c)) if c.contains("play-pause"))
            )
        );
        assert!(
            hits.len() >= 10,
            "expected several interactive modules, got {}",
            hits.len()
        );
    }

    #[test]
    fn mpris_truncates_and_paused_has_no_click() {
        let cfg = Config::default();
        let mut widgets = widgets_with_everything();
        widgets.mpris.status = PlaybackStatus::Paused;
        let content = widget_content(
            &Ctx {
                cfg: &cfg,
                widgets: &widgets,
                workspaces: &[],
                clock: "12:34",
            },
            "mpris",
        )
        .unwrap();
        let text: String = content
            .runs
            .iter()
            .filter_map(|r| match r {
                Run::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(text.contains('…'));
        assert!(content.actions.is_empty());

        widgets.mpris.active = false;
        assert!(
            widget_content(
                &Ctx {
                    cfg: &cfg,
                    widgets: &widgets,
                    workspaces: &[],
                    clock: "12:34",
                },
                "mpris"
            )
            .is_none()
        );
    }

    #[test]
    fn gauge_is_rendered_with_label_and_value_runs() {
        let cfg = Config::default();
        let widgets = widgets_with_everything();
        let ctx = Ctx {
            cfg: &cfg,
            widgets: &widgets,
            workspaces: &[],
            clock: "12:34",
        };
        let content = widget_content(&ctx, "cpu").unwrap();
        assert!(
            matches!(&content.runs[0], Run::Text { text, color, .. } if text == "cpu" && *color == cfg.palette.muted)
        );
        assert!(matches!(&content.runs[1], Run::Space(_)));
        assert!(
            matches!(&content.runs[2], Run::Gauge { segments: 6, fraction, .. } if (*fraction - 0.14).abs() < 1e-6)
        );
        assert!(matches!(&content.runs[3], Run::Space(_)));
        assert!(
            matches!(&content.runs[4], Run::Text { text, color, .. } if text == "14%" && *color == cfg.palette.fg)
        );
        assert_eq!(gauge_width(6), 48.0);

        // Disabling the gauge via config falls back to plain text.
        let mut plain = cfg.clone();
        plain.widgets.insert(
            "cpu".to_string(),
            WidgetCfg {
                ints: [("gauge".to_string(), 0)].into_iter().collect(),
                ..Default::default()
            },
        );
        let ctx = Ctx {
            cfg: &plain,
            widgets: &widgets,
            workspaces: &[],
            clock: "12:34",
        };
        let content = widget_content(&ctx, "cpu").unwrap();
        assert!(matches!(&content.runs[0], Run::Text { text, .. } if text == "cpu 14%"));
    }

    #[test]
    fn bluetooth_disabled_widget_hidden() {
        let cfg = Config::default();
        let widgets = Widgets::default();
        let ctx = Ctx {
            cfg: &cfg,
            widgets: &widgets,
            workspaces: &[],
            clock: "12:34",
        };
        assert!(widget_content(&ctx, "bluetooth").is_none());
    }
    #[test]
    fn default_actions_refresh_metrics_and_cap_volume() {
        let cfg = Config::default();
        let widgets = Widgets::default();
        let ctx = Ctx {
            cfg: &cfg,
            widgets: &widgets,
            workspaces: &[],
            clock: "12:00",
        };
        for name in ["cpu", "memory", "temperature"] {
            let actions = widget_actions(&ctx, name);
            assert!(
                matches!(actions.click, Some(Action::RefreshSysMetrics)),
                "{name} click should refresh the metrics immediately"
            );
        }
        let volume = widget_actions(&ctx, "volume");
        match volume.scroll_up {
            Some(Action::Run(cmd)) => {
                assert!(cmd.contains("-l 2.0"), "missing 200% clamp: {cmd}");
                assert!(cmd.contains("@DEFAULT_SINK@"));
                assert!(cmd.contains("5%+"));
            }
            other => panic!("unexpected scroll-up action: {other:?}"),
        }
        match volume.scroll_down {
            Some(Action::Run(cmd)) => assert!(cmd.contains("5%-")),
            other => panic!("unexpected scroll-down action: {other:?}"),
        }
        let bl = widget_actions(&ctx, "backlight");
        assert!(matches!(bl.scroll_up, Some(Action::BrightnessStep(1))));
        assert!(matches!(bl.scroll_down, Some(Action::BrightnessStep(-1))));
        // A custom click in the config still overrides the default.
        let custom = Config::parse(r##"modules { cpu { click "echo custom" } }"##).unwrap();
        let cctx = Ctx {
            cfg: &custom,
            widgets: &widgets,
            workspaces: &[],
            clock: "12:00",
        };
        assert!(matches!(
            widget_actions(&cctx, "cpu").click,
            Some(Action::Run(ref c)) if c == "echo custom"
        ));
    }

    #[test]
    fn tooltips_report_widget_values() {
        let cfg = Config::default();
        let mut w = Widgets::default();
        w.sys.cpu_usage = 42;
        w.sys.mem_total = 8 * 1_073_741_824;
        w.sys.mem_used = 2 * 1_073_741_824;
        w.sys.temp_c = Some(37);
        w.sys.backlight_percent = Some(73);
        w.audio.sink_volume = 130;
        w.sys.battery.present = true;
        w.sys.battery.capacity = 87;
        w.sys.battery.status = BatteryStatus::Charging;
        w.network.kind = NetworkKind::Wifi;
        w.network.name = Some("Casa".into());
        w.bluetooth.powered = true;
        w.bluetooth.connected = vec!["Mouse".into()];
        w.reading = crate::state::ReadingMode::Warm;
        {
            let ctx = Ctx {
                cfg: &cfg,
                widgets: &w,
                workspaces: &[],
                clock: "12:00",
            };
            assert_eq!(widget_tooltip(&ctx, "cpu").as_deref(), Some("CPU: 42%"));
            assert_eq!(
                widget_tooltip(&ctx, "memory").as_deref(),
                Some("RAM: 2.0 GB / 8.0 GB (25%)")
            );
            assert_eq!(
                widget_tooltip(&ctx, "temperature").as_deref(),
                Some("Temperatura: 37 °C")
            );
            assert_eq!(
                widget_tooltip(&ctx, "backlight").as_deref(),
                Some("Brillo: 73%")
            );
            assert_eq!(
                widget_tooltip(&ctx, "volume").as_deref(),
                Some("Volumen: 130%")
            );
            assert_eq!(
                widget_tooltip(&ctx, "battery").as_deref(),
                Some("Batería: 87% · cargando")
            );
            assert_eq!(
                widget_tooltip(&ctx, "network").as_deref(),
                Some("Wi-Fi: Casa")
            );
            assert_eq!(
                widget_tooltip(&ctx, "bluetooth").as_deref(),
                Some("Bluetooth: Mouse")
            );
            assert_eq!(
                widget_tooltip(&ctx, "reading").as_deref(),
                Some("Modo lectura: luz cálida")
            );
            assert!(
                widget_tooltip(&ctx, "clock")
                    .unwrap()
                    .contains("clic para abrir el calendario")
            );
        }

        // Volume cap and muted states.
        w.audio.sink_volume = 200;
        {
            let ctx = Ctx {
                cfg: &cfg,
                widgets: &w,
                workspaces: &[],
                clock: "12:00",
            };
            assert_eq!(
                widget_tooltip(&ctx, "volume").as_deref(),
                Some("Volumen: 200% (máximo)")
            );
        }
        w.audio.sink_muted = true;
        {
            let ctx = Ctx {
                cfg: &cfg,
                widgets: &w,
                workspaces: &[],
                clock: "12:00",
            };
            assert_eq!(
                widget_tooltip(&ctx, "volume").as_deref(),
                Some("Volumen: silenciado (200%)")
            );
        }

        // The click refresh is one-shot: no persistent suffix in tooltips.
        let ctx = Ctx {
            cfg: &cfg,
            widgets: &w,
            workspaces: &[],
            clock: "12:00",
        };
        assert_eq!(widget_tooltip(&ctx, "cpu").as_deref(), Some("CPU: 42%"));
        assert_eq!(
            widget_tooltip(&ctx, "temperature").as_deref(),
            Some("Temperatura: 37 °C")
        );
        assert_eq!(
            widget_tooltip(&ctx, "backlight").as_deref(),
            Some("Brillo: 73%")
        );
    }

    #[test]
    fn brightness_widget_carries_tooltip_hit() {
        let cfg = Config::default();
        let mut w = Widgets::default();
        w.sys.backlight_percent = Some(64);
        let mut r = crate::render::Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let hits = draw_bar(&mut r, &cfg, &w, &[], 1200.0, 30.0, "12:00");
        let hit = hits
            .iter()
            .find(|h| {
                h.actions
                    .tooltip
                    .as_deref()
                    .is_some_and(|t| t == "Brillo: 64%")
            })
            .expect("brightness tooltip hit");
        assert!(hit.w > 0.0);
    }
}
