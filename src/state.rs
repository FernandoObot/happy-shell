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

/// Everything the bar widgets render from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Widgets {
    pub sys: SysState,
    pub audio: AudioState,
    pub network: NetworkState,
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
