//! Installed desktop sessions (XDG .desktop files) for the greeter selector.
//!
//! Scans `<XDG_DATA_DIRS>/wayland-sessions` and `<XDG_DATA_DIRS>/xsessions`
//! (default /usr/local/share:/usr/share), parses Name/Exec/DesktopNames and
//! builds the command + environment that greetd's start_session needs.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    Wayland,
    X11,
}

impl SessionType {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionType::Wayland => "wayland",
            SessionType::X11 => "x11",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Desktop file stem, e.g. "niri" or "gnome".
    pub id: String,
    /// Localized display name, e.g. "Niri" or "GNOME".
    pub name: String,
    /// Exec line split into argv tokens (field codes stripped).
    pub exec: Vec<String>,
    /// DesktopNames= entries (XDG_CURRENT_DESKTOP value when joined by ':').
    pub desktop_names: Vec<String>,
    pub session_type: SessionType,
}

impl Session {
    /// Environment variables a display manager exports for this session
    /// (GDM sets the same ones; greetd does not).
    pub fn start_env(&self) -> Vec<String> {
        let current = if self.desktop_names.is_empty() {
            self.id.clone()
        } else {
            self.desktop_names.join(":")
        };
        vec![
            format!("XDG_SESSION_TYPE={}", self.session_type.as_str()),
            format!("XDG_SESSION_DESKTOP={}", self.id),
            format!("XDG_CURRENT_DESKTOP={current}"),
            format!("DESKTOP_SESSION={}", self.id),
        ]
    }

    /// Match a configured value such as "niri", "niri-session" or
    /// "/usr/bin/gnome-session".
    pub fn matches(&self, configured: &str) -> bool {
        let c = configured.trim();
        !c.is_empty()
            && (self.id == c
                || self.exec.first().map(String::as_str) == Some(c)
                || self.exec.join(" ") == c)
    }
}

fn preferred_locale() -> String {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = env::var(key) {
            let base = value.split(['.', '@']).next().unwrap_or("");
            if !base.is_empty() && base != "C" && base != "POSIX" {
                return base.to_string();
            }
        }
    }
    String::new()
}

fn localized_name(entries: &HashMap<String, String>, locale: &str) -> Option<String> {
    if !locale.is_empty() {
        if let Some(v) = entries.get(&format!("Name[{locale}]")) {
            return Some(v.clone());
        }
        if let Some((lang, _)) = locale.split_once('_') {
            if let Some(v) = entries.get(&format!("Name[{lang}]")) {
                return Some(v.clone());
            }
        }
    }
    entries.get("Name").cloned()
}

/// Strip desktop-entry field codes (%f, %U, %i, ...) from one argument.
/// Returns None when the argument was only a field code and should vanish.
fn expand_field_codes(arg: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = arg.chars().peekable();
    let mut had_code = false;
    while let Some(c) = it.next() {
        if c == '%' {
            match it.next() {
                Some('%') => out.push('%'),
                Some(
                    'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm',
                ) => {
                    had_code = true;
                }
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    if out.is_empty() && had_code {
        None
    } else {
        Some(out)
    }
}

/// Split an Exec= value like a POSIX shell would (quotes and backslashes).
pub fn parse_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = exec.chars().peekable();
    let push = |cur: &mut String, has: &mut bool, out: &mut Vec<String>| {
        if *has {
            if let Some(token) = expand_field_codes(cur) {
                out.push(token);
            }
            cur.clear();
            *has = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => push(&mut cur, &mut has, &mut out),
            '\'' => {
                has = true;
                for c2 in chars.by_ref() {
                    if c2 == '\'' {
                        break;
                    }
                    cur.push(c2);
                }
            }
            '"' => {
                has = true;
                while let Some(c2) = chars.next() {
                    match c2 {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                cur.push(n);
                            }
                        }
                        _ => cur.push(c2),
                    }
                }
            }
            '\\' => {
                has = true;
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            _ => {
                has = true;
                cur.push(c);
            }
        }
    }
    push(&mut cur, &mut has, &mut out);
    out
}

fn executable_in_path(name: &str) -> bool {
    let is_exec = |p: &Path| {
        fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    if name.contains('/') {
        return is_exec(Path::new(name));
    }
    env::var_os("PATH")
        .map(|paths| env::split_paths(&paths).any(|dir| is_exec(&dir.join(name))))
        .unwrap_or(false)
}

fn parse_desktop_localized(
    text: &str,
    id: &str,
    session_type: SessionType,
    locale: &str,
) -> Option<Session> {
    let mut in_entry = false;
    let mut entries: HashMap<String, String> = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            entries.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    if entries
        .get("Hidden")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        || entries
            .get("NoDisplay")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return None;
    }
    if let Some(t) = entries.get("Type") {
        if t != "Application" {
            return None;
        }
    }
    if let Some(try_exec) = entries.get("TryExec").filter(|s| !s.is_empty()) {
        if !executable_in_path(try_exec) {
            return None;
        }
    }
    let exec = parse_exec(entries.get("Exec")?);
    if exec.is_empty() {
        return None;
    }
    let name = localized_name(&entries, locale)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.to_string());
    let desktop_names = entries
        .get("DesktopNames")
        .map(|v| {
            // Desktop Entry spec uses ';' as separator (e.g. "ubuntu;GNOME;"),
            // while XDG_CURRENT_DESKTOP uses ':'. Accept both.
            v.split([':', ';'])
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(Session {
        id: id.to_string(),
        name,
        exec,
        desktop_names,
        session_type,
    })
}

/// Parse a session .desktop file (using the current locale for Name[...]).
pub fn parse_desktop(text: &str, id: &str, session_type: SessionType) -> Option<Session> {
    parse_desktop_localized(text, id, session_type, &preferred_locale())
}

/// Scan the given XDG data directories. Earlier directories override later
/// ones for the same session id; hidden overrides also hide system entries.
pub fn scan_sessions_in(data_dirs: &[PathBuf]) -> Vec<Session> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for dir in data_dirs {
        for (sub, kind) in [
            ("wayland-sessions", SessionType::Wayland),
            ("xsessions", SessionType::X11),
        ] {
            let Ok(rd) = fs::read_dir(dir.join(sub)) else {
                continue;
            };
            let mut files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("desktop"))
                })
                .collect();
            files.sort();
            for file in files {
                let Some(id) = file.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !seen.insert(id.to_string()) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&file) else {
                    continue;
                };
                if let Some(session) = parse_desktop(&text, id, kind) {
                    out.push(session);
                }
            }
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

fn data_dirs() -> Vec<PathBuf> {
    env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| {
            v.split(':')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        })
}

/// All installed desktop sessions (Wayland and X11), sorted by display name.
pub fn discover_sessions() -> Vec<Session> {
    scan_sessions_in(&data_dirs())
}

fn prefer_niri(sessions: &[Session]) -> usize {
    sessions
        .iter()
        .position(|s| s.id == "niri" || s.exec.first().map(String::as_str) == Some("niri-session"))
        .unwrap_or(0)
}

/// Pick the initially selected session: last remembered choice, then the
/// configured session (id or command), then Niri, then the first one.
pub fn choose_initial(sessions: &[Session], configured: &str, last: Option<&str>) -> usize {
    if sessions.is_empty() {
        return 0;
    }
    if let Some(last) = last.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(i) = sessions.iter().position(|s| s.id == last) {
            return i;
        }
    }
    if let Some(i) = sessions.iter().position(|s| s.matches(configured)) {
        return i;
    }
    prefer_niri(sessions)
}

/// Where the last chosen session id is stored for the greeter account.
pub fn last_session_path() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(
            PathBuf::from(xdg)
                .join("happy-shell")
                .join("greeter-session"),
        );
    }
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".local/state/happy-shell/greeter-session"))
}

pub fn read_last_session_from(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let id = text.lines().next()?.trim().to_string();
    if id.is_empty() || id.len() > 128 {
        None
    } else {
        Some(id)
    }
}

pub fn write_last_session_to(path: &Path, id: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format!("{id}\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "happy-shell-sessions-{}-{}-{}",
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

    const NIRI: &str = "[Desktop Entry]\nName=Niri\nComment=A scrollable-tiling Wayland compositor\nExec=niri-session\nType=Application\nDesktopNames=niri\n";
    const GNOME: &str = "[Desktop Entry]\nName=GNOME\nName[es]=Escritorio GNOME\nExec=/usr/bin/gnome-session\nTryExec=/bin/sh\nType=Application\nDesktopNames=GNOME\n";

    #[test]
    fn parses_niri_and_gnome_sessions_and_their_env() {
        let niri = parse_desktop_localized(NIRI, "niri", SessionType::Wayland, "").unwrap();
        assert_eq!(niri.name, "Niri");
        assert_eq!(niri.exec, vec!["niri-session"]);
        assert_eq!(niri.desktop_names, vec!["niri"]);
        assert!(niri.matches("niri-session"));
        assert!(niri.matches("niri"));
        let env = niri.start_env();
        assert!(env.contains(&"XDG_SESSION_TYPE=wayland".to_string()));
        assert!(env.contains(&"XDG_SESSION_DESKTOP=niri".to_string()));
        assert!(env.contains(&"XDG_CURRENT_DESKTOP=niri".to_string()));

        let gnome = parse_desktop_localized(GNOME, "gnome", SessionType::Wayland, "es_MX").unwrap();
        assert_eq!(gnome.name, "Escritorio GNOME");
        assert_eq!(gnome.exec, vec!["/usr/bin/gnome-session"]);
        assert_eq!(gnome.desktop_names, vec!["GNOME"]);
        let env = gnome.start_env();
        assert!(env.contains(&"XDG_SESSION_TYPE=wayland".to_string()));
        assert!(env.contains(&"XDG_SESSION_DESKTOP=gnome".to_string()));
        assert!(env.contains(&"XDG_CURRENT_DESKTOP=GNOME".to_string()));
        assert!(env.contains(&"DESKTOP_SESSION=gnome".to_string()));
        // Unknown locale falls back to the plain Name.
        let en = parse_desktop_localized(GNOME, "gnome", SessionType::Wayland, "fr_FR").unwrap();
        assert_eq!(en.name, "GNOME");
        // DesktopNames may be ';'-separated (Ubuntu style) -> ':' in the env.
        let ubuntu = GNOME.replace("DesktopNames=GNOME", "DesktopNames=ubuntu;GNOME;");
        let u = parse_desktop_localized(&ubuntu, "ubuntu", SessionType::Wayland, "").unwrap();
        assert_eq!(u.desktop_names, vec!["ubuntu", "GNOME"]);
        assert!(
            u.start_env()
                .contains(&"XDG_CURRENT_DESKTOP=ubuntu:GNOME".to_string())
        );
    }

    #[test]
    fn exec_tokenizer_handles_quotes_and_field_codes() {
        assert_eq!(
            parse_exec("env \"FOO=bar baz\" /usr/bin/app %U --flag 'x y'"),
            vec!["env", "FOO=bar baz", "/usr/bin/app", "--flag", "x y"]
        );
        assert_eq!(parse_exec("app --file=%f"), vec!["app", "--file="]);
        assert_eq!(
            parse_exec("app \"a \\\"b\\\" c\""),
            vec!["app", "a \"b\" c"]
        );
        assert!(parse_exec("   ").is_empty());
    }

    #[test]
    fn skips_hidden_nodisplay_bad_tryexec_and_non_apps() {
        let hidden = format!("{NIRI}Hidden=true\n");
        assert!(parse_desktop_localized(&hidden, "niri", SessionType::Wayland, "").is_none());
        let nodisplay = format!("{NIRI}NoDisplay=true\n");
        assert!(parse_desktop_localized(&nodisplay, "niri", SessionType::Wayland, "").is_none());
        let badtry = format!("{NIRI}TryExec=/nonexistent/bin\n");
        assert!(parse_desktop_localized(&badtry, "niri", SessionType::Wayland, "").is_none());
        let link = "[Desktop Entry]\nName=X\nExec=x\nType=Link\n";
        assert!(parse_desktop_localized(link, "x", SessionType::Wayland, "").is_none());
        let noexec = "[Desktop Entry]\nName=X\nType=Application\n";
        assert!(parse_desktop_localized(noexec, "x", SessionType::Wayland, "").is_none());
    }

    #[test]
    fn scans_dirs_dedups_and_sorts_by_name() {
        let local = temp_dir("local");
        let system = temp_dir("system");
        fs::create_dir_all(local.join("wayland-sessions")).unwrap();
        fs::create_dir_all(system.join("wayland-sessions")).unwrap();
        fs::create_dir_all(system.join("xsessions")).unwrap();
        fs::write(system.join("wayland-sessions/niri.desktop"), NIRI).unwrap();
        fs::write(
            system.join("wayland-sessions/gnome.desktop"),
            GNOME.replace("Escritorio GNOME", "GNOME"),
        )
        .unwrap();
        fs::write(
            system.join("xsessions/legacy.desktop"),
            "[Desktop Entry]\nName=Legacy\nExec=legacy\nType=Application\n",
        )
        .unwrap();
        // Local override of niri with a different name wins; hidden override hides legacy.
        fs::write(
            local.join("wayland-sessions/niri.desktop"),
            NIRI.replace("Name=Niri", "Name=Niri Local"),
        )
        .unwrap();
        let hidden = "[Desktop Entry]\nName=Legacy\nExec=legacy\nHidden=true\n";
        fs::create_dir_all(local.join("xsessions")).unwrap();
        fs::write(local.join("xsessions/legacy.desktop"), hidden).unwrap();

        let list = scan_sessions_in(&[local.clone(), system.clone()]);
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["GNOME", "Niri Local"]);
        assert!(list[1].matches("niri-session"));

        fs::remove_dir_all(&local).ok();
        fs::remove_dir_all(&system).ok();
    }

    #[test]
    fn initial_choice_prefers_last_then_config_then_niri() {
        let gnome = parse_desktop_localized(GNOME, "gnome", SessionType::Wayland, "").unwrap();
        let niri = parse_desktop_localized(NIRI, "niri", SessionType::Wayland, "").unwrap();
        let sessions = vec![gnome, niri]; // sorted order: GNOME, Niri

        assert_eq!(choose_initial(&sessions, "niri-session", None), 1);
        assert_eq!(choose_initial(&sessions, "", None), 1);
        assert_eq!(choose_initial(&sessions, "does-not-exist", None), 1);
        assert_eq!(choose_initial(&sessions, "niri-session", Some("gnome")), 0);
        assert_eq!(choose_initial(&sessions, "gnome", Some("stale")), 0);
        assert_eq!(choose_initial(&sessions, "/usr/bin/gnome-session", None), 0);
        assert_eq!(choose_initial(&[], "niri-session", Some("gnome")), 0);
    }

    #[test]
    fn last_session_state_roundtrip() {
        let dir = temp_dir("state");
        let path = dir.join("nested/greeter-session");
        assert_eq!(read_last_session_from(&path), None);
        write_last_session_to(&path, "gnome");
        assert_eq!(read_last_session_from(&path).as_deref(), Some("gnome"));
        write_last_session_to(&path, "niri");
        assert_eq!(read_last_session_from(&path).as_deref(), Some("niri"));
        fs::write(&path, "  \n").unwrap();
        assert_eq!(read_last_session_from(&path), None);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn live_discovers_niri_and_gnome() {
        let list = discover_sessions();
        assert!(
            list.iter().any(|s| s.id == "niri"),
            "niri missing: {list:?}"
        );
        assert!(
            list.iter().any(|s| s.id == "gnome"),
            "gnome missing: {list:?}"
        );
        let gnome = list.iter().find(|s| s.id == "gnome").unwrap();
        assert_eq!(gnome.exec, vec!["/usr/bin/gnome-session"]);
        assert_eq!(gnome.desktop_names, vec!["GNOME"]);
    }
}
