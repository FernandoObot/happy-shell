use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

use super::run;
use crate::state::{AudioState, Update};

/// Event-driven audio state: `pactl subscribe` runs as a tiny helper process
/// and each event triggers one query of the default sink/source.
pub fn spawn(tx: Sender<Update>) {
    let _ = thread::Builder::new().name("audio".into()).spawn(move || {
        loop {
            match Command::new("pactl")
                .arg("subscribe")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    if let Some(state) = query() {
                        if tx.send(Update::Audio(state)).is_err() {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                    }
                    if let Some(stdout) = child.stdout.take() {
                        for line in BufReader::new(stdout).lines() {
                            let Ok(line) = line else {
                                break;
                            };
                            // Our own pactl queries connect as clients and would
                            // otherwise trigger an endless query loop.
                            if line.contains(" on client ") {
                                continue;
                            }
                            // Small debounce so bursts of events collapse a bit.
                            thread::sleep(Duration::from_millis(20));
                            if let Some(state) = query() {
                                if tx.send(Update::Audio(state)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Err(_) => {}
            }
            // pactl missing or pipewire-pulse restarted: retry.
            thread::sleep(Duration::from_secs(2));
        }
    });
}

fn query() -> Option<AudioState> {
    let sink = run("pactl", &["get-sink-volume", "@DEFAULT_SINK@"])?;
    let sink_muted = run("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])
        .map(|s| s.contains("yes"))
        .unwrap_or(false);
    let source_muted = run("pactl", &["get-source-mute", "@DEFAULT_SOURCE@"])
        .map(|s| s.contains("yes"))
        .unwrap_or(false);
    let sink_volume = parse_percent(&sink)?;
    Some(AudioState {
        sink_volume,
        sink_muted,
        source_muted,
    })
}

/// Extract the first "NN%" from e.g.
/// `Volume: front-left: 39320 /  60% / -13.31 dB, front-right: ...`
fn parse_percent(text: &str) -> Option<u8> {
    let idx = text.find('%')?;
    let digits: String = text[..idx]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok().map(|v| v.min(255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pactl_volume() {
        let s = "Volume: front-left: 39320 /  60% / -13.31 dB,   front-right: 39320 /  60% / -13.31 dB\n        balance 0.00\n";
        assert_eq!(parse_percent(s), Some(60));
        assert_eq!(
            parse_percent("Volume: front-left: 65536 / 100% / 0.00 dB"),
            Some(100)
        );
        assert_eq!(
            parse_percent("Volume: front-left: 0 /   0% / -inf dB"),
            Some(0)
        );
        assert_eq!(parse_percent("no percent here"), None);
    }
}
