use cosmic_text::Weight;
use niri_ipc::Workspace;

use crate::config::Config;
use crate::niri;
use crate::render::Renderer;

const WS_PAD: f32 = 7.0;
const WS_GAP: f32 = 3.0;

#[derive(Debug, Clone)]
pub enum HitAction {
    FocusWorkspace(u64),
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: HitAction,
}

impl Hit {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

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

/// Render the full bar into the renderer and return clickable regions.
/// `clock` is the pre-formatted clock text.
pub fn draw_bar(
    renderer: &mut Renderer,
    cfg: &Config,
    workspaces: &[&Workspace],
    width: f32,
    height: f32,
    clock: &str,
) -> Vec<Hit> {
    let bar = &cfg.bar;
    let pal = &cfg.palette;
    let mut hits = Vec::new();

    // Bar background (rounded; corners stay transparent).
    renderer.fill_round_rect(0.0, 0.0, width, height, bar.radius, pal.bg);

    let pad = bar.padding;

    // Left: flow from left padding.
    let mut x = pad;
    draw_section(renderer, cfg, &bar.modules_left, workspaces, clock, &mut x, height, &mut hits);

    // Center: centered as a group.
    let center_w = section_width(renderer, cfg, &bar.modules_center, workspaces, clock);
    let mut x = ((width - center_w) / 2.0).max(pad);
    draw_section(renderer, cfg, &bar.modules_center, workspaces, clock, &mut x, height, &mut hits);

    // Right: flow ending at right padding.
    let right_w = section_width(renderer, cfg, &bar.modules_right, workspaces, clock);
    let mut x = (width - pad - right_w).max(pad);
    draw_section(renderer, cfg, &bar.modules_right, workspaces, clock, &mut x, height, &mut hits);

    hits
}

fn section_width(
    renderer: &mut Renderer,
    cfg: &Config,
    modules: &[String],
    workspaces: &[&Workspace],
    clock: &str,
) -> f32 {
    let mut total = 0.0;
    let mut count = 0;
    for name in modules {
        let w = module_width(renderer, cfg, name, workspaces, clock);
        if w <= 0.0 {
            continue;
        }
        if count > 0 {
            total += cfg.bar.gap;
        }
        total += w;
        count += 1;
    }
    total
}

fn module_width(
    renderer: &mut Renderer,
    cfg: &Config,
    name: &str,
    workspaces: &[&Workspace],
    clock: &str,
) -> f32 {
    match name {
        "workspaces" => {
            let items = measure_workspaces(renderer, cfg, workspaces);
            ws_total(&items)
        }
        "clock" => renderer.measure_text(clock, cfg.bar.font_size, Weight::NORMAL),
        // Unknown modules are ignored until they are implemented.
        _ => 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_section(
    renderer: &mut Renderer,
    cfg: &Config,
    modules: &[String],
    workspaces: &[&Workspace],
    clock: &str,
    x: &mut f32,
    height: f32,
    hits: &mut Vec<Hit>,
) {
    let mut first = true;
    for name in modules {
        let w = module_width(renderer, cfg, name, workspaces, clock);
        if w <= 0.0 {
            continue;
        }
        if !first {
            *x += cfg.bar.gap;
        }
        first = false;
        match name.as_str() {
            "workspaces" => {
                let items = measure_workspaces(renderer, cfg, workspaces);
                draw_workspaces(renderer, cfg, &items, *x, height, hits);
            }
            "clock" => {
                let y = text_y(renderer, cfg, height);
                renderer.draw_text(
                    *x,
                    y,
                    clock,
                    cfg.bar.font_size,
                    Weight::NORMAL,
                    cfg.palette.fg,
                );
            }
            _ => {}
        }
        *x += w;
    }
}

fn text_y(renderer: &Renderer, cfg: &Config, height: f32) -> f32 {
    (height - renderer.line_height(cfg.bar.font_size)) / 2.0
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

fn measure_workspaces(renderer: &mut Renderer, cfg: &Config, workspaces: &[&Workspace]) -> Vec<WsItem> {
    workspaces
        .iter()
        .map(|ws| {
            let label = niri::workspace_label(ws);
            let weight = if ws.is_focused {
                Weight::BOLD
            } else {
                Weight::NORMAL
            };
            let text_w = renderer.measure_text(&label, cfg.bar.font_size, weight);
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

fn draw_workspaces(
    renderer: &mut Renderer,
    cfg: &Config,
    items: &[WsItem],
    start_x: f32,
    height: f32,
    hits: &mut Vec<Hit>,
) {
    let pal = &cfg.palette;
    let font_size = cfg.bar.font_size;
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
            action: HitAction::FocusWorkspace(item.id),
        });

        x += w + WS_GAP;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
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
    fn layout_produces_hits_for_every_workspace() {
        let cfg = Config::default();
        let mut renderer = Renderer::new(&cfg.bar.font);
        let wss = [ws(10, 1, true), ws(11, 2, false)];
        let refs: Vec<&Workspace> = wss.iter().collect();

        renderer.resize(800, cfg.bar.height);
        let hits = draw_bar(&mut renderer, &cfg, &refs, 800.0, cfg.bar.height as f32, "12:34");

        assert_eq!(hits.len(), 2);
        let ids: Vec<u64> = hits
            .iter()
            .map(|h| match h.action {
                HitAction::FocusWorkspace(id) => id,
            })
            .collect();
        assert_eq!(ids, vec![10, 11]);

        // First pill sits right after the left padding and is clickable.
        assert!(hits[0].contains(cfg.bar.padding + 2.0, cfg.bar.height as f32 / 2.0));
        // ...but not far to the right where the clock is.
        assert!(!hits[0].contains(400.0, cfg.bar.height as f32 / 2.0));
        assert!(hits[1].x > hits[0].x);
        for hit in &hits {
            assert!(hit.x >= 0.0);
            assert!(hit.x + hit.w <= 800.0);
            assert!(hit.y >= 0.0 && hit.y + hit.h <= cfg.bar.height as f32 + 0.01);
        }
    }

    #[test]
    fn empty_workspaces_still_draws_clock_without_hits() {
        let cfg = Config::default();
        let mut renderer = Renderer::new(&cfg.bar.font);
        renderer.resize(800, cfg.bar.height);
        let hits = draw_bar(&mut renderer, &cfg, &[], 800.0, cfg.bar.height as f32, "12:34");
        assert!(hits.is_empty());
    }
}
