//! Wallpaper resolution for the lock / login screen.
//!
//! Follows the wallpaper managed by skwd-wall (pure file reads, no subprocesses):
//! `~/.cache/skwd-wall-v2/outputs.json` has the current wallpaper per output
//! (`type` = "static" for images, "video" for animated wallpapers, ...) and
//! `last-wallpaper.json` is the fallback when an output has no entry.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::LockConfig;

fn cache_root() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("skwd-wall-v2"));
        }
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/skwd-wall-v2"))
}

/// A skwd wallpaper entry is usable when it is a static image that exists.
fn parse_static(v: &serde_json::Value) -> Option<String> {
    if v.get("type").and_then(|t| t.as_str()) != Some("static") {
        return None;
    }
    let path = v.get("path")?.as_str()?;
    if path.is_empty() || !Path::new(path).is_file() {
        return None;
    }
    Some(path.to_string())
}

fn resolve_skwd_in(root: &Path, output: Option<&str>) -> Option<String> {
    if let Some(name) = output {
        if let Ok(text) = fs::read_to_string(root.join("outputs.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(entry) = v.get(name) {
                    // This output has its own entry: static image, or video /
                    // unsupported (None) so the shell-coloured backdrop is used.
                    return parse_static(entry);
                }
            }
        }
    }
    let text = fs::read_to_string(root.join("last-wallpaper.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    parse_static(&v)
}

/// Current static wallpaper path set by skwd-wall for an output
/// (None when it is a video, another animated kind, or nothing is set).
pub fn skwd_wallpaper(output: Option<&str>) -> Option<String> {
    let root = cache_root()?;
    resolve_skwd_in(&root, output)
}

/// Lock-screen background according to the config:
/// - None / "" / "auto": follow the desktop wallpaper per output (video -> colors)
/// - "colors" / "none": always the shell-coloured graphite backdrop
/// - any other string: fixed image path
pub fn lock_background(cfg: &LockConfig, output: Option<&str>) -> Option<String> {
    match cfg.background.as_deref() {
        None | Some("") | Some("auto") => skwd_wallpaper(output),
        Some("colors") | Some("none") => None,
        Some(path) => Some(path.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "happy-shell-wp-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn resolves_per_output_static_and_falls_back_to_last() {
        let root = temp_root("perout");
        let a = root.join("a.png");
        let b = root.join("b.png");
        let last = root.join("last.png");
        touch(&a);
        touch(&b);
        touch(&last);
        fs::write(
            root.join("outputs.json"),
            format!(
                r#"{{"eDP-1":{{"path":{},"type":"static"}},"HDMI-A-2":{{"path":{},"type":"video"}}}}"#,
                serde_json::to_string(a.to_str().unwrap()).unwrap(),
                serde_json::to_string(b.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();
        fs::write(
            root.join("last-wallpaper.json"),
            format!(
                r#"{{"path":{},"type":"static"}}"#,
                serde_json::to_string(last.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();

        assert_eq!(
            resolve_skwd_in(&root, Some("eDP-1")),
            Some(a.to_string_lossy().into_owned())
        );
        // Video output => None (shell colours), never the fallback.
        assert_eq!(resolve_skwd_in(&root, Some("HDMI-A-2")), None);
        // Unknown output => last wallpaper fallback.
        assert_eq!(
            resolve_skwd_in(&root, Some("DP-1")),
            Some(last.to_string_lossy().into_owned())
        );
        assert_eq!(
            resolve_skwd_in(&root, None),
            Some(last.to_string_lossy().into_owned())
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn missing_or_nonexistent_files_yield_none() {
        let root = temp_root("missing");
        assert_eq!(resolve_skwd_in(&root, Some("eDP-1")), None);
        fs::write(
            root.join("last-wallpaper.json"),
            r#"{"path":"/nonexistent/wall.png","type":"static"}"#,
        )
        .unwrap();
        assert_eq!(resolve_skwd_in(&root, Some("eDP-1")), None);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn lock_background_modes() {
        let mut cfg = LockConfig::default();
        // "colors" forces the shell backdrop regardless of skwd.
        cfg.background = Some("colors".into());
        assert_eq!(lock_background(&cfg, Some("eDP-1")), None);
        cfg.background = Some("none".into());
        assert_eq!(lock_background(&cfg, Some("eDP-1")), None);
        // Fixed path is passed through verbatim.
        cfg.background = Some("/tmp/fixed.png".into());
        assert_eq!(
            lock_background(&cfg, Some("eDP-1")).as_deref(),
            Some("/tmp/fixed.png")
        );
    }
}
