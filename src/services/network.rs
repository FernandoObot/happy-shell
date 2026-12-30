use std::sync::mpsc::{RecvTimeoutError, Sender as RefreshSender, channel};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

use super::run;
use crate::state::{NetworkKind, NetworkState, Update};

const INTERVAL: Duration = Duration::from_secs(15);

/// Poll NetworkManager via nmcli. Returns a handle that forces an immediate refresh.
pub fn spawn(tx: Sender<Update>) -> RefreshSender<()> {
    let (refresh_tx, refresh_rx) = channel::<()>();
    let _ = thread::Builder::new()
        .name("network".into())
        .spawn(move || {
            loop {
                if tx.send(Update::Network(query())).is_err() {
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

fn query() -> NetworkState {
    let Some(out) = run(
        "nmcli",
        &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device"],
    ) else {
        return NetworkState::default();
    };
    let mut wifi: Option<String> = None;
    let mut ethernet: Option<String> = None;
    for line in out.lines() {
        let mut parts = line.splitn(4, ':');
        let device = parts.next().unwrap_or("");
        let ty = parts.next().unwrap_or("");
        let state = parts.next().unwrap_or("");
        let conn = parts.next().unwrap_or("");
        if state != "connected" {
            continue;
        }
        let name = conn.replace("\\:", ":");
        if ty == "wifi" && !device.starts_with("p2p-") && wifi.is_none() {
            wifi = Some(name);
        } else if ty == "ethernet" && ethernet.is_none() {
            ethernet = Some(name);
        }
    }
    if let Some(name) = wifi {
        NetworkState {
            kind: NetworkKind::Wifi,
            name: Some(name),
        }
    } else if let Some(name) = ethernet {
        NetworkState {
            kind: NetworkKind::Ethernet,
            name: Some(name),
        }
    } else {
        NetworkState::default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_wifi_over_ignored_interfaces() {
        let out = "wlo1:wifi:connected:INFINITUM62AF\ntailscale0:tun:connected (externally):tailscale0\nlo:loopback:connected (externally):lo\np2p-dev-wlo1:wifi-p2p:disconnected:\neno1:ethernet:unavailable:\n";
        let mut wifi = None;
        for line in out.lines() {
            let mut parts = line.splitn(4, ':');
            let device = parts.next().unwrap_or("");
            let ty = parts.next().unwrap_or("");
            let state = parts.next().unwrap_or("");
            let conn = parts.next().unwrap_or("");
            if state == "connected" && ty == "wifi" && !device.starts_with("p2p-") {
                wifi = Some(conn.to_string());
            }
        }
        assert_eq!(wifi.as_deref(), Some("INFINITUM62AF"));
    }
}
