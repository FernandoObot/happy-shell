use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use kdl::{KdlDocument, KdlNode};

/// A color with straight (non-premultiplied) RGBA components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn parse_hex(s: &str) -> Result<Self> {
        let hex = s
            .strip_prefix('#')
            .ok_or_else(|| anyhow!("color must start with '#': {s:?}"))?;
        if hex.len() != 6 && hex.len() != 8 {
            bail!("color must be #rrggbb or #rrggbbaa: {s:?}");
        }
        let byte = |i: usize| -> Result<u8> {
            u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| anyhow!("invalid hex color: {s:?}"))
        };
        Ok(Self {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: if hex.len() == 8 { byte(6)? } else { 255 },
        })
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Linear interpolation between two colors (k = 0 -> self, k = 1 -> other).
    pub fn lerp(self, other: Rgba, k: f32) -> Rgba {
        let k = k.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| {
            (a as f32 + (b as f32 - a as f32) * k)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgba {
            r: l(self.r, other.r),
            g: l(self.g, other.g),
            b: l(self.b, other.b),
            a: l(self.a, other.a),
        }
    }

    /// Multiply RGB channels (clamped), keeping alpha.
    pub fn scale(self, f: f32) -> Rgba {
        let s = |c: u8| (c as f32 * f).round().clamp(0.0, 255.0) as u8;
        Rgba {
            r: s(self.r),
            g: s(self.g),
            b: s(self.b),
            a: self.a,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Palette {
    /// Bar panel background (graphite).
    pub bg: Rgba,
    /// Primary text.
    pub fg: Rgba,
    /// Dimmed labels (e.g. "cpu", "ram").
    pub muted: Rgba,
    /// Faint details.
    pub faint: Rgba,
    /// The single accent color everything else is derived from.
    pub accent: Rgba,
    /// Brightened accent for hot/critical states ("ember").
    pub urgent: Rgba,
    /// Good/charging state.
    pub ok: Rgba,
    /// Raised surface.
    pub surface: Rgba,
    /// Brighter raised surface (gauge base).
    pub surface_hi: Rgba,
    /// 1px borders and separators.
    pub border: Rgba,
}

impl Palette {
    /// Graphite palette derived from one accent color (yami-style):
    /// near-black panels subtly tinted by the accent, soft light text and a
    /// single accent used for filled gauges and highlights.
    pub fn graphite_from_accent(accent: Rgba) -> Self {
        let a = Rgba::rgb(accent.r, accent.g, accent.b);
        let mix = |base: u32, k: f32| {
            let base = Rgba::rgb((base >> 16) as u8, (base >> 8) as u8, base as u8);
            base.lerp(a, k)
        };
        let panel = mix(0x0e0c0c, 0.055);
        Self {
            bg: panel.with_alpha(245),
            fg: mix(0xebe5e4, 0.05),
            muted: mix(0x8c8282, 0.12),
            faint: mix(0x5c5252, 0.10),
            accent: a,
            urgent: a.scale(1.3),
            ok: Rgba::rgb(0x78, 0xc8, 0x78),
            surface: mix(0x161313, 0.08),
            surface_hi: mix(0x1f1b1b, 0.12),
            border: panel.lerp(a, 0.3),
        }
    }

    /// Empty gauge segment color.
    pub fn gauge_empty(&self) -> Rgba {
        self.surface_hi.lerp(self.border, 0.45)
    }

    /// 1px top highlight on filled gauge pixels.
    pub fn gauge_highlight(&self, filled: Rgba) -> Rgba {
        filled.lerp(Rgba::rgb(0xff, 0xff, 0xff), 0.35)
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::graphite_from_accent(Rgba::rgb(0x8e, 0xcd, 0xf8))
    }
}

impl BarConfig {
    /// Effective size for Nerd Font icon glyphs.
    pub fn icon_size(&self) -> f32 {
        if self.icon_size > 0.0 {
            self.icon_size
        } else {
            self.font_size
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Separator {
    None,
    Line,
    Dot,
}

#[derive(Debug, Clone)]
pub struct BarConfig {
    pub height: u32,
    pub margin_top: u32,
    pub margin_sides: u32,
    pub font: String,
    pub font_size: f32,
    /// Font used only for Nerd Font icon glyphs (empty = same as `font`).
    pub icon_font: String,
    /// Size for Nerd Font icon glyphs (0 = same as `font_size`).
    pub icon_size: f32,
    pub radius: f32,
    pub padding: f32,
    pub gap: f32,
    /// 1px outline around the bar (0 disables it).
    pub border_width: u32,
    /// Thin separator drawn between modules inside a section.
    pub separator: Separator,
    pub modules_left: Vec<String>,
    pub modules_center: Vec<String>,
    pub modules_right: Vec<String>,
    pub clock_format: String,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            height: 30,
            margin_top: 5,
            margin_sides: 10,
            font: "JetBrainsMono Nerd Font".to_string(),
            font_size: 13.0,
            icon_font: String::new(),
            icon_size: 0.0,
            radius: 5.0,
            padding: 10.0,
            gap: 10.0,
            border_width: 1,
            separator: Separator::Line,
            modules_left: vec![
                "cpu".to_string(),
                "memory".to_string(),
                "temperature".to_string(),
                "tray".to_string(),
            ],
            modules_center: vec![
                "bluetooth".to_string(),
                "clock".to_string(),
                "network".to_string(),
            ],
            modules_right: vec![
                "mpris".to_string(),
                "media-prev".to_string(),
                "media-play".to_string(),
                "media-next".to_string(),
                "microphone".to_string(),
                "volume".to_string(),
                "backlight".to_string(),
                "battery".to_string(),
                "power".to_string(),
            ],
            clock_format: "%H:%M".to_string(),
        }
    }
}

/// Free-form options of one widget, parsed from `modules { <name> { ... } }`.
///
/// Example:
/// ```kdl
/// modules {
///     memory {
///         format " {used:0.1f}G"
///         click-right "kitty -e btop"
///     }
///     mpris {
///         player-icons {
///             default "󰝚"
///             spotify "󰓇"
///         }
///     }
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct WidgetCfg {
    pub strings: HashMap<String, String>,
    pub ints: HashMap<String, i64>,
    pub floats: HashMap<String, f64>,
    pub lists: HashMap<String, Vec<String>>,
    pub maps: HashMap<String, HashMap<String, String>>,
}

impl WidgetCfg {
    pub fn s(&self, key: &str) -> Option<&str> {
        self.strings.get(key).map(String::as_str)
    }

    /// String option or default.
    pub fn s_or(&self, key: &str, default: &str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    pub fn i_or(&self, key: &str, default: i64) -> i64 {
        self.ints.get(key).copied().unwrap_or(default)
    }

    /// String list option (`format-icons "a" "b" "c"`), or default.
    pub fn list_or(&self, key: &str, default: &[&str]) -> Vec<String> {
        self.lists
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.iter().map(|s| s.to_string()).collect())
    }

    /// Nested map option, e.g. `player-icons { spotify "󰓇" }`.
    pub fn map(&self, key: &str) -> Option<&HashMap<String, String>> {
        self.maps.get(key)
    }
}

/// Options for the login / lock screen.
#[derive(Debug, Clone)]
pub struct LockConfig {
    /// Lock-screen background: None/"auto" follows the desktop wallpaper,
    /// "colors"/"none" forces the solid shell colour, otherwise a fixed image.
    pub background: Option<String>,
    /// Avatar image path; empty/None auto-detects (AccountsService, ~/.face).
    pub avatar: Option<String>,
    /// PAM service used to verify the password.
    pub pam_service: String,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self {
            background: None,
            avatar: None,
            pam_service: "login".to_string(),
        }
    }
}

/// Options for the greetd greeter mode (`happy-shell greeter`).
#[derive(Debug, Clone)]
pub struct GreeterConfig {
    /// User to log in as; None = first regular user in /etc/passwd.
    pub user: Option<String>,
    /// Session command passed to greetd's start_session.
    pub session: String,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        Self {
            user: None,
            session: "niri-session".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub palette: Palette,
    pub bar: BarConfig,
    /// Per-widget options, keyed by module name.
    pub widgets: HashMap<String, WidgetCfg>,
    pub lock: LockConfig,
    pub greeter: GreeterConfig,
}

impl Config {
    /// Options for a module. Accepts waybar-style aliases for a few modules.
    pub fn widget(&self, name: &str) -> WidgetCfg {
        let canonical = match name {
            "pulseaudio" => "volume",
            "pulseaudio#microphone" => "microphone",
            "media-pause" => "media-play",
            other => other,
        };
        self.widgets.get(canonical).cloned().unwrap_or_default()
    }

    /// Whether a module (e.g. "workspaces") is placed in any bar section.
    pub fn has_module(&self, name: &str) -> bool {
        self.bar
            .modules_left
            .iter()
            .chain(&self.bar.modules_center)
            .chain(&self.bar.modules_right)
            .any(|m| m == name)
    }
}

/// Default config location: $XDG_CONFIG_HOME/happy-shell/config.kdl
pub fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("happy-shell").join("config.kdl"))
}

impl Config {
    /// Load the config from `path`, or from the default location if it exists.
    /// Falls back to built-in defaults when no file exists.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = match path {
            Some(p) => Some(p.to_path_buf()),
            None => default_config_path().filter(|p| p.exists()),
        };
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let src = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::parse(&src).with_context(|| format!("parsing config {}", path.display()))
    }

    pub fn parse(src: &str) -> Result<Self> {
        let doc: KdlDocument = src.parse().map_err(|e: kdl::KdlError| anyhow!("{e}"))?;
        let mut cfg = Self::default();

        if let Some(node) = doc.get("palette") {
            apply_palette(&mut cfg.palette, node)?;
        }
        if let Some(node) = doc.get("bar") {
            apply_bar(&mut cfg.bar, node)?;
        }
        if let Some(node) = doc.get("modules") {
            apply_modules(&mut cfg.widgets, node)?;
        }
        if let Some(node) = doc.get("lock") {
            apply_lock(&mut cfg.lock, node)?;
        }
        if let Some(node) = doc.get("greeter") {
            apply_greeter(&mut cfg.greeter, node)?;
        }
        Ok(cfg)
    }
}

fn apply_greeter(greeter: &mut GreeterConfig, node: &KdlNode) -> Result<()> {
    if let Some(v) = string_entry(node, "user")? {
        greeter.user = (!v.trim().is_empty()).then_some(v.trim().to_string());
    }
    if let Some(v) = string_entry(node, "session")? {
        if !v.trim().is_empty() {
            greeter.session = v.trim().to_string();
        }
    }
    Ok(())
}

fn apply_lock(lock: &mut LockConfig, node: &KdlNode) -> Result<()> {
    if let Some(v) = string_entry(node, "background")? {
        lock.background = (!v.trim().is_empty()).then_some(v);
    }
    if let Some(v) = string_entry(node, "avatar")? {
        lock.avatar = (!v.trim().is_empty()).then_some(v);
    }
    if let Some(v) = string_entry(node, "pam-service")? {
        if !v.trim().is_empty() {
            lock.pam_service = v;
        }
    }
    Ok(())
}

fn apply_palette(pal: &mut Palette, node: &KdlNode) -> Result<()> {
    // Setting an accent rebuilds the graphite palette from it; explicit
    // colours below then override whatever was derived.
    if let Some(accent) = color_entry(node, "accent")? {
        *pal = Palette::graphite_from_accent(accent);
    }
    for (key, slot) in [
        ("bg", &mut pal.bg),
        ("fg", &mut pal.fg),
        ("muted", &mut pal.muted),
        ("faint", &mut pal.faint),
        ("accent", &mut pal.accent),
        ("urgent", &mut pal.urgent),
        ("ok", &mut pal.ok),
        ("surface", &mut pal.surface),
        ("surface-hi", &mut pal.surface_hi),
        ("border", &mut pal.border),
    ] {
        if let Some(c) = color_entry(node, key)? {
            *slot = c;
        }
    }
    Ok(())
}

fn color_entry(node: &KdlNode, key: &str) -> Result<Option<Rgba>> {
    // Palette entries are child nodes: `bg "#rrggbb"`.
    let Some(child) = node.children().and_then(|children| children.get(key)) else {
        return Ok(None);
    };
    let s = child
        .entries()
        .iter()
        .find(|e| e.name().is_none())
        .and_then(|e| e.value().as_string())
        .ok_or_else(|| {
            anyhow!("palette.{key} must be a color string like \"#rrggbb\" or \"#rrggbbaa\"")
        })?;
    Ok(Some(
        Rgba::parse_hex(s).with_context(|| format!("palette.{key}"))?,
    ))
}

/// Parse `modules { <name> { <option> <value...> } }` generically.
///
/// * single string/integer/float value -> strings / ints / floats
/// * several string values -> lists (e.g. `format-icons "a" "b"`)
/// * nested children -> maps (e.g. `player-icons { default "x" }`)
fn apply_modules(widgets: &mut HashMap<String, WidgetCfg>, node: &KdlNode) -> Result<()> {
    let Some(children) = node.children() else {
        return Ok(());
    };
    for module in children.nodes() {
        let name = module.name().value().to_string();
        let mut wc = WidgetCfg::default();
        if let Some(options) = module.children() {
            for option in options.nodes() {
                let key = option.name().value().to_string();
                if let Some(kids) = option.children() {
                    let mut map = HashMap::new();
                    for kv in kids.nodes() {
                        if let Some(v) = kv
                            .entries()
                            .iter()
                            .find(|e| e.name().is_none())
                            .and_then(|e| e.value().as_string())
                        {
                            map.insert(kv.name().value().to_string(), v.to_string());
                        }
                    }
                    wc.maps.insert(key, map);
                    continue;
                }
                let args: Vec<&kdl::KdlValue> = option
                    .entries()
                    .iter()
                    .filter(|e| e.name().is_none())
                    .map(|e| e.value())
                    .collect();
                if args.is_empty() {
                    continue;
                }
                if args.len() == 1 {
                    let v = args[0];
                    if let Some(s) = v.as_string() {
                        wc.strings.insert(key, s.to_string());
                    } else if let Some(i) = v.as_integer() {
                        wc.ints.insert(key, i as i64);
                    } else if let Some(f) = v.as_float() {
                        wc.floats.insert(key, f);
                    }
                    continue;
                }
                if args.iter().all(|v| v.as_string().is_some()) {
                    let list: Vec<String> = args
                        .iter()
                        .filter_map(|v| v.as_string().map(str::to_string))
                        .collect();
                    wc.lists.insert(key, list);
                }
            }
        }
        widgets.insert(name, wc);
    }
    Ok(())
}

fn apply_bar(bar: &mut BarConfig, node: &KdlNode) -> Result<()> {
    if let Some(v) = u32_entry(node, "height")? {
        bar.height = v.clamp(16, 200);
    }
    if let Some(v) = u32_entry(node, "margin-top")? {
        bar.margin_top = v.min(200);
    }
    if let Some(v) = u32_entry(node, "margin-sides")? {
        bar.margin_sides = v.min(400);
    }
    if let Some(v) = string_entry(node, "font")? {
        bar.font = v;
    }
    if let Some(v) = f32_entry(node, "font-size")? {
        bar.font_size = v.clamp(6.0, 72.0);
    }
    if let Some(v) = string_entry(node, "icon-font")? {
        bar.icon_font = v;
    }
    if let Some(v) = f32_entry(node, "icon-size")? {
        bar.icon_size = v.clamp(0.0, 96.0);
    }
    if let Some(v) = f32_entry(node, "radius")? {
        bar.radius = v.max(0.0);
    }
    if let Some(v) = f32_entry(node, "padding")? {
        bar.padding = v.max(0.0);
    }
    if let Some(v) = f32_entry(node, "gap")? {
        bar.gap = v.max(0.0);
    }
    if let Some(v) = u32_entry(node, "border-width")? {
        bar.border_width = v.min(8);
    }
    if let Some(v) = string_entry(node, "separator")? {
        bar.separator = match v.as_str() {
            "none" => Separator::None,
            "dot" | "dots" => Separator::Dot,
            "line" => Separator::Line,
            other => bail!("separator must be \"none\", \"line\" or \"dot\", got {other:?}"),
        };
    }
    if let Some(v) = string_entry(node, "clock-format")? {
        bar.clock_format = v;
    }
    if let Some(list) = string_list_entry(node, "modules-left")? {
        bar.modules_left = list;
    }
    if let Some(list) = string_list_entry(node, "modules-center")? {
        bar.modules_center = list;
    }
    if let Some(list) = string_list_entry(node, "modules-right")? {
        bar.modules_right = list;
    }
    Ok(())
}

/// Values of a child node, e.g. for `height 34` or `modules-left "a" "b"`
/// inside `bar { ... }`. Returns None when the child node is absent.
fn child_args<'a>(node: &'a KdlNode, key: &str) -> Option<Vec<&'a kdl::KdlValue>> {
    let child = node.children()?.get(key)?;
    Some(
        child
            .entries()
            .iter()
            .filter(|e| e.name().is_none())
            .map(|e| e.value())
            .collect(),
    )
}

fn u32_entry(node: &KdlNode, key: &str) -> Result<Option<u32>> {
    let Some(args) = child_args(node, key) else {
        return Ok(None);
    };
    let n = args
        .first()
        .and_then(|v| v.as_integer())
        .and_then(|i| u32::try_from(i).ok())
        .ok_or_else(|| anyhow!("{key} must be a non-negative integer"))?;
    Ok(Some(n))
}

fn f32_entry(node: &KdlNode, key: &str) -> Result<Option<f32>> {
    let Some(args) = child_args(node, key) else {
        return Ok(None);
    };
    let n = args
        .first()
        .and_then(|v| {
            v.as_float()
                .map(|f| f as f32)
                .or_else(|| v.as_integer().map(|i| i as f32))
        })
        .ok_or_else(|| anyhow!("{key} must be a number"))?;
    Ok(Some(n))
}

fn string_entry(node: &KdlNode, key: &str) -> Result<Option<String>> {
    let Some(args) = child_args(node, key) else {
        return Ok(None);
    };
    let s = args
        .first()
        .and_then(|v| v.as_string())
        .ok_or_else(|| anyhow!("{key} must be a string"))?;
    Ok(Some(s.to_string()))
}

fn string_list_entry(node: &KdlNode, key: &str) -> Result<Option<Vec<String>>> {
    let Some(args) = child_args(node, key) else {
        return Ok(None);
    };
    let mut list = Vec::new();
    for value in args {
        let s = value
            .as_string()
            .ok_or_else(|| anyhow!("{key} arguments must be strings"))?;
        if !s.is_empty() {
            list.push(s.to_string());
        }
    }
    Ok(Some(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors() {
        assert_eq!(
            Rgba::parse_hex("#0c141b").unwrap(),
            Rgba::rgb(0x0c, 0x14, 0x1b)
        );
        assert_eq!(
            Rgba::parse_hex("#0c141bcc").unwrap(),
            Rgba::rgb(0x0c, 0x14, 0x1b).with_alpha(0xcc)
        );
        assert!(Rgba::parse_hex("0c141b").is_err());
        assert!(Rgba::parse_hex("#zzzzzz").is_err());
    }

    #[test]
    fn parses_config() {
        let src = r##"
            palette {
                bg "#112233cc"
                accent "#ff0000"
            }
            bar {
                height 40
                font-size 15
                radius 8.5
                modules-left "workspaces" "media"
                modules-right "clock" "battery"
                clock-format "%H:%M %d/%m"
            }
        "##;
        let cfg = Config::parse(src).unwrap();
        assert_eq!(cfg.palette.bg, Rgba::rgb(0x11, 0x22, 0x33).with_alpha(0xcc));
        assert_eq!(cfg.palette.accent, Rgba::rgb(255, 0, 0));
        // fg was not set: it comes from the graphite palette derived from the accent.
        assert_eq!(
            cfg.palette.fg,
            Palette::graphite_from_accent(Rgba::rgb(255, 0, 0)).fg
        );
        assert_eq!(cfg.bar.height, 40);
        assert_eq!(cfg.bar.font_size, 15.0);
        assert_eq!(cfg.bar.radius, 8.5);
        assert_eq!(cfg.bar.modules_left, vec!["workspaces", "media"]);
        assert_eq!(cfg.bar.modules_right, vec!["clock", "battery"]);
        assert_eq!(cfg.bar.clock_format, "%H:%M %d/%m");
    }

    #[test]
    fn parses_module_options() {
        let src = r##"
            modules {
                memory {
                    format "M {used:0.1f}G"
                    click-right "kitty -e btop"
                    interval 15
                    ratio 0.5
                }
                volume {
                    format-icons "a" "b" "c"
                }
                mpris {
                    max-length 12
                    player-icons {
                        default "D"
                        spotify "S"
                    }
                }
            }
        "##;
        let cfg = Config::parse(src).unwrap();
        let mem = cfg.widget("memory");
        assert_eq!(mem.s_or("format", "x"), "M {used:0.1f}G");
        assert_eq!(mem.s("click-right"), Some("kitty -e btop"));
        assert_eq!(mem.i_or("interval", 0), 15);
        assert_eq!(mem.floats.get("ratio"), Some(&0.5));
        // alias
        let vol = cfg.widget("pulseaudio");
        assert_eq!(vol.list_or("format-icons", &[]), vec!["a", "b", "c"]);
        let mpris = cfg.widget("mpris");
        assert_eq!(mpris.i_or("max-length", 18), 12);
        let icons = mpris.map("player-icons").unwrap();
        assert_eq!(icons.get("default").map(String::as_str), Some("D"));
        assert_eq!(icons.get("spotify").map(String::as_str), Some("S"));
        // unknown widget falls back to empty defaults
        assert_eq!(cfg.widget("nope").s("format"), None);
    }

    #[test]
    fn palette_is_derived_from_accent() {
        let ice = Palette::graphite_from_accent(Rgba::rgb(0x8e, 0xcd, 0xf8));
        let warm = Palette::graphite_from_accent(Rgba::rgb(0xf8, 0x8e, 0x5c));
        // Graphite panels stay dark; text stays light.
        assert!(ice.bg.r < 40 && ice.bg.g < 40 && ice.bg.b < 40);
        assert!(ice.fg.r > 200);
        // The panel picks up a hint of the accent hue.
        assert!(ice.bg.b > ice.bg.r);
        assert!(warm.bg.r > warm.bg.b);
        // Border is clearly visible against the panel.
        assert!(ice.border.b > ice.bg.b);
        // Derived colors differ between accents.
        assert_ne!(ice.border, warm.border);
        // Parsing an accent-only palette yields the same result.
        let cfg = Config::parse("palette {\n accent \"#8ecdf8\"\n}").unwrap();
        assert_eq!(cfg.palette.accent, ice.accent);
        assert_eq!(cfg.palette.border, ice.border);
    }

    #[test]
    fn bar_parses_border_separator_and_defaults_without_workspaces() {
        let cfg = Config::parse(
            r##"bar { border-width 2; separator "dot"; font-size 14; icon-font "JetBrainsMono Nerd Font"; icon-size 16 }"##,
        )
        .unwrap();
        assert_eq!(cfg.bar.border_width, 2);
        assert_eq!(cfg.bar.separator, Separator::Dot);
        assert_eq!(cfg.bar.font_size, 14.0);
        assert_eq!(cfg.bar.icon_font, "JetBrainsMono Nerd Font");
        assert_eq!(cfg.bar.icon_size(), 16.0);
        // icon-size 0 (default) follows font-size.
        assert_eq!(Config::default().bar.icon_size(), 13.0);
        let defaults = Config::default();
        assert!(!defaults.has_module("workspaces"));
        assert!(defaults.has_module("cpu"));
        assert!(defaults.has_module("tray"));
        assert!(Config::parse("bar { separator \"nope\" }").is_err());
    }

    #[test]
    fn parses_lock_options() {
        let cfg = Config::parse(
            r##"lock { background "/tmp/wall.png"; avatar "/tmp/me.png"; pam-service "gtklock" }"##,
        )
        .unwrap();
        assert_eq!(cfg.lock.background.as_deref(), Some("/tmp/wall.png"));
        assert_eq!(cfg.lock.avatar.as_deref(), Some("/tmp/me.png"));
        assert_eq!(cfg.lock.pam_service, "gtklock");
        let defaults = Config::default();
        assert!(defaults.lock.background.is_none());
        assert!(defaults.lock.avatar.is_none());
        assert_eq!(defaults.lock.pam_service, "login");
        let empty = Config::parse("lock { background \"\"; avatar \"\" }").unwrap();
        assert!(empty.lock.background.is_none());
        assert!(empty.lock.avatar.is_none());
    }

    #[test]
    fn parses_greeter_options() {
        let cfg = Config::parse(r#"greeter { user "fernando"; session "/usr/bin/niri-session" }"#)
            .unwrap();
        assert_eq!(cfg.greeter.user.as_deref(), Some("fernando"));
        assert_eq!(cfg.greeter.session, "/usr/bin/niri-session");
        let defaults = Config::default();
        assert!(defaults.greeter.user.is_none());
        assert_eq!(defaults.greeter.session, "niri-session");
        // Empty values fall back to defaults instead of clearing them.
        let empty = Config::parse("greeter { user \"\"; session \"\" }").unwrap();
        assert!(empty.greeter.user.is_none());
        assert_eq!(empty.greeter.session, "niri-session");
    }

    #[test]
    fn empty_config_is_default() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.bar.height, Config::default().bar.height);
    }
}
