//! NetworkManager client over D-Bus (system bus).
//!
//! Provides the bar's network status (Wi-Fi / Ethernet / disconnected) and a
//! native Wi-Fi popup backend: list access points, scan, toggle Wi-Fi and
//! connect with or without a password. Replaces nm-applet and the old nmcli
//! polling subprocess with pure Rust (zbus).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender as CmdSender, channel};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;
use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy, Variant};

use crate::state::{NetworkKind, NetworkState, Update, WifiNetwork, WifiState};

const NM_NAME: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

const DEVICE_TYPE_WIFI: u32 = 2;
const ACTIVE_STATE_ACTIVATED: u32 = 2;
const POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Commands sent from the UI thread to the network worker.
#[derive(Debug, Clone)]
pub enum NetworkCommand {
    Refresh,
    WifiToggle,
    WifiScan,
    WifiConnect {
        ssid: String,
        password: Option<String>,
    },
}

/// Start the NetworkManager thread. Returns the command sender used by the UI.
pub fn spawn(tx: Sender<Update>) -> CmdSender<NetworkCommand> {
    let (cmd_tx, cmd_rx) = channel::<NetworkCommand>();
    let _ = thread::Builder::new()
        .name("network".into())
        .spawn(move || {
            loop {
                match run_thread(tx.clone(), &cmd_rx) {
                    Ok(false) => return, // UI channel closed
                    Ok(true) => {}
                    Err(err) => eprintln!("happy-shell: network: {err}"),
                }
                thread::sleep(Duration::from_secs(2));
            }
        });
    cmd_tx
}

async fn proxy<'a>(conn: &'a Connection, path: String, interface: &'a str) -> Option<Proxy<'a>> {
    ProxyBuilder::new(conn)
        .destination(NM_NAME.to_string())
        .path(path)
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()
}

async fn root_proxy<'a>(conn: &'a Connection) -> Option<Proxy<'a>> {
    proxy(conn, NM_PATH.to_string(), NM_IFACE).await
}

async fn find_wifi_device(conn: &Connection) -> Option<String> {
    let root = root_proxy(conn).await?;
    let devices: Vec<OwnedObjectPath> = root.get_property("Devices").await.ok()?;
    for dev in devices {
        let path = dev.to_string();
        let Some(p) = proxy(conn, path.clone(), DEVICE_IFACE).await else {
            continue;
        };
        if let Ok(kind) = p.get_property::<u32>("DeviceType").await {
            if kind == DEVICE_TYPE_WIFI {
                return Some(path);
            }
        }
    }
    None
}

async fn fetch_network(conn: &Connection) -> NetworkState {
    let Some(root) = root_proxy(conn).await else {
        return NetworkState::default();
    };
    let Ok(active) = root
        .get_property::<Vec<OwnedObjectPath>>("ActiveConnections")
        .await
    else {
        return NetworkState::default();
    };
    let mut wifi: Option<String> = None;
    let mut ethernet: Option<String> = None;
    for path in active {
        let Some(p) = proxy(conn, path.to_string(), ACTIVE_IFACE).await else {
            continue;
        };
        let ty: String = p.get_property("Type").await.unwrap_or_default();
        let state: u32 = p.get_property("State").await.unwrap_or(0);
        if state != ACTIVE_STATE_ACTIVATED {
            continue;
        }
        let id: String = p.get_property("Id").await.unwrap_or_default();
        // Ignore virtual / external connections (tun, loopback, VPN...).
        if (ty == "802-11-wireless" || ty == "802-3-ethernet") && id.is_empty() {
            continue;
        }
        if ty == "802-11-wireless" && wifi.is_none() {
            wifi = Some(id);
        } else if ty == "802-3-ethernet" && ethernet.is_none() {
            ethernet = Some(id);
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

/// One raw access point before deduplicating by SSID.
struct RawAp {
    ssid: String,
    strength: u8,
    secured: bool,
    connected: bool,
}

/// Merge access points with the same SSID (keep the strongest, mark it
/// connected if any BSSID is active), dropping hidden/empty SSIDs, then sort:
/// connected first, stronger signal first, then alphabetically.
fn merge_networks(raw: Vec<RawAp>) -> Vec<WifiNetwork> {
    let mut map: HashMap<String, WifiNetwork> = HashMap::new();
    for ap in raw {
        let ssid = ap.ssid.trim().to_string();
        if ssid.is_empty() {
            continue;
        }
        let strength = ap.strength.min(100);
        match map.get_mut(&ssid) {
            None => {
                map.insert(
                    ssid.clone(),
                    WifiNetwork {
                        ssid,
                        strength,
                        secured: ap.secured,
                        connected: ap.connected,
                        known: false,
                    },
                );
            }
            Some(old) => {
                old.connected |= ap.connected;
                if ap.connected && !old.connected || strength > old.strength {
                    old.strength = strength;
                    old.secured = ap.secured;
                }
            }
        }
    }
    let mut networks: Vec<WifiNetwork> = map.into_values().collect();
    networks.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.strength.cmp(&a.strength))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    networks
}

async fn settings_proxy<'a>(
    conn: &'a Connection,
    path: String,
    interface: &'a str,
) -> Option<Proxy<'a>> {
    ProxyBuilder::new(conn)
        .destination(NM_NAME.to_string())
        .path(path)
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()
}

/// SSID of a saved wireless profile (if the connection is Wi-Fi).
async fn profile_ssid(conn: &Connection, path: &str) -> Option<String> {
    let p = settings_proxy(conn, path.to_string(), SETTINGS_CONN_IFACE).await?;
    let reply = p.call_method("GetSettings", &()).await.ok()?;
    let settings: HashMap<String, HashMap<String, OwnedVariant>> =
        reply.body().deserialize().ok()?;
    let ssid = settings.get("802-11-wireless")?.get("ssid")?;
    let bytes = Vec::<u8>::try_from(ssid.try_clone().ok()?).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

async fn saved_profiles(conn: &Connection) -> Vec<(String, String)> {
    let Some(settings) = settings_proxy(
        conn,
        "/org/freedesktop/NetworkManager/Settings".to_string(),
        SETTINGS_IFACE,
    )
    .await
    else {
        return Vec::new();
    };
    let Ok(reply) = settings.call_method("ListConnections", &()).await else {
        return Vec::new();
    };
    let paths: Vec<OwnedObjectPath> = reply.body().deserialize().unwrap_or_default();
    let mut out = Vec::new();
    for path in paths {
        let path = path.to_string();
        if let Some(ssid) = profile_ssid(conn, &path).await {
            out.push((ssid, path));
        }
    }
    out
}

async fn fetch_wifi(conn: &Connection) -> WifiState {
    let Some(root) = root_proxy(conn).await else {
        return WifiState::default();
    };
    let enabled: bool = root.get_property("WirelessEnabled").await.unwrap_or(false);
    let Some(dev_path) = find_wifi_device(conn).await else {
        return WifiState {
            available: false,
            enabled,
            ..Default::default()
        };
    };
    if !enabled {
        return WifiState {
            available: true,
            enabled: false,
            ..Default::default()
        };
    }
    let Some(wdev) = proxy(conn, dev_path, WIRELESS_IFACE).await else {
        return WifiState {
            available: true,
            enabled,
            ..Default::default()
        };
    };
    let active_ap: Option<OwnedObjectPath> = wdev.get_property("ActiveAccessPoint").await.ok();
    let active_ssid = match fetch_network(conn).await {
        NetworkState {
            kind: NetworkKind::Wifi,
            name: Some(name),
        } => Some(name),
        _ => None,
    };
    let aps: Vec<OwnedObjectPath> = match wdev
        .get_property::<Vec<OwnedObjectPath>>("AccessPoints")
        .await
    {
        Ok(v) if !v.is_empty() => v,
        _ => wdev
            .call_method("GetAllAccessPoints", &())
            .await
            .ok()
            .and_then(|r| r.body().deserialize::<Vec<OwnedObjectPath>>().ok())
            .unwrap_or_default(),
    };
    let mut raw = Vec::with_capacity(aps.len());
    for ap in aps {
        let path = ap.to_string();
        let Some(p) = proxy(conn, path.clone(), AP_IFACE).await else {
            continue;
        };
        let ssid_bytes: Vec<u8> = p.get_property("Ssid").await.unwrap_or_default();
        if ssid_bytes.is_empty() {
            continue;
        }
        let ssid = String::from_utf8_lossy(&ssid_bytes).into_owned();
        let strength: u8 = p.get_property("Strength").await.unwrap_or(0);
        let flags: u32 = p.get_property("Flags").await.unwrap_or(0);
        let wpa: u32 = p.get_property("WpaFlags").await.unwrap_or(0);
        let rsn: u32 = p.get_property("RsnFlags").await.unwrap_or(0);
        let secured = (flags & 0x1) != 0 || wpa != 0 || rsn != 0;
        let connected = active_ap.as_ref().is_some_and(|a| a.to_string() == path)
            || active_ssid.as_deref() == Some(ssid.as_str());
        raw.push(RawAp {
            ssid,
            strength,
            secured,
            connected,
        });
    }
    let known: HashSet<String> = saved_profiles(conn)
        .await
        .into_iter()
        .map(|(ssid, _)| ssid)
        .collect();
    let mut networks = merge_networks(raw);
    for net in &mut networks {
        net.known = known.contains(&net.ssid);
    }
    WifiState {
        available: true,
        enabled: true,
        networks,
        error: None,
        connecting: None,
    }
}

async fn set_wifi_enabled(conn: &Connection, enabled: bool) -> Result<(), String> {
    let root = root_proxy(conn)
        .await
        .ok_or_else(|| "NetworkManager no disponible".to_string())?;
    root.set_property("WirelessEnabled", enabled)
        .await
        .map_err(|e| e.to_string())
}

async fn toggle_wifi(conn: &Connection) -> Result<(), String> {
    let root = root_proxy(conn)
        .await
        .ok_or_else(|| "NetworkManager no disponible".to_string())?;
    let current: bool = root.get_property("WirelessEnabled").await.unwrap_or(false);
    drop(root);
    set_wifi_enabled(conn, !current).await
}

async fn request_scan(conn: &Connection) -> Result<(), String> {
    let dev = find_wifi_device(conn)
        .await
        .ok_or_else(|| "No se encontró adaptador Wi-Fi".to_string())?;
    let wdev = proxy(conn, dev, WIRELESS_IFACE)
        .await
        .ok_or_else(|| "No se pudo acceder al adaptador Wi-Fi".to_string())?;
    let options: HashMap<String, Variant<'static>> = HashMap::new();
    wdev.call_method("RequestScan", &(options,))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn find_ap(conn: &Connection, ssid: &str) -> Option<String> {
    let dev = find_wifi_device(conn).await?;
    let wdev = proxy(conn, dev, WIRELESS_IFACE).await?;
    let aps: Vec<OwnedObjectPath> = wdev.get_property("AccessPoints").await.ok()?;
    let mut best: Option<(u8, String)> = None;
    for ap in aps {
        let path = ap.to_string();
        let Some(p) = proxy(conn, path.clone(), AP_IFACE).await else {
            continue;
        };
        let bytes: Vec<u8> = p.get_property("Ssid").await.unwrap_or_default();
        if bytes != ssid.as_bytes() {
            continue;
        }
        let strength: u8 = p.get_property("Strength").await.unwrap_or(0);
        if best.as_ref().is_none_or(|(s, _)| strength > *s) {
            best = Some((strength, path));
        }
    }
    best.map(|(_, path)| path)
}

async fn connect_wifi(conn: &Connection, ssid: &str, password: Option<&str>) -> Result<(), String> {
    if ssid.is_empty() {
        return Err("SSID vacío".to_string());
    }
    let dev = find_wifi_device(conn)
        .await
        .ok_or_else(|| "No se encontró adaptador Wi-Fi".to_string())?;
    let ap = find_ap(conn, ssid)
        .await
        .ok_or_else(|| "La red ya no está disponible".to_string())?;
    let dev_obj = OwnedObjectPath::try_from(dev.clone()).map_err(|e| e.to_string())?;
    let ap_obj = OwnedObjectPath::try_from(ap.clone()).map_err(|e| e.to_string())?;

    // Reuse a saved profile when no password was entered (keeps the stored
    // secret instead of overwriting the connection with an open one).
    if password.is_none() {
        if let Some((_, profile)) = saved_profiles(conn)
            .await
            .into_iter()
            .find(|(s, _)| s == ssid)
        {
            let profile_obj = OwnedObjectPath::try_from(profile).map_err(|e| e.to_string())?;
            let root = root_proxy(conn)
                .await
                .ok_or_else(|| "NetworkManager no disponible".to_string())?;
            root.call_method(
                "ActivateConnection",
                &(profile_obj, dev_obj.clone(), ap_obj.clone()),
            )
            .await
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
    }

    let mut connection: HashMap<String, Variant<'static>> = HashMap::new();
    connection.insert("id".to_string(), Variant::from(ssid.to_string()));
    connection.insert(
        "type".to_string(),
        Variant::from("802-11-wireless".to_string()),
    );
    let mut wireless: HashMap<String, Variant<'static>> = HashMap::new();
    wireless.insert("ssid".to_string(), Variant::from(ssid.as_bytes().to_vec()));
    wireless.insert(
        "mode".to_string(),
        Variant::from("infrastructure".to_string()),
    );
    let mut settings: HashMap<String, HashMap<String, Variant<'static>>> = HashMap::new();
    settings.insert("connection".to_string(), connection);
    settings.insert("802-11-wireless".to_string(), wireless);
    if let Some(pw) = password {
        if pw.is_empty() {
            return Err("Introduce la contraseña".to_string());
        }
        let mut security: HashMap<String, Variant<'static>> = HashMap::new();
        security.insert("key-mgmt".to_string(), Variant::from("wpa-psk".to_string()));
        security.insert("psk".to_string(), Variant::from(pw.to_string()));
        settings.insert("802-11-wireless-security".to_string(), security);
    }

    let root = root_proxy(conn)
        .await
        .ok_or_else(|| "NetworkManager no disponible".to_string())?;
    let _reply = root
        .call_method("AddAndActivateConnection", &(settings, dev_obj, ap_obj))
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn send_network(tx: &Sender<Update>, state: NetworkState, last: &mut Option<NetworkState>) -> bool {
    if last.as_ref() == Some(&state) {
        return true;
    }
    if tx.send(Update::Network(state.clone())).is_err() {
        return false;
    }
    *last = Some(state);
    true
}

fn send_wifi(tx: &Sender<Update>, state: WifiState, last: &mut Option<WifiState>) -> bool {
    if last.as_ref() == Some(&state) {
        return true;
    }
    if tx.send(Update::Wifi(state.clone())).is_err() {
        return false;
    }
    *last = Some(state);
    true
}

async fn refresh_all(
    conn: &Connection,
    tx: &Sender<Update>,
    last_network: &mut Option<NetworkState>,
    last_wifi: &mut Option<WifiState>,
) -> bool {
    let net = fetch_network(conn).await;
    if !send_network(tx, net, last_network) {
        return false;
    }
    let wifi = fetch_wifi(conn).await;
    send_wifi(tx, wifi, last_wifi)
}

fn run_thread(tx: Sender<Update>, cmd_rx: &Receiver<NetworkCommand>) -> zbus::Result<bool> {
    let conn = zbus::block_on(async {
        zbus::connection::Builder::system()
            .method_timeout(Duration::from_millis(1500))
            .build()
            .await
    })?;
    let mut last_network: Option<NetworkState> = None;
    let mut last_wifi: Option<WifiState> = None;

    if !zbus::block_on(refresh_all(&conn, &tx, &mut last_network, &mut last_wifi)) {
        return Ok(false);
    }

    loop {
        let cmd = match cmd_rx.recv_timeout(POLL_INTERVAL) {
            Ok(cmd) => cmd,
            Err(RecvTimeoutError::Timeout) => {
                if !zbus::block_on(refresh_all(&conn, &tx, &mut last_network, &mut last_wifi)) {
                    return Ok(false);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(false),
        };
        match cmd {
            NetworkCommand::Refresh => {
                if !zbus::block_on(refresh_all(&conn, &tx, &mut last_network, &mut last_wifi)) {
                    return Ok(false);
                }
            }
            NetworkCommand::WifiToggle => {
                let res = zbus::block_on(toggle_wifi(&conn));
                thread::sleep(Duration::from_millis(600));
                if let Err(err) = res {
                    let mut w = zbus::block_on(fetch_wifi(&conn));
                    w.error = Some(format!("Wi-Fi: {err}"));
                    if !send_wifi(&tx, w, &mut last_wifi) {
                        return Ok(false);
                    }
                    let net = zbus::block_on(fetch_network(&conn));
                    if !send_network(&tx, net, &mut last_network) {
                        return Ok(false);
                    }
                } else if !zbus::block_on(refresh_all(
                    &conn,
                    &tx,
                    &mut last_network,
                    &mut last_wifi,
                )) {
                    return Ok(false);
                }
            }
            NetworkCommand::WifiScan => {
                let res = zbus::block_on(request_scan(&conn));
                if res.is_ok() {
                    thread::sleep(Duration::from_millis(1200));
                    if !zbus::block_on(refresh_all(&conn, &tx, &mut last_network, &mut last_wifi)) {
                        return Ok(false);
                    }
                } else {
                    let mut w = zbus::block_on(fetch_wifi(&conn));
                    w.error = Some(format!("No se pudo escanear: {}", res.unwrap_err()));
                    if !send_wifi(&tx, w, &mut last_wifi) {
                        return Ok(false);
                    }
                }
            }
            NetworkCommand::WifiConnect { ssid, password } => {
                let mut w = zbus::block_on(fetch_wifi(&conn));
                w.connecting = Some(ssid.clone());
                w.error = None;
                if !send_wifi(&tx, w, &mut last_wifi) {
                    return Ok(false);
                }
                let res = zbus::block_on(connect_wifi(&conn, &ssid, password.as_deref()));
                // Wait briefly for NetworkManager to activate: refresh the
                // network list while keeping the "connecting" marker visible.
                let mut connected_ok = false;
                if res.is_ok() {
                    for _ in 0..6 {
                        thread::sleep(Duration::from_millis(500));
                        let mut w = zbus::block_on(fetch_wifi(&conn));
                        w.connecting = Some(ssid.clone());
                        w.error = None;
                        if !send_wifi(&tx, w, &mut last_wifi) {
                            return Ok(false);
                        }
                        let net = zbus::block_on(fetch_network(&conn));
                        let is_target = matches!(
                            &net,
                            NetworkState {
                                kind: NetworkKind::Wifi,
                                name: Some(name),
                            } if name == &ssid
                        );
                        if !send_network(&tx, net, &mut last_network) {
                            return Ok(false);
                        }
                        if is_target {
                            connected_ok = true;
                            break;
                        }
                    }
                }
                let outcome = match res {
                    Ok(()) if connected_ok => Ok(()),
                    Ok(()) => Err(format!("No se pudo conectar a {ssid}")),
                    Err(err) => Err(err),
                };
                if let Err(err) = outcome {
                    let mut w = zbus::block_on(fetch_wifi(&conn));
                    w.error = Some(err);
                    w.connecting = None;
                    if !send_wifi(&tx, w, &mut last_wifi) {
                        return Ok(false);
                    }
                    let net = zbus::block_on(fetch_network(&conn));
                    if !send_network(&tx, net, &mut last_network) {
                        return Ok(false);
                    }
                } else {
                    // Final state once the connecting marker is cleared.
                    let w = zbus::block_on(fetch_wifi(&conn));
                    if !send_wifi(&tx, w, &mut last_wifi) {
                        return Ok(false);
                    }
                    let net = zbus::block_on(fetch_network(&conn));
                    if !send_network(&tx, net, &mut last_network) {
                        return Ok(false);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn live_network_dbus_state() {
        let conn = zbus::block_on(async {
            zbus::connection::Builder::system()
                .method_timeout(Duration::from_millis(3000))
                .build()
                .await
        })
        .expect("system bus");
        let net = zbus::block_on(fetch_network(&conn));
        let wifi = zbus::block_on(fetch_wifi(&conn));
        eprintln!("live network: {net:?}");
        eprintln!("live wifi: {wifi:?}");
        assert!(wifi.available);
    }

    #[test]
    fn merges_sorts_and_marks_connected_networks() {
        let raw = vec![
            RawAp {
                ssid: "Casa".into(),
                strength: 45,
                secured: true,
                connected: false,
            },
            RawAp {
                ssid: "Casa".into(),
                strength: 80,
                secured: true,
                connected: true,
            },
            RawAp {
                ssid: "Vecino".into(),
                strength: 70,
                secured: true,
                connected: false,
            },
            RawAp {
                ssid: "Abierta".into(),
                strength: 20,
                secured: false,
                connected: false,
            },
            RawAp {
                ssid: "  ".into(),
                strength: 99,
                secured: false,
                connected: false,
            },
        ];
        let nets = merge_networks(raw);
        assert_eq!(nets.len(), 3);
        assert_eq!(nets[0].ssid, "Casa");
        assert!(nets[0].connected);
        assert_eq!(nets[0].strength, 80);
        assert_eq!(nets[1].ssid, "Vecino");
        assert_eq!(nets[2].ssid, "Abierta");
        assert!(!nets[2].secured);
    }
}
