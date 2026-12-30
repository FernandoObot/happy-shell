use cosmic_text::Weight;
use niri_ipc::Workspace;

use crate::config::{Config, Rgba, WidgetCfg};
use crate::niri;
use crate::render::Renderer;
use crate::state::{BatteryStatus, NetworkKind, PlaybackStatus, Widgets};

const WS_PAD: f32 = 7.0;
const WS_GAP: f32 = 3.0;

// Default formats/icons, kept compatible with the original waybar setup.
const CPU_FMT: &str = " {usage}%";
const MEM_FMT: &str = " {used:0.1f}G";
const TEMP_FMT: &str = " {temperatureC}°C";
const TEMP_CRIT_FMT: &str = " {temperatureC}°C";
const BT_FMT: &str = "󰂯";
const BT_CONNECTED_FMT: &str = "󰂱";
const NET_WIFI: &str = "󰤥";
const NET_ETH: &str = "󰈀 wired";
const NET_DISCONNECTED: &str = "󰤮";
const VOL_FMT: &str = "{icon} {volume}%";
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

/// Something the bar can do on click or scroll.
#[derive(Debug, Clone)]
pub enum Action {
    FocusWorkspace(u64),
    /// Run a shell command detached (`sh -c`).
    Run(String),
    ToggleBluetooth,
    TrayCall {
        service: String,
        path: String,
        method: TrayMethod,
    },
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

struct Run {
    text: String,
    color: Rgba,
    weight: Weight,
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

    // Bar background (rounded; corners stay transparent).
    renderer.fill_round_rect(0.0, 0.0, width, height, bar.radius, cfg.palette.bg);

    let pad = bar.padding;
    let mut x = pad;
    draw_section(renderer, &ctx, &left, &mut x, height, &mut hits);

    let center_w = section_width(&center, bar.gap);
    let mut x = ((width - center_w) / 2.0).max(pad);
    draw_section(renderer, &ctx, &center, &mut x, height, &mut hits);

    let right_w = section_width(&right, bar.gap);
    let mut x = (width - pad - right_w).max(pad);
    draw_section(renderer, &ctx, &right, &mut x, height, &mut hits);

    hits
}

/// A module laid out (and text-shaped) for the current frame.
enum BuiltModule {
    Workspaces(Vec<WsItem>, f32),
    Tray(f32),
    Content(WidgetContent, f32),
}

impl BuiltModule {
    fn width(&self) -> f32 {
        match self {
            BuiltModule::Workspaces(_, w) | BuiltModule::Tray(w) | BuiltModule::Content(_, w) => *w,
        }
    }
}

fn build_section(renderer: &mut Renderer, ctx: &Ctx, names: &[String]) -> Vec<BuiltModule> {
    names
        .iter()
        .filter_map(|name| build_module(renderer, ctx, name))
        .collect()
}

fn build_module(renderer: &mut Renderer, ctx: &Ctx, name: &str) -> Option<BuiltModule> {
    match name {
        "workspaces" => {
            let items = measure_workspaces(renderer, ctx);
            let width = ws_total(&items);
            (width > 0.0).then_some(BuiltModule::Workspaces(items, width))
        }
        "tray" => {
            let width = tray_width(ctx);
            (width > 0.0).then_some(BuiltModule::Tray(width))
        }
        _ => {
            let content = widget_content(ctx, name)?;
            let width = content_width(renderer, ctx, &content);
            (width > 0.0).then_some(BuiltModule::Content(content, width))
        }
    }
}

fn section_width(modules: &[BuiltModule], gap: f32) -> f32 {
    if modules.is_empty() {
        return 0.0;
    }
    modules.iter().map(BuiltModule::width).sum::<f32>() + gap * (modules.len() - 1) as f32
}

fn content_width(renderer: &mut Renderer, ctx: &Ctx, content: &WidgetContent) -> f32 {
    let font_size = ctx.cfg.bar.font_size;
    content
        .runs
        .iter()
        .map(|run| renderer.measure_text(&run.text, font_size, run.weight))
        .sum()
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
            *x += ctx.cfg.bar.gap;
        }
        match module {
            BuiltModule::Workspaces(items, w) => {
                draw_workspaces(renderer, ctx, items, *x, height, hits);
                *x += *w;
            }
            BuiltModule::Tray(w) => {
                draw_tray(renderer, ctx, *x, height, hits);
                *x += *w;
            }
            BuiltModule::Content(content, w) => {
                draw_content(renderer, ctx, content, *x, height, hits);
                *x += *w;
            }
        }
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
    let ty = (height - renderer.line_height(font_size)) / 2.0;
    let mut cx = x;
    for run in &content.runs {
        cx += renderer.draw_text(cx, ty, &run.text, font_size, run.weight, run.color);
    }
    let w = cx - x;
    if w > 0.0 && !content.actions.is_empty() {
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
        runs: vec![Run {
            text,
            color,
            weight: Weight::NORMAL,
        }],
        actions,
    })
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
                "volume" | "pulseaudio" => cmd("wpctl set-mute @DEFAULT_SINK@ toggle"),
                "microphone" | "pulseaudio#microphone" => {
                    cmd("wpctl set-mute @DEFAULT_SOURCE@ toggle")
                }
                "network" => cmd("nm-connection-editor"),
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
                "volume" | "pulseaudio" => cmd("pavucontrol"),
                _ => None,
            },
        ),
        scroll_up: action_or(
            &wc,
            "scroll-up",
            match name {
                "volume" | "pulseaudio" => cmd("wpctl set-volume @DEFAULT_SINK@ 5%+"),
                _ => None,
            },
        ),
        scroll_down: action_or(
            &wc,
            "scroll-down",
            match name {
                "volume" | "pulseaudio" => cmd("wpctl set-volume @DEFAULT_SINK@ 5%-"),
                _ => None,
            },
        ),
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

fn truncate_chars(s: &str, max: usize) -> String {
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
            let text = render_template(
                &wc.s_or("format", CPU_FMT),
                &[("usage", w.sys.cpu_usage.to_string())],
            );
            one(text, fg, actions)
        }
        "memory" => {
            let used_gb = w.sys.mem_used as f64 / 1_073_741_824.0;
            let total_gb = w.sys.mem_total as f64 / 1_073_741_824.0;
            let pct = if total_gb > 0.0 {
                used_gb / total_gb * 100.0
            } else {
                0.0
            };
            let text = render_template(
                &wc.s_or("format", MEM_FMT),
                &[
                    ("used", used_gb.to_string()),
                    ("total", total_gb.to_string()),
                    ("percentage", format!("{pct:.0}")),
                ],
            );
            one(text, fg, actions)
        }
        "temperature" => {
            let temp = w.sys.temp_c?;
            let critical = wc.i_or("critical-threshold", 80) as i32;
            let (tpl, color) = if temp >= critical {
                (wc.s_or("format-critical", TEMP_CRIT_FMT), urgent)
            } else {
                (wc.s_or("format", TEMP_FMT), fg)
            };
            let text = render_template(&tpl, &[("temperatureC", temp.to_string())]);
            one(text, color, actions)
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
            if audio.sink_muted {
                return one(wc.s_or("format-muted", VOL_MUTED), muted, actions);
            }
            let icons = wc.list_or("format-icons", VOL_ICONS);
            let icon = pick_icon(&icons, audio.sink_volume as usize);
            let text = render_template(
                &wc.s_or("format", VOL_FMT),
                &[("icon", icon), ("volume", audio.sink_volume.to_string())],
            );
            one(text, fg, actions)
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
                    let critical = wc.i_or("critical", 20);
                    let color = if (bat.capacity as i64) <= critical {
                        urgent
                    } else {
                        fg
                    };
                    (wc.s_or("format", BAT_FMT), color)
                }
            };
            let text = render_template(
                &tpl,
                &[
                    ("icon", icon),
                    ("capacity", bat.capacity.to_string()),
                    ("timeTo", time.clone()),
                    ("time", time),
                ],
            );
            one(text, color, actions)
        }
        "backlight" => {
            let pct = w.sys.backlight_percent?;
            let icons = wc.list_or("format-icons", BL_ICONS);
            let icon = pick_icon(&icons, pct as usize);
            let text = render_template(
                &wc.s_or("format", "{icon}"),
                &[("icon", icon), ("percent", pct.to_string())],
            );
            one(text, fg, actions)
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
                runs.push(Run {
                    text: icon.clone(),
                    color: if paused { muted } else { accent },
                    weight: Weight::NORMAL,
                });
                let rest = &rendered[icon.len()..];
                if !rest.is_empty() {
                    runs.push(Run {
                        text: rest.to_string(),
                        color: fg,
                        weight: Weight::NORMAL,
                    });
                }
            } else {
                runs.push(Run {
                    text: rendered,
                    color: fg,
                    weight: Weight::NORMAL,
                });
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
    let ty = (height - line_h) / 2.0;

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
        renderer.draw_text(x + WS_PAD, ty, &item.label, font_size, weight, text_color);
        hits.push(Hit {
            x: (x - WS_GAP / 2.0).max(0.0),
            y: 0.0,
            w: w + WS_GAP,
            h: height,
            actions: HitActions {
                click: Some(Action::FocusWorkspace(item.id)),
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
        hits.push(Hit {
            x,
            y: 0.0,
            w: size,
            h: height,
            actions: HitActions {
                click: Some(Action::TrayCall {
                    service: item.service.clone(),
                    path: item.path.clone(),
                    method: TrayMethod::Activate,
                }),
                right_click: Some(Action::TrayCall {
                    service: item.service.clone(),
                    path: item.path.clone(),
                    method: TrayMethod::ContextMenu,
                }),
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
        let cfg = Config::default();
        let mut renderer = Renderer::new(&cfg.bar.font);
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
        let text: String = content.runs.iter().map(|r| r.text.as_str()).collect();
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
    fn bluetooth_disabled_hides_widget() {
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
}
