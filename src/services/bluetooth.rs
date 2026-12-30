use std::sync::mpsc::{RecvTimeoutError, Sender as RefreshSender, channel};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

use super::run;
use crate::state::{BluetoothState, Update};

const INTERVAL: Duration = Duration::from_secs(10);

/// Poll bluetoothctl (about 10 ms per call). Returns a refresh handle.
pub fn spawn(tx: Sender<Update>) -> RefreshSender<()> {
    let (refresh_tx, refresh_rx) = channel::<()>();
    let _ = thread::Builder::new()
        .name("bluetooth".into())
        .spawn(move || {
            loop {
                if tx.send(Update::Bluetooth(query())).is_err() {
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

fn query() -> BluetoothState {
    let Some(show) = run("bluetoothctl", &["show"]) else {
        return BluetoothState::default();
    };
    let powered = show.lines().any(|l| l.trim() == "Powered: yes");
    let connected = if powered {
        run("bluetoothctl", &["devices", "Connected"])
            .map(|out| out.lines().filter_map(parse_device).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    BluetoothState { powered, connected }
}

/// Parse a "Device AA:BB:CC:DD:EE:FF Some Alias" line into the alias.
fn parse_device(line: &str) -> Option<String> {
    let mut it = line.split_whitespace();
    if it.next()? != "Device" {
        return None;
    }
    let _mac = it.next()?;
    let alias = it.collect::<Vec<_>>().join(" ");
    if alias.is_empty() { None } else { Some(alias) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_alias() {
        assert_eq!(
            parse_device("Device C7:79:23:25:26:3B K68 BT5.0").as_deref(),
            Some("K68 BT5.0")
        );
        assert_eq!(parse_device("Device AA:BB:CC:DD:EE:FF"), None);
        assert_eq!(parse_device("garbage"), None);
    }
}
