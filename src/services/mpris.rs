use std::sync::mpsc::{RecvTimeoutError, Sender as RefreshSender, channel};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

use super::run;
use crate::state::{MprisState, PlaybackStatus, Update};

const INTERVAL: Duration = Duration::from_secs(2);
const FORMAT: &str = "{{status}}\t{{title}}\t{{artist}}\t{{playerName}}";

/// Poll all MPRIS players through playerctl (~10 ms per call) and pick the
/// most relevant one: Playing > Paused > Stopped.
pub fn spawn(tx: Sender<Update>) -> RefreshSender<()> {
    let (refresh_tx, refresh_rx) = channel::<()>();
    let _ = thread::Builder::new().name("mpris".into()).spawn(move || {
        loop {
            if tx.send(Update::Mpris(query())).is_err() {
                return;
            }
            match refresh_rx.recv_timeout(INTERVAL) {
                Ok(()) => while refresh_rx.try_recv().is_ok() {},
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    refresh_tx
}

fn query() -> MprisState {
    let Some(out) = run("playerctl", &["-a", "metadata", "--format", FORMAT]) else {
        return MprisState::default();
    };
    let mut best: Option<(u8, MprisState)> = None;
    for line in out.lines() {
        let mut parts = line.splitn(4, '\t');
        let status = parts.next().unwrap_or("");
        let title = parts.next().unwrap_or("").to_string();
        let artist = parts.next().unwrap_or("").to_string();
        let player = parts.next().unwrap_or("").to_string();
        if title.is_empty() {
            continue;
        }
        let (status, rank) = match status {
            "Playing" => (PlaybackStatus::Playing, 3),
            "Paused" => (PlaybackStatus::Paused, 2),
            _ => (PlaybackStatus::Stopped, 1),
        };
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((
                rank,
                MprisState {
                    active: true,
                    status,
                    title,
                    artist,
                    player,
                },
            ));
        }
    }
    best.map(|(_, s)| s).unwrap_or_default()
}
