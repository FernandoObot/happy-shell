//! Wallpaper resolution for the lock / login screen.
//!
//! Follows the wallpaper managed by skwd-wall (pure file reads, no subprocesses):
//! `~/.cache/skwd-wall-v2/outputs.json` has the current wallpaper per output
//! (`type` = "static" for images, "video" for animated wallpapers, ...) and
//! `last-wallpaper.json` is the fallback when an output has no entry.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::LockConfig;

/// Where the user session mirrors its current skwd-wall state for the greeter.
/// The greeter runs as an unprivileged account that cannot read the user's
/// home (often mode 0700), so the images are copied here instead.
pub const GREETER_SNAPSHOT_DIR: &str = "/var/lib/happy-shell/greeter";

/// Snapshot directory used by the greeter (overridable for testing).
pub fn greeter_snapshot_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HAPPY_SHELL_GREETER_SNAPSHOT") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(GREETER_SNAPSHOT_DIR)
}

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
                // skwd-wall writes "*" when a single wallpaper applies to all outputs.
                if let Some(entry) = v.get("*") {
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

/// Background according to the config, resolving "auto" against `root`:
/// - None / "" / "auto": follow the wallpaper described in `root` (video -> colors)
/// - "colors" / "none": always the shell-coloured graphite backdrop
/// - any other string: fixed image path
pub fn lock_background_in(cfg: &LockConfig, output: Option<&str>, root: &Path) -> Option<String> {
    match cfg.background.as_deref() {
        None | Some("") | Some("auto") => resolve_skwd_in(root, output),
        Some("colors") | Some("none") => None,
        Some(path) => Some(path.to_string()),
    }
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

/// Greeter background: "auto" reads the world-readable snapshot written by
/// the user session (see `sync_greeter_snapshot`).
pub fn greeter_background(cfg: &LockConfig, output: Option<&str>) -> Option<String> {
    lock_background_in(cfg, output, &greeter_snapshot_dir())
}

// ---------------------------------------------------------------------------
// Session -> greeter wallpaper snapshot
// ---------------------------------------------------------------------------

fn mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Cheap change detector: mtimes of the two skwd state files (None when the
/// user has no skwd cache at all, e.g. skwd-wall is not installed).
pub fn snapshot_stamp(source_root: &Path) -> Option<(u128, u128)> {
    if !source_root.is_dir() {
        return None;
    }
    Some((
        mtime_ns(&source_root.join("outputs.json")),
        mtime_ns(&source_root.join("last-wallpaper.json")),
    ))
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let dst = dir.join(name);
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))
}

/// Copy one skwd entry to the snapshot directory, rewriting a static image's
/// path to its world-readable copy. Videos and missing files are kept as-is:
/// the greeter turns anything non-static into the solid shell backdrop.
fn snapshot_entry(
    entry: &serde_json::Value,
    dest_root: &Path,
    copied: &mut HashMap<String, String>,
    next: &mut usize,
) -> Result<serde_json::Value, String> {
    if entry.get("type").and_then(|t| t.as_str()) != Some("static") {
        return Ok(entry.clone());
    }
    let Some(src) = entry
        .get("path")
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty())
    else {
        return Ok(entry.clone());
    };
    if !Path::new(src).is_file() {
        return Ok(entry.clone());
    }
    let name = match copied.get(src) {
        Some(name) => name.clone(),
        None => {
            *next += 1;
            let ext = Path::new(src)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| !e.is_empty() && e.len() <= 5)
                .unwrap_or_else(|| "img".to_string());
            let name = format!("wp-{next}.{ext}");
            let bytes = fs::read(src).map_err(|e| format!("{src}: {e}"))?;
            let tmp = dest_root.join(format!(".{name}.tmp"));
            let dst = dest_root.join(&name);
            fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
            fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            copied.insert(src.to_string(), name.clone());
            name
        }
    };
    let mut out = entry.clone();
    out["path"] = serde_json::Value::String(dest_root.join(&name).to_string_lossy().into_owned());
    out["type"] = serde_json::Value::String("static".to_string());
    Ok(out)
}

/// Mirror the skwd-wall state in `source_root` into `dest_root` using only
/// files the greeter account can read. Unused snapshot images are removed.
pub fn sync_greeter_snapshot(source_root: &Path, dest_root: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_root).map_err(|e| format!("{}: {e}", dest_root.display()))?;

    let mut copied = HashMap::new();
    let mut next = 0usize;

    // Per-output wallpapers.
    let outputs_src = fs::read_to_string(source_root.join("outputs.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    let mut outputs_out = serde_json::Map::new();
    if let Some(map) = outputs_src.as_object() {
        for (name, entry) in map {
            outputs_out.insert(
                name.clone(),
                snapshot_entry(entry, dest_root, &mut copied, &mut next)?,
            );
        }
    }
    let outputs_bytes =
        serde_json::to_vec(&serde_json::Value::Object(outputs_out)).map_err(|e| e.to_string())?;
    write_atomic(dest_root, "outputs.json", &outputs_bytes)?;

    // Fallback wallpaper.
    let last_src = fs::read_to_string(source_root.join("last-wallpaper.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object());
    let last_out = match last_src {
        Some(entry) => snapshot_entry(&entry, dest_root, &mut copied, &mut next)?,
        None => serde_json::json!({}),
    };
    let last_bytes = serde_json::to_vec(&last_out).map_err(|e| e.to_string())?;
    write_atomic(dest_root, "last-wallpaper.json", &last_bytes)?;

    // Remove snapshot images no longer referenced.
    let used: HashSet<&String> = copied.values().collect();
    if let Ok(rd) = fs::read_dir(dest_root) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with("wp-") && !used.contains(&name_str.to_string()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

/// `happy-shell greeter-sync`: mirror the current user's skwd wallpaper into
/// the greeter snapshot directory.
pub fn sync_greeter_snapshot_from_home() -> Result<(), String> {
    let source =
        cache_root().ok_or_else(|| "cannot determine the skwd cache directory".to_string())?;
    let dest = greeter_snapshot_dir();
    sync_greeter_snapshot(&source, &dest)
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
        // "*" applies to outputs without their own entry (static or video).
        fs::write(
            root.join("outputs.json"),
            format!(
                r#"{{"*":{{"path":{},"type":"static"}}}}"#,
                serde_json::to_string(&a.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        assert_eq!(
            resolve_skwd_in(&root, Some("DP-1")),
            Some(a.to_string_lossy().into_owned())
        );
        fs::write(
            root.join("outputs.json"),
            r#"{"*":{"path":"/x/v.mp4","type":"video"}}"#,
        )
        .unwrap();
        assert_eq!(resolve_skwd_in(&root, Some("DP-1")), None);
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

    #[test]
    fn lock_background_in_resolves_auto_against_given_root() {
        let root = temp_root("bgroot");
        let a = root.join("a.png");
        touch(&a);
        fs::write(
            root.join("last-wallpaper.json"),
            format!(
                r#"{{"path":{},"type":"static"}}"#,
                serde_json::to_string(a.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();
        let mut cfg = LockConfig::default(); // background None == auto
        assert_eq!(
            lock_background_in(&cfg, Some("eDP-1"), &root),
            Some(a.to_string_lossy().into_owned())
        );
        cfg.background = Some("auto".into());
        assert_eq!(
            lock_background_in(&cfg, Some("eDP-1"), &root),
            Some(a.to_string_lossy().into_owned())
        );
        cfg.background = Some("colors".into());
        assert_eq!(lock_background_in(&cfg, Some("eDP-1"), &root), None);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn snapshot_mirrors_static_images_per_output_and_videos_as_none() {
        let src = temp_root("snap-src");
        let dst = temp_root("snap-dst");
        let a = src.join("a.png");
        let last = src.join("last.png");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&last, b"LAST").unwrap();
        fs::write(
            src.join("outputs.json"),
            format!(
                r#"{{"eDP-1":{{"path":{},"type":"static"}},"HDMI-A-2":{{"path":"/x/video.mp4","type":"video"}},"DP-1":{{"path":{},"type":"static"}}}}"#,
                serde_json::to_string(a.to_str().unwrap()).unwrap(),
                serde_json::to_string(a.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();
        fs::write(
            src.join("last-wallpaper.json"),
            format!(
                r#"{{"path":{},"type":"static"}}"#,
                serde_json::to_string(last.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();

        sync_greeter_snapshot(&src, &dst).unwrap();
        let edp = resolve_skwd_in(&dst, Some("eDP-1")).unwrap();
        assert!(edp.starts_with(dst.to_string_lossy().as_ref()));
        assert_eq!(fs::read(&edp).unwrap(), b"AAA");
        // Same source image is copied once and shared by both outputs.
        assert_eq!(
            resolve_skwd_in(&dst, Some("DP-1")).as_deref(),
            Some(edp.as_str())
        );
        // Video => None (solid shell colour), never the fallback.
        assert_eq!(resolve_skwd_in(&dst, Some("HDMI-A-2")), None);
        // Fallback copied too.
        let fallback = resolve_skwd_in(&dst, Some("UNKNOWN")).unwrap();
        assert_eq!(fs::read(&fallback).unwrap(), b"LAST");
        let images = fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("wp-"))
            .count();
        assert_eq!(images, 2);

        // Stale snapshot images are cleaned up when the wallpaper changes.
        fs::write(
            src.join("last-wallpaper.json"),
            format!(
                r#"{{"path":{},"type":"static"}}"#,
                serde_json::to_string(a.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();
        fs::write(src.join("outputs.json"), "{}").unwrap();
        sync_greeter_snapshot(&src, &dst).unwrap();
        assert_eq!(
            resolve_skwd_in(&dst, Some("eDP-1")).as_deref(),
            Some(edp.as_str())
        );
        let images = fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("wp-"))
            .count();
        assert_eq!(images, 1);

        // Source state gone => empty snapshot, greeter falls back to solid.
        fs::remove_dir_all(&src).unwrap();
        sync_greeter_snapshot(&src, &dst).unwrap();
        assert_eq!(resolve_skwd_in(&dst, Some("eDP-1")), None);
        let images = fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("wp-"))
            .count();
        assert_eq!(images, 0);

        fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn snapshot_stamp_is_none_without_skwd_cache() {
        let missing = std::env::temp_dir().join("happy-shell-no-skwd-cache-xyz");
        let _ = fs::remove_dir_all(&missing);
        assert_eq!(snapshot_stamp(&missing), None);
        let root = temp_root("stamp");
        assert_eq!(snapshot_stamp(&root), Some((0, 0)));
        touch(&root.join("outputs.json"));
        assert_ne!(snapshot_stamp(&root), Some((0, 0)));
        fs::remove_dir_all(&root).ok();
    }
}
