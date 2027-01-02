use std::sync::Arc;

use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkKind {
    #[default]
    Disconnected,
    Wifi,
    Ethernet,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkState {
    pub kind: NetworkKind,
    pub name: Option<String>,
}

/// One visible Wi-Fi access point (merged by SSID).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiNetwork {
    pub ssid: String,
    pub strength: u8,
    pub secured: bool,
    pub connected: bool,
    /// A saved NetworkManager profile exists for this SSID.
    pub known: bool,
}

/// State shown in the native Wi-Fi popup.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiState {
    pub available: bool,
    pub enabled: bool,
    pub networks: Vec<WifiNetwork>,
    pub error: Option<String>,
    pub connecting: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluetoothState {
    pub powered: bool,
    pub connected: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MprisState {
    pub active: bool,
    pub status: PlaybackStatus,
    pub title: String,
    pub artist: String,
    pub player: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioState {
    pub sink_volume: u8,
    pub sink_muted: bool,
    pub source_muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BatteryStatus {
    #[default]
    Unknown,
    Charging,
    Discharging,
    Full,
    NotCharging,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatteryState {
    pub present: bool,
    pub capacity: u8,
    pub status: BatteryStatus,
    /// Estimated minutes until empty while discharging.
    pub minutes_left: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SysState {
    pub cpu_usage: u8,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp_c: Option<i32>,
    pub backlight_percent: Option<u8>,
    pub battery: BatteryState,
}

/// One StatusNotifierItem shown in the tray.
#[derive(Debug, Clone)]
pub struct TrayItem {
    /// Unique key: "service/path".
    pub key: String,
    pub service: String,
    pub path: String,
    pub title: String,
    pub icon_name: String,
    pub icon: Option<Arc<Pixmap>>,
    /// DBusMenu object path exported by the item, if any.
    pub menu: Option<String>,
}

impl PartialEq for TrayItem {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.title == other.title
            && self.icon_name == other.icon_name
            && self.menu == other.menu
            && match (&self.icon, &other.icon) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Reading mode cycle: off -> warm (comfortable) -> mono (black & white).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadingMode {
    #[default]
    Off,
    Warm,
    Mono,
}

impl ReadingMode {
    pub fn next(self) -> Self {
        match self {
            ReadingMode::Off => ReadingMode::Warm,
            ReadingMode::Warm => ReadingMode::Mono,
            ReadingMode::Mono => ReadingMode::Off,
        }
    }
}

/// One entry of a StatusNotifierItem DBusMenu (com.canonical.dbusmenu).
#[derive(Debug, Clone)]
pub struct MenuNode {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub has_children: bool,
    pub toggle: Option<bool>,
    pub icon: Option<Arc<Pixmap>>,
    pub children: Vec<MenuNode>,
}

/// Fetched DBusMenu tree of a tray item.
#[derive(Debug, Clone)]
pub struct MenuTree {
    pub service: String,
    pub path: String,
    pub root: Vec<MenuNode>,
}

/// A notification shown as a toast (also used for the notifications history).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifView {
    pub id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
}

/// Battery OSD events triggered by state transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryEvent {
    Low,
    Critical,
    Connected,
    Disconnected,
}

/// Edge detector for battery OSD popups. Keeps the last charger state and
/// whether the low/critical warnings already fired during this discharge.
#[derive(Debug, Default)]
pub struct BatteryWatch {
    seen: bool,
    plugged: Option<bool>,
    low_warned: bool,
    crit_warned: bool,
}

impl BatteryWatch {
    fn plugged(status: BatteryStatus) -> Option<bool> {
        match status {
            BatteryStatus::Charging | BatteryStatus::Full | BatteryStatus::NotCharging => {
                Some(true)
            }
            BatteryStatus::Discharging => Some(false),
            BatteryStatus::Unknown => None,
        }
    }

    /// Feed the latest battery state. Returns an event to show in the OSD:
    /// charger connected/disconnected on transitions, and Low/Critical once
    /// per discharge when crossing `warning` / `critical` while discharging.
    pub fn update(
        &mut self,
        battery: &BatteryState,
        warning: u8,
        critical: u8,
    ) -> Option<BatteryEvent> {
        if !battery.present {
            self.seen = false;
            return None;
        }
        let warning = warning.clamp(1, 100);
        let critical = critical.min(warning);
        let plugged = Self::plugged(battery.status);
        let mut event = None;

        if !self.seen {
            self.seen = true;
            self.plugged = plugged;
            self.low_warned = false;
            self.crit_warned = false;
        } else {
            let prev = self.plugged;
            self.plugged = plugged;
            if let (Some(was), Some(now)) = (prev, plugged) {
                if was != now {
                    event = Some(if now {
                        BatteryEvent::Connected
                    } else {
                        BatteryEvent::Disconnected
                    });
                }
            }
        }

        if battery.status == BatteryStatus::Discharging {
            if battery.capacity > warning {
                self.low_warned = false;
                self.crit_warned = false;
            } else if battery.capacity <= critical {
                if !self.crit_warned {
                    self.crit_warned = true;
                    self.low_warned = true;
                    event = Some(BatteryEvent::Critical);
                }
            } else if battery.capacity <= warning && !self.low_warned {
                self.low_warned = true;
                event = Some(BatteryEvent::Low);
            }
        } else {
            self.low_warned = false;
            self.crit_warned = false;
        }
        event
    }
}

/// Everything the bar widgets render from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Widgets {
    pub sys: SysState,
    pub audio: AudioState,
    pub network: NetworkState,
    pub wifi: WifiState,
    pub bluetooth: BluetoothState,
    pub mpris: MprisState,
    pub tray: Vec<TrayItem>,
    pub notifications: Vec<NotifView>,
    /// Current reading mode (off / warm gamma / black & white).
    pub reading: ReadingMode,
}

impl Widgets {
    /// Merge an update from a service thread. Returns true if anything changed.
    pub fn apply(&mut self, update: Update) -> bool {
        match update {
            Update::Audio(v) => replace(&mut self.audio, v),
            Update::Network(v) => replace(&mut self.network, v),
            Update::Wifi(v) => replace(&mut self.wifi, v),
            Update::Bluetooth(v) => replace(&mut self.bluetooth, v),
            Update::Mpris(v) => replace(&mut self.mpris, v),
            Update::Tray(v) => replace(&mut self.tray, v),
            Update::Notifications(v) => replace(&mut self.notifications, v),
            Update::AppIcons(_)
            | Update::TrayMenu(_)
            | Update::LockAuth(_)
            | Update::OsdExpire(_) => false,
        }
    }
}

fn replace<T: PartialEq>(slot: &mut T, new: T) -> bool {
    if *slot == new {
        false
    } else {
        *slot = new;
        true
    }
}

/// Message sent from a service thread to the UI thread.
#[derive(Debug, Clone)]
pub enum Update {
    Audio(AudioState),
    Network(NetworkState),
    Wifi(WifiState),
    Bluetooth(BluetoothState),
    Mpris(MprisState),
    Tray(Vec<TrayItem>),
    Notifications(Vec<NotifView>),
    /// Preloaded launcher icons: (Icon= value, 48px pixmap or None).
    AppIcons(Vec<(String, Option<Arc<Pixmap>>)>),
    /// Fetched DBusMenu of a tray item, ready to be shown.
    TrayMenu(Box<MenuTree>),
    /// Result of a PAM authentication attempt from the lock screen.
    LockAuth(Result<(), String>),
    /// Hide the bottom OSD if it is still showing this generation.
    OsdExpire(u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_watch_emits_low_critical_and_charger_events() {
        let mut w = BatteryWatch::default();
        let mut bat = BatteryState {
            present: true,
            capacity: 25,
            status: BatteryStatus::Discharging,
            minutes_left: None,
        };
        // Baseline above warning (20): no popup.
        assert_eq!(w.update(&bat, 20, 10), None);
        // Crossing warning emits Low once.
        bat.capacity = 20;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Low));
        assert_eq!(w.update(&bat, 20, 10), None);
        bat.capacity = 19;
        assert_eq!(w.update(&bat, 20, 10), None);
        // Crossing critical (10) emits Critical once.
        bat.capacity = 10;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Critical));
        bat.capacity = 9;
        assert_eq!(w.update(&bat, 20, 10), None);
        // Plugging emits Connected and resets the warnings.
        bat.status = BatteryStatus::Charging;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Connected));
        assert_eq!(w.update(&bat, 20, 10), None);
        bat.capacity = 50;
        assert_eq!(w.update(&bat, 20, 10), None);
        // Unplugging emits Disconnected.
        bat.status = BatteryStatus::Discharging;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Disconnected));
        // Above warning: no low popup; crossing warning later emits again.
        bat.capacity = 35;
        assert_eq!(w.update(&bat, 20, 10), None);
        bat.capacity = 20;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Low));
        bat.capacity = 19;
        assert_eq!(w.update(&bat, 20, 10), None);
        // Full / NotCharging count as plugged.
        bat.capacity = 100;
        bat.status = BatteryStatus::Full;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Connected));
        bat.capacity = 80;
        bat.status = BatteryStatus::NotCharging;
        assert_eq!(w.update(&bat, 20, 10), None);
        bat.status = BatteryStatus::Discharging;
        assert_eq!(w.update(&bat, 20, 10), Some(BatteryEvent::Disconnected));
        // No battery: silent and resets baseline.
        bat.present = false;
        assert_eq!(w.update(&bat, 20, 10), None);
    }
}
