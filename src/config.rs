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
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|_| anyhow!("invalid hex color: {s:?}"))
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
}

#[derive(Debug, Clone)]
pub struct Palette {
    pub bg: Rgba,
    pub fg: Rgba,
    pub accent: Rgba,
    pub urgent: Rgba,
    pub muted: Rgba,
    pub surface: Rgba,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            bg: Rgba::rgb(0x0c, 0x14, 0x1b).with_alpha(235),
            fg: Rgba::rgb(0xdb, 0xe3, 0xed),
            accent: Rgba::rgb(0x8e, 0xcd, 0xf8),
            urgent: Rgba::rgb(0xff, 0xae, 0xa4),
            muted: Rgba::rgb(0x8b, 0x95, 0xa1),
            surface: Rgba::rgb(0xff, 0xff, 0xff).with_alpha(28),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BarConfig {
    pub height: u32,
    pub margin_top: u32,
    pub margin_sides: u32,
    pub font: String,
    pub font_size: f32,
    pub radius: f32,
    pub padding: f32,
    pub gap: f32,
    pub modules_left: Vec<String>,
    pub modules_center: Vec<String>,
    pub modules_right: Vec<String>,
    pub clock_format: String,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            height: 34,
            margin_top: 6,
            margin_sides: 8,
            font: "JetBrainsMono Nerd Font".to_string(),
            font_size: 13.0,
            radius: 12.0,
            padding: 12.0,
            gap: 10.0,
            modules_left: vec!["workspaces".to_string()],
            modules_center: vec![],
            modules_right: vec!["clock".to_string()],
            clock_format: "%H:%M".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub palette: Palette,
    pub bar: BarConfig,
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
        Ok(cfg)
    }
}

fn apply_palette(pal: &mut Palette, node: &KdlNode) -> Result<()> {
    for (key, slot) in [
        ("bg", &mut pal.bg),
        ("fg", &mut pal.fg),
        ("accent", &mut pal.accent),
        ("urgent", &mut pal.urgent),
        ("muted", &mut pal.muted),
        ("surface", &mut pal.surface),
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
    Ok(Some(Rgba::parse_hex(s).with_context(|| format!("palette.{key}"))?))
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
    if let Some(v) = f32_entry(node, "radius")? {
        bar.radius = v.max(0.0);
    }
    if let Some(v) = f32_entry(node, "padding")? {
        bar.padding = v.max(0.0);
    }
    if let Some(v) = f32_entry(node, "gap")? {
        bar.gap = v.max(0.0);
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
        assert_eq!(Rgba::parse_hex("#0c141b").unwrap(), Rgba::rgb(0x0c, 0x14, 0x1b));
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
        assert_eq!(cfg.palette.fg, Palette::default().fg);
        assert_eq!(cfg.bar.height, 40);
        assert_eq!(cfg.bar.font_size, 15.0);
        assert_eq!(cfg.bar.radius, 8.5);
        assert_eq!(cfg.bar.modules_left, vec!["workspaces", "media"]);
        assert_eq!(cfg.bar.modules_right, vec!["clock", "battery"]);
        assert_eq!(cfg.bar.clock_format, "%H:%M %d/%m");
    }

    #[test]
    fn empty_config_is_default() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.bar.height, Config::default().bar.height);
    }
}
