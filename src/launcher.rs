use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One launchable application parsed from a .desktop file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Desktop file id (file name without .desktop).
    pub id: String,
    pub name: String,
    pub exec: Vec<String>,
    pub terminal: bool,
    /// Icon= value: theme icon name or absolute path.
    pub icon: Option<String>,
}

/// Load all applications from the XDG application directories (plus Flatpak/Snap).
pub fn load_apps() -> Vec<AppEntry> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(xdg) = env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("applications"));
    } else if let Some(home) = &home {
        dirs.push(home.join(".local/share/applications"));
    }
    if let Some(data_dirs) = env::var_os("XDG_DATA_DIRS") {
        for dir in env::split_paths(&data_dirs) {
            dirs.push(dir.join("applications"));
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/share/applications"));
        dirs.push(PathBuf::from("/usr/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if let Some(home) = &home {
        dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));

    let mut seen: HashSet<String> = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let id = file_name.trim_end_matches(".desktop").to_string();
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if let Some(app) = parse_desktop(&text, &id) {
                    apps.push(app);
                }
            }
        }
    }
    sort_apps(&mut apps);
    apps
}

fn sort_apps(apps: &mut [AppEntry]) {
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Parse the [Desktop Entry] group of a .desktop file.
pub fn parse_desktop(text: &str, id: &str) -> Option<AppEntry> {
    let mut in_main = false;
    let mut started = false;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut terminal = false;
    let mut is_app = false;
    let mut hidden = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if started {
                break;
            }
            in_main = line == "[Desktop Entry]";
            started = true;
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Type" => is_app = value == "Application",
            "Name" if name.is_none() => name = Some(value.to_string()),
            "Name[es]" => name = Some(value.to_string()),
            "Exec" => exec_raw = Some(value.to_string()),
            "Icon" if icon.is_none() => icon = Some(value.to_string()),
            "Terminal" => terminal = value.eq_ignore_ascii_case("true"),
            "NoDisplay" | "Hidden" if value.eq_ignore_ascii_case("true") => hidden = true,
            _ => {}
        }
    }
    if !is_app || hidden {
        return None;
    }
    let name = name.filter(|n| !n.is_empty())?;
    let exec = parse_exec(&exec_raw?);
    if exec.is_empty() {
        return None;
    }
    Some(AppEntry {
        id: id.to_string(),
        name,
        exec,
        terminal,
        icon,
    })
}

/// Split an Exec line into arguments, handling quotes and dropping field codes
/// (%f, %U, %i, %c ...).
pub fn parse_exec(exec: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                        in_token = true;
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                _ => {
                    cur.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
        .into_iter()
        .filter_map(|token| {
            let cleaned = strip_field_codes(&token);
            (!cleaned.is_empty()).then_some(cleaned)
        })
        .collect()
}

fn is_field_code(kind: char) -> bool {
    matches!(
        kind,
        'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm'
    )
}

fn strip_field_codes(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                Some(k) if is_field_code(k) => {
                    chars.next();
                }
                _ => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Filter apps by a whitespace-separated query (all tokens must match),
/// ranking name-prefix hits first.
pub fn filter<'a>(apps: &'a [AppEntry], query: &str) -> Vec<&'a AppEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return apps.iter().collect();
    }
    let tokens: Vec<&str> = q.split_whitespace().collect();
    let mut scored: Vec<(u8, &AppEntry)> = apps
        .iter()
        .filter_map(|app| {
            let name = app.name.to_lowercase();
            if !tokens.iter().all(|t| name.contains(t)) {
                return None;
            }
            let rank = if name.starts_with(&q) {
                0
            } else if tokens.len() == 1
                && name
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word.starts_with(tokens[0]))
            {
                1
            } else {
                2
            };
            Some((rank, app))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            a.1.name
                .to_lowercase()
                .cmp(&b.1.name.to_lowercase())
                .then_with(|| a.1.id.cmp(&b.1.id))
        })
    });
    scored.into_iter().map(|(_, app)| app).collect()
}

/// Spawn an application detached from the shell.
pub fn launch(app: &AppEntry, terminal: &str) -> bool {
    let mut cmd;
    if app.terminal {
        let words: Vec<&str> = terminal.split_whitespace().collect();
        if words.is_empty() {
            cmd = Command::new("kitty");
            cmd.arg("-e");
        } else {
            cmd = Command::new(words[0]);
            cmd.args(&words[1..]);
        }
        cmd.args(&app.exec);
    } else {
        cmd = Command::new(&app.exec[0]);
        cmd.args(&app.exec[1..]);
    }
    if let Some(home) = env::var_os("HOME") {
        cmd.current_dir(home);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(_) => true,
        Err(err) => {
            eprintln!("happy-shell: failed to launch {}: {err}", app.name);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exec_with_quotes_and_field_codes() {
        assert_eq!(
            parse_exec("sh -c '/usr/games/2048;echo;echo PRESS ENTER TO EXIT;read line'"),
            vec![
                "sh",
                "-c",
                "/usr/games/2048;echo;echo PRESS ENTER TO EXIT;read line"
            ]
        );
        assert_eq!(parse_exec("firefox %u"), vec!["firefox"]);
        assert_eq!(
            parse_exec("code --new-window %F"),
            vec!["code", "--new-window"]
        );
        assert_eq!(
            parse_exec("app --file=%f --title=\"a b\" %%"),
            vec!["app", "--file=", "--title=a b", "%"]
        );
    }

    #[test]
    fn parses_desktop_entries() {
        let text = "[Desktop Entry]\nType=Application\nName=Firefox\nName[es]=Navegador\nExec=firefox %u\nTerminal=false\n";
        let app = parse_desktop(text, "firefox").unwrap();
        assert_eq!(app.name, "Navegador");
        assert_eq!(app.exec, vec!["firefox"]);
        assert!(!app.terminal);

        let hidden = "[Desktop Entry]\nType=Application\nName=X\nExec=x\nNoDisplay=true\n";
        assert!(parse_desktop(hidden, "x").is_none());

        let link = "[Desktop Entry]\nType=Link\nName=X\nURL=http://x\n";
        assert!(parse_desktop(link, "x").is_none());

        // Actions groups after [Desktop Entry] must be ignored.
        let with_actions = "[Desktop Entry]\nType=Application\nName=Steam\nExec=steam\n\n[Desktop Action BigPicture]\nName=Big Picture\nExec=steam --big-picture\n";
        let app = parse_desktop(with_actions, "steam").unwrap();
        assert_eq!(app.name, "Steam");
        assert_eq!(app.exec, vec!["steam"]);
    }

    #[test]
    fn filters_and_ranks_apps() {
        let apps = vec![
            AppEntry {
                id: "htop".into(),
                name: "Htop".into(),
                exec: vec!["htop".into()],
                terminal: true,
                icon: None,
            },
            AppEntry {
                id: "code".into(),
                name: "Visual Studio Code".into(),
                exec: vec!["code".into()],
                terminal: false,
                icon: None,
            },
            AppEntry {
                id: "firefox".into(),
                name: "Firefox".into(),
                exec: vec!["firefox".into()],
                terminal: false,
                icon: None,
            },
        ];
        let names: Vec<&str> = filter(&apps, "co")
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(names, vec!["Visual Studio Code"]);
        let names: Vec<&str> = filter(&apps, "s").iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Visual Studio Code"]);
        let names: Vec<&str> = filter(&apps, "top")
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(names, vec!["Htop"]);
        let names: Vec<&str> = filter(&apps, "fire")
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(names, vec!["Firefox"]);
        assert_eq!(filter(&apps, "zzz").len(), 0);
        assert_eq!(filter(&apps, "").len(), 3);
    }
}
