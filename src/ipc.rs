use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

/// Path of the control socket used by `happy-shell launcher|power|calendar|network|close`.
pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(dir).join("happy-shell.sock")
    } else {
        let user = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
        PathBuf::from(format!("/tmp/happy-shell-{user}.sock"))
    }
}

/// Listen for control commands from other `happy-shell` invocations.
pub fn spawn_server(tx: Sender<String>) {
    let path = socket_path();
    // A stale socket from a previous crash would make bind fail.
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(err) => {
            eprintln!(
                "happy-shell: cannot bind ipc socket {}: {err}",
                path.display()
            );
            return;
        }
    };
    let _ = thread::Builder::new().name("ipc".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let cmd = line.trim();
                if cmd.is_empty() {
                    continue;
                }
                if tx.send(cmd.to_string()).is_err() {
                    return;
                }
            }
        }
    });
}

/// Send a control command to the running instance (retries briefly while it starts).
pub fn send(command: &str) -> bool {
    let path = socket_path();
    for attempt in 0..20 {
        if let Ok(mut stream) = UnixStream::connect(&path) {
            if writeln!(stream, "{command}").is_ok() && stream.flush().is_ok() {
                return true;
            }
        }
        if attempt < 19 {
            thread::sleep(Duration::from_millis(50));
        }
    }
    false
}
