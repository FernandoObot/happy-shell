use std::collections::HashMap;
use std::fs;
use std::io::{Seek, SeekFrom};
use std::os::fd::AsFd;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Local;
use cosmic_text::Weight;
use niri_ipc::{Event, Workspace};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    reexports::{
        client::{
            Connection, Proxy, QueueHandle,
            protocol::{
                wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat, wl_shm, wl_surface,
            },
        },
        protocols_wlr::gamma_control::v1::client::{
            zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
            zwlr_gamma_control_v1::{Event as GammaControlEvent, ZwlrGammaControlV1},
        },
    },
    registry::{GlobalProxy, ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use tiny_skia::Pixmap;

use crate::bar::{self, Action, Hit, PopupRequest, TrayMethod};
use crate::config::Config;
use crate::launcher;
use crate::lock::{self, LockStatus, LockUi};
use crate::niri::{self, NiriState};
use crate::pam;
use crate::popup::{self, CalendarState, LauncherState, PowerState};
use crate::render::Renderer;
use crate::services::network::NetworkCommand;
use crate::services::{self, sys};
use crate::state::{BatteryWatch, MenuTree, ReadingMode, Update, Widgets};
use crate::wallpaper;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// One bar layer surface bound to one wl_output.
struct BarSurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    width: u32,
    height: u32,
    configured: bool,
    pool: Option<SlotPool>,
    pool_width: u32,
    hits: Vec<Hit>,
}

/// Pointer position on a bar (surface-local coordinates), used to refresh
/// hover tooltips when the bar contents change.
#[derive(Clone)]
struct HoverState {
    output: wl_output::WlOutput,
    x: f32,
    y: f32,
}

/// Small tooltip overlay shown below the bar while hovering a widget.
struct TooltipState {
    surface: OverlaySurface,
    text: String,
    /// Horizontal anchor (widget centre) in output coordinates.
    center_x: f32,
    top: i32,
    want_w: u32,
    want_h: u32,
}

/// Bottom OSD currently shown (volume or brightness).
struct OsdState {
    surface: OverlaySurface,
    kind: popup::OsdKind,
    value: u8,
    muted: bool,
}

/// Generic overlay layer surface (popups and notification toasts).
struct OverlaySurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    width: u32,
    height: u32,
    configured: bool,
    pool: Option<SlotPool>,
    pool_width: u32,
    hits: Vec<Hit>,
}

/// Fullscreen fully-transparent overlay used only to catch clicks outside an
/// open popup. The shm buffer is left zero-filled (sparse, no physical pages).
struct BackdropSurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    _buffer: Option<(SlotPool, Buffer)>,
}

/// Fullscreen transparent overlay whose backdrop niri desaturates
/// (via a layer-rule with background-effect saturation 0).
struct MonoSurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    configured: bool,
    /// Keep the (sparse, zero-filled) shm buffer alive while the overlay is mapped.
    _buffer: Option<(SlotPool, Buffer)>,
}

/// State of the tray context menu popup (DBusMenu).
struct TrayMenuState {
    tree: MenuTree,
    /// Indices path into the tree (empty = root level).
    stack: Vec<usize>,
    /// Screen x of the clicked tray icon centre.
    screen_x: i32,
    /// Desired screen y of the menu's top edge.
    top: i32,
}

/// One lock surface per output (ext-session-lock).
struct LockSurface {
    output: wl_output::WlOutput,
    output_name: Option<String>,
    surface: SessionLockSurface,
    width: u32,
    height: u32,
    configured: bool,
    pool: Option<SlotPool>,
    pool_width: u32,
    /// Pre-rendered dimmed wallpaper for this output.
    bg: Option<Pixmap>,
    bg_loaded: bool,
    /// Wallpaper path currently used as background (to detect changes).
    current_bg: Option<String>,
    /// Circular avatar pixmap sized for this output's height.
    avatar: Option<Pixmap>,
    avatar_h: u32,
    hits: Vec<Hit>,
}

struct LockState {
    session_lock: SessionLock,
    surfaces: Vec<LockSurface>,
    ui: LockUi,
}

enum PopupKind {
    Calendar(CalendarState),
    Launcher(LauncherState),
    Power(PowerState),
    Network(popup::NetworkPopupState),
    TrayMenu(TrayMenuState),
}

struct Popup {
    surface: OverlaySurface,
    kind: PopupKind,
}

enum KeyOp {
    None,
    Close,
    LaunchSelected,
    PowerSelected,
    WifiSelected,
    WifiPasswordSubmit,
    TrayMenuBack,
}

/// Wayland client state shared by every surface.
pub struct App {
    conn: Connection,
    qh: QueueHandle<App>,

    registry_state: RegistryState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    session_lock_state: SessionLockState,
    /// Active login / lock screen.
    lock: Option<LockState>,

    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    modifiers: Modifiers,
    bars: Vec<BarSurface>,
    popup: Option<Popup>,
    /// Transparent click-catcher surfaces under an open popup (one per output).
    backdrops: Vec<BackdropSurface>,
    toasts: Option<OverlaySurface>,
    /// Current pointer position over a bar (for tooltips).
    hover: Option<HoverState>,
    tooltip: Option<TooltipState>,
    /// Volume / brightness OSD shown at the bottom of the focused output.
    osd: Option<OsdState>,
    osd_seq: u64,
    /// Ignore the first audio update at startup (no OSD for initial state).
    audio_seen: bool,
    /// Output where the pointer last interacted (used to place popups).
    active_output: Option<wl_output::WlOutput>,
    /// Desktop entries for the launcher, loaded lazily.
    apps: Option<Vec<launcher::AppEntry>>,
    /// Preloaded launcher icons keyed by their Icon= value.
    app_icons: HashMap<String, Option<Arc<Pixmap>>>,
    /// wlr-gamma-control manager (reading / night-light mode).
    gamma_manager: GlobalProxy<ZwlrGammaControlManagerV1>,
    gamma_controls: Vec<(wl_output::WlOutput, ZwlrGammaControlV1)>,
    /// Set when the compositor rejected gamma control (avoids retry loops).
    gamma_disabled: bool,
    /// Black & white mode overlays, one per output.
    mono_surfaces: Vec<MonoSurface>,
    /// Screen x for a tray menu being fetched asynchronously.
    pending_tray_menu_anchor: Option<i32>,
    /// Channel to the UI update queue (used to receive fetched tray menus).
    update_tx: Option<calloop::channel::Sender<Update>>,
    dirty: bool,
    pub exit: bool,

    config: Config,
    renderer: Renderer,
    niri: NiriState,
    last_clock: String,
    widgets: Widgets,
    sys_poller: sys::Poller,
    /// Edge detector for battery OSD popups (low/critical, charger events).
    battery_watch: BatteryWatch,
    /// Wakes the polling services (bluetooth, mpris) right after a click.
    refreshers: Vec<std::sync::mpsc::Sender<()>>,
    /// Command channel to the NetworkManager worker.
    network_tx: Option<std::sync::mpsc::Sender<NetworkCommand>>,
    /// Last skwd-wall state mirrored into the greeter snapshot (mtime stamp).
    greeter_sync_stamp: Option<(u128, u128)>,
    /// Guards against overlapping snapshot copies on a background thread.
    greeter_sync_busy: Arc<AtomicBool>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        conn: Connection,
        qh: QueueHandle<App>,
        registry_state: RegistryState,
        compositor_state: CompositorState,
        layer_shell: LayerShell,
        shm: Shm,
        seat_state: SeatState,
        output_state: OutputState,
        session_lock_state: SessionLockState,
        gamma_manager: GlobalProxy<ZwlrGammaControlManagerV1>,
        config: Config,
        renderer: Renderer,
    ) -> Self {
        let last_clock = Local::now().format(&config.bar.clock_format).to_string();
        Self {
            conn,
            qh,
            registry_state,
            compositor_state,
            layer_shell,
            seat_state,
            output_state,
            shm,
            session_lock_state,
            lock: None,
            pointer: None,
            keyboard: None,
            modifiers: Modifiers::default(),
            bars: Vec::new(),
            popup: None,
            backdrops: Vec::new(),
            toasts: None,
            hover: None,
            tooltip: None,
            osd: None,
            osd_seq: 0,
            audio_seen: false,
            active_output: None,
            apps: None,
            app_icons: HashMap::new(),
            gamma_manager,
            gamma_controls: Vec::new(),
            gamma_disabled: false,
            mono_surfaces: Vec::new(),
            pending_tray_menu_anchor: None,
            update_tx: None,
            dirty: false,
            exit: false,
            config,
            renderer,
            niri: NiriState::default(),
            last_clock,
            widgets: Widgets::default(),
            sys_poller: sys::Poller::default(),
            battery_watch: BatteryWatch::default(),
            refreshers: Vec::new(),
            network_tx: None,
            greeter_sync_stamp: None,
            greeter_sync_busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn on_niri_event(&mut self, event: Event) {
        if self.niri.on_event(event) {
            self.dirty = true;
        }
    }

    /// Merge a widget update coming from a service thread.
    pub fn apply_update(&mut self, update: Update) {
        match update {
            Update::AppIcons(batch) => {
                for (name, icon) in batch {
                    self.app_icons.insert(name, icon);
                }
                if matches!(
                    self.popup,
                    Some(Popup {
                        kind: PopupKind::Launcher(_),
                        ..
                    })
                ) {
                    self.dirty = true;
                }
            }
            Update::TrayMenu(tree) => {
                if let Some(screen_x) = self.pending_tray_menu_anchor.take() {
                    self.open_tray_menu(*tree, screen_x);
                }
            }
            Update::LockAuth(result) => {
                if self.lock.is_some() {
                    match result {
                        Ok(()) => self.unlock_session(),
                        Err(msg) => {
                            if let Some(state) = self.lock.as_mut() {
                                state.ui.status = LockStatus::Error(msg);
                                state.ui.password.clear();
                            }
                            self.dirty = true;
                        }
                    }
                }
            }
            Update::Audio(audio) => {
                let first = !self.audio_seen;
                self.audio_seen = true;
                let volume_changed = audio.sink_volume != self.widgets.audio.sink_volume;
                let mute_changed = audio.sink_muted != self.widgets.audio.sink_muted;
                let (volume, muted) = (audio.sink_volume, audio.sink_muted);
                if self.widgets.apply(Update::Audio(audio)) {
                    self.dirty = true;
                }
                if !first && (volume_changed || mute_changed) {
                    self.show_osd(popup::OsdKind::Volume, volume, muted);
                }
            }
            Update::OsdExpire(seq) => {
                if seq == self.osd_seq && self.osd.take().is_some() {
                    self.dirty = true;
                }
            }
            other => {
                let is_notifications = matches!(other, Update::Notifications(_));
                if self.widgets.apply(other) {
                    if is_notifications {
                        self.sync_toasts();
                    }
                    self.dirty = true;
                }
            }
        }
    }

    pub fn set_refreshers(&mut self, refreshers: Vec<std::sync::mpsc::Sender<()>>) {
        self.refreshers = refreshers;
    }

    pub fn set_update_tx(&mut self, tx: calloop::channel::Sender<Update>) {
        self.update_tx = Some(tx);
    }

    fn refresh_services(&self) {
        for tx in &self.refreshers {
            let _ = tx.send(());
        }
        self.send_network(NetworkCommand::Refresh);
    }

    pub fn set_network_tx(&mut self, tx: std::sync::mpsc::Sender<NetworkCommand>) {
        self.network_tx = Some(tx);
    }

    fn send_network(&self, cmd: NetworkCommand) {
        if let Some(tx) = &self.network_tx {
            let _ = tx.send(cmd);
        }
    }

    /// Called once per second: clock + cheap /proc and /sys metrics.
    pub fn on_tick(&mut self) {
        if self.lock.is_some() {
            let mut changed = false;
            if let Some(state) = self.lock.as_mut() {
                if state.ui.refresh_clock() {
                    changed = true;
                }
                // Follow wallpaper changes while locked (free otherwise).
                for s in state.surfaces.iter_mut() {
                    if !s.bg_loaded {
                        continue;
                    }
                    let resolved =
                        wallpaper::lock_background(&self.config.lock, s.output_name.as_deref());
                    if resolved != s.current_bg {
                        s.current_bg = resolved;
                        s.bg_loaded = false;
                        s.bg = None;
                        changed = true;
                    }
                }
            }
            if changed {
                self.dirty = true;
            }
            return;
        }
        let text = Local::now()
            .format(&self.config.bar.clock_format)
            .to_string();
        if text != self.last_clock {
            self.last_clock = text;
            self.dirty = true;
        }
        let prev_battery = self.widgets.sys.battery.clone();
        let prev_backlight = self.widgets.sys.backlight_percent;
        if self.sys_poller.poll(&mut self.widgets.sys, &self.config) {
            // Backlight changed outside happy-shell (e.g. external tool):
            // mirror it with the OSD too. Changes made through
            // adjust_brightness already update sys and show the OSD directly.
            if let (Some(old), Some(new)) = (prev_backlight, self.widgets.sys.backlight_percent) {
                if old != new {
                    self.show_osd(popup::OsdKind::Brightness, new, false);
                }
            }
            // Battery low/critical warnings and charger plug/unplug events.
            if prev_battery != self.widgets.sys.battery {
                let warning = self
                    .config
                    .widget("battery")
                    .i_or("warning", 20)
                    .clamp(1, 100) as u8;
                let critical = self
                    .config
                    .widget("battery")
                    .i_or("critical", 10)
                    .clamp(0, warning as i64) as u8;
                let capacity = self.widgets.sys.battery.capacity;
                if let Some(event) =
                    self.battery_watch
                        .update(&self.widgets.sys.battery, warning, critical)
                {
                    self.show_osd(popup::OsdKind::Battery(event), capacity, false);
                }
            }
            self.dirty = true;
        }
        self.maybe_sync_greeter_wallpaper();
    }

    /// Keep the greeter's world-readable wallpaper snapshot in sync with
    /// skwd-wall. Does nothing unless the snapshot directory exists (i.e.
    /// the greeter was installed), and only spawns a short-lived copy thread
    /// when skwd's state files actually changed.
    fn maybe_sync_greeter_wallpaper(&mut self) {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let dest = wallpaper::greeter_snapshot_dir();
        if !dest.is_dir() {
            return;
        }
        let source = std::path::PathBuf::from(home)
            .join(".cache")
            .join("skwd-wall-v2");
        let Some(stamp) = wallpaper::snapshot_stamp(&source) else {
            return;
        };
        if self.greeter_sync_stamp == Some(stamp) {
            return;
        }
        if self.greeter_sync_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        self.greeter_sync_stamp = Some(stamp);
        let busy = self.greeter_sync_busy.clone();
        let spawned = std::thread::Builder::new()
            .name("greeter-wallpaper".into())
            .spawn(move || {
                if let Err(err) = wallpaper::sync_greeter_snapshot(&source, &dest) {
                    eprintln!("happy-shell: greeter wallpaper sync: {err}");
                }
                busy.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.greeter_sync_busy.store(false, Ordering::Release);
            self.greeter_sync_stamp = None;
        }
    }

    /// Control command from another invocation (`happy-shell launcher`, ...).
    pub fn on_control(&mut self, cmd: &str) {
        match cmd.trim() {
            "launcher" => self.toggle_popup(PopupRequest::Launcher),
            "power" => self.toggle_popup(PopupRequest::Power),
            "calendar" => self.toggle_popup(PopupRequest::Calendar),
            "network" => self.toggle_popup(PopupRequest::Network),
            "reading" => {
                let next = self.widgets.reading.next();
                self.set_reading_mode(next);
            }
            "close" => self.close_popup(),
            "lock" => self.lock_session(),
            "brightness-up" => self.adjust_brightness(1),
            "brightness-down" => self.adjust_brightness(-1),
            _ => {}
        }
        self.redraw_if_dirty();
    }

    fn output_name(&self, output: &wl_output::WlOutput) -> Option<String> {
        self.output_state
            .info(output)
            .and_then(|info| info.name.clone())
            .filter(|name| !name.is_empty())
    }

    fn output_size(&self, output: &wl_output::WlOutput) -> (i32, i32) {
        self.output_state
            .info(output)
            .and_then(|info| info.logical_size)
            .unwrap_or((1920, 1080))
    }

    fn focused_or_first_output(&self) -> Option<wl_output::WlOutput> {
        // 1. The compositor's focused output (niri), 2. output under the
        // pointer, 3. first output.
        if let Some(name) = niri::focused_output_name() {
            if let Some(out) = self
                .output_state
                .outputs()
                .find(|o| self.output_name(o).as_deref() == Some(name.as_str()))
            {
                return Some(out);
            }
        }
        if let Some(active) = &self.active_output {
            if self.output_state.outputs().any(|o| &o == active) {
                return Some(active.clone());
            }
        }
        self.output_state.outputs().next()
    }

    fn create_bar(&mut self, output: wl_output::WlOutput) -> Option<BarSurface> {
        let bar_cfg = &self.config.bar;
        let surface = self.compositor_state.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some("happy-shell"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone((bar_cfg.height + bar_cfg.margin_top) as i32);
        layer.set_margin(
            bar_cfg.margin_top as i32,
            bar_cfg.margin_sides as i32,
            0,
            bar_cfg.margin_sides as i32,
        );
        layer.set_size(0, bar_cfg.height);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // Initial commit without a buffer so the compositor sends configure.
        layer.commit();
        Some(BarSurface {
            output,
            layer,
            width: 0,
            height: 0,
            configured: false,
            pool: None,
            pool_width: 0,
            hits: Vec::new(),
        })
    }

    fn create_backdrop(&mut self, output: &wl_output::WlOutput) -> Option<BackdropSurface> {
        let surface = self.compositor_state.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("happy-shell-popup-backdrop"),
            Some(output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        // Leave the bar uncovered so its own buttons stay clickable while a
        // popup is open (the backdrop only catches clicks in the content area).
        layer.set_margin(
            (self.config.bar.margin_top + self.config.bar.height) as i32,
            0,
            0,
            0,
        );
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Some(BackdropSurface {
            output: output.clone(),
            layer,
            _buffer: None,
        })
    }

    /// Create transparent click-catcher surfaces on every output while a popup
    /// is open. They are created before the popup surface so the popup stays
    /// on top; clicking anywhere outside the popup lands here and closes it.
    fn ensure_backdrops(&mut self) {
        let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
        self.backdrops.retain(|b| outputs.contains(&b.output));
        for output in &outputs {
            if self.backdrops.iter().any(|b| &b.output == output) {
                continue;
            }
            if let Some(b) = self.create_backdrop(output) {
                self.backdrops.push(b);
            }
        }
        let _ = self.conn.flush();
    }

    #[allow(clippy::too_many_arguments)]
    fn create_overlay(
        &mut self,
        output: &wl_output::WlOutput,
        anchor: Anchor,
        width: u32,
        height: u32,
        margins: (i32, i32, i32, i32),
        keyboard: KeyboardInteractivity,
        exclusive_zone: i32,
        namespace: &'static str,
    ) -> Option<OverlaySurface> {
        let surface = self.compositor_state.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some(namespace),
            Some(output),
        );
        layer.set_anchor(anchor);
        layer.set_size(width, height);
        layer.set_margin(margins.0, margins.1, margins.2, margins.3);
        layer.set_keyboard_interactivity(keyboard);
        layer.set_exclusive_zone(exclusive_zone);
        // Initial commit without a buffer so the compositor sends configure.
        layer.commit();
        Some(OverlaySurface {
            output: output.clone(),
            layer,
            width,
            height,
            configured: false,
            pool: None,
            pool_width: 0,
            hits: Vec::new(),
        })
    }

    /// Keep exactly one bar surface per connected output.
    pub fn sync_bars(&mut self) {
        let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
        let before = self.bars.len();
        self.bars.retain(|bar| outputs.contains(&bar.output));
        if self.bars.len() != before {
            self.dirty = true;
        }
        for output in outputs {
            if self.bars.iter().any(|bar| bar.output == output) {
                continue;
            }
            if let Some(bar) = self.create_bar(output) {
                self.bars.push(bar);
            }
        }
        match self.widgets.reading {
            ReadingMode::Warm => self.enable_gamma(),
            ReadingMode::Mono => self.enable_mono(),
            ReadingMode::Off => {}
        }
    }

    fn fallback_width(&self) -> u32 {
        let mut max_w = 0i32;
        for output in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&output) {
                if let Some((w, _)) = info.logical_size {
                    max_w = max_w.max(w);
                }
            }
        }
        let w = max_w - 2 * self.config.bar.margin_sides as i32;
        if w > 0 { w as u32 } else { 800 }
    }

    // -----------------------------------------------------------------------
    // Popups
    // -----------------------------------------------------------------------

    fn toggle_popup(&mut self, request: PopupRequest) {
        let same = match (&self.popup, request) {
            (Some(p), PopupRequest::Calendar) => matches!(p.kind, PopupKind::Calendar(_)),
            (Some(p), PopupRequest::Launcher) => matches!(p.kind, PopupKind::Launcher(_)),
            (Some(p), PopupRequest::Power) => matches!(p.kind, PopupKind::Power(_)),
            (Some(p), PopupRequest::Network) => matches!(p.kind, PopupKind::Network(_)),
            _ => false,
        };
        if same {
            self.close_popup();
            return;
        }
        self.close_popup();
        let Some(output) = self.focused_or_first_output() else {
            return;
        };
        let (out_w, out_h) = self.output_size(&output);
        let bar = &self.config.bar;
        let (w, h, top, left) = match request {
            PopupRequest::Calendar => (
                popup::CALENDAR_W,
                popup::CALENDAR_H,
                bar.margin_top as i32 + bar.height as i32 + 8,
                (out_w - popup::CALENDAR_W as i32) / 2,
            ),
            PopupRequest::Launcher => (
                popup::LAUNCHER_W,
                popup::LAUNCHER_H,
                (out_h - popup::LAUNCHER_H as i32) / 2,
                (out_w - popup::LAUNCHER_W as i32) / 2,
            ),
            PopupRequest::Power => (
                popup::POWER_W,
                popup::POWER_H,
                (out_h - popup::POWER_H as i32) / 2,
                (out_w - popup::POWER_W as i32) / 2,
            ),
            PopupRequest::Network => (
                popup::NETWORK_W,
                popup::NETWORK_H,
                bar.margin_top as i32 + bar.height as i32 + 8,
                (out_w - popup::NETWORK_W as i32) / 2,
            ),
        };
        // Anchor to the bottom edge: niri offsets top-anchored overlay surfaces
        // by the bar's exclusive zone, bottom-anchored ones stay exactly where
        // the bottom margin puts them.
        let bottom = (out_h - top - h as i32).max(0);
        // Transparent full-screen click catchers below the popup (created first).
        self.ensure_backdrops();
        let kind = match request {
            PopupRequest::Calendar => PopupKind::Calendar(CalendarState::new()),
            PopupRequest::Launcher => {
                if self.apps.is_none() {
                    self.apps = Some(launcher::load_apps());
                }
                PopupKind::Launcher(LauncherState::new())
            }
            PopupRequest::Power => PopupKind::Power(PowerState::new()),
            PopupRequest::Network => PopupKind::Network(popup::NetworkPopupState::new()),
        };
        if let Some(surface) = self.create_overlay(
            &output,
            Anchor::BOTTOM | Anchor::LEFT,
            w,
            h,
            (0, 0, bottom, left.max(0)),
            KeyboardInteractivity::Exclusive,
            0,
            "happy-shell-popup",
        ) {
            self.popup = Some(Popup { surface, kind });
            self.dirty = true;
            if request == PopupRequest::Network {
                self.send_network(NetworkCommand::Refresh);
            }
        }
    }

    /// Connect to the network currently highlighted in the Wi-Fi popup.
    fn wifi_selected(&mut self) {
        let selected = match self.popup.as_ref() {
            Some(Popup {
                kind: PopupKind::Network(state),
                ..
            }) => state.selected,
            _ => return,
        };
        if let Some(net) = self.widgets.wifi.networks.get(selected) {
            let ssid = net.ssid.clone();
            self.wifi_select_ssid(ssid);
        }
    }

    /// Pick a Wi-Fi network: reuse saved/open profiles directly, otherwise ask
    /// for the password in the popup before connecting.
    fn wifi_select_ssid(&mut self, ssid: String) {
        let Some(net) = self
            .widgets
            .wifi
            .networks
            .iter()
            .find(|n| n.ssid == ssid)
            .cloned()
        else {
            return;
        };
        if net.connected || self.widgets.wifi.connecting.as_deref() == Some(net.ssid.as_str()) {
            return;
        }
        if net.secured && !net.known {
            if let Some(Popup {
                kind: PopupKind::Network(state),
                ..
            }) = self.popup.as_mut()
            {
                state.password = Some(popup::PasswordPrompt {
                    ssid: net.ssid,
                    input: String::new(),
                });
            }
            self.dirty = true;
            return;
        }
        self.send_network(NetworkCommand::WifiConnect {
            ssid: net.ssid,
            password: None,
        });
    }

    fn wifi_password_submit(&mut self) {
        let prompt = match self.popup.as_mut() {
            Some(Popup {
                kind: PopupKind::Network(state),
                ..
            }) => state.password.take(),
            _ => None,
        };
        let Some(prompt) = prompt else {
            return;
        };
        if prompt.input.is_empty() {
            // Keep the prompt open until a password is typed.
            if let Some(Popup {
                kind: PopupKind::Network(state),
                ..
            }) = self.popup.as_mut()
            {
                state.password = Some(prompt);
            }
            return;
        }
        self.send_network(NetworkCommand::WifiConnect {
            ssid: prompt.ssid,
            password: Some(prompt.input),
        });
        self.dirty = true;
    }

    fn close_popup(&mut self) {
        let had_popup = self.popup.take().is_some();
        let had_backdrops = !self.backdrops.is_empty();
        self.backdrops.clear();
        if had_popup || had_backdrops {
            self.dirty = true;
        }
    }

    fn launch_selected(&mut self) {
        let Some((query, selected)) = (match self.popup.as_ref() {
            Some(Popup {
                kind: PopupKind::Launcher(state),
                ..
            }) => Some((state.query.clone(), state.selected)),
            _ => None,
        }) else {
            return;
        };
        if self.apps.is_none() {
            self.apps = Some(launcher::load_apps());
        }
        let terminal = self.config.widget("launcher").s_or("terminal", "kitty -e");
        let launched = {
            let apps = self.apps.as_deref().unwrap_or(&[]);
            let results = launcher::filter(apps, &query);
            match results.get(selected.min(results.len().saturating_sub(1))) {
                Some(app) => launcher::launch(app, &terminal),
                None => false,
            }
        };
        if launched {
            self.close_popup();
        }
    }

    fn run_power_selected(&mut self) {
        let selected = match self.popup.as_ref() {
            Some(Popup {
                kind: PopupKind::Power(state),
                ..
            }) => state.selected,
            _ => return,
        };
        let item = &popup::POWER_ITEMS[selected.min(popup::POWER_ITEMS.len() - 1)];
        let cmd = popup::power_command(&self.config, item.key);
        self.close_popup();
        run_detached(&cmd);
    }

    fn output_for_pointer(&self) -> Option<wl_output::WlOutput> {
        if let Some(active) = &self.active_output {
            if self.output_state.outputs().any(|o| &o == active) {
                return Some(active.clone());
            }
        }
        self.focused_or_first_output()
    }

    /// Open the fetched DBusMenu as a popup under the tray icon.
    fn open_tray_menu(&mut self, tree: MenuTree, screen_x: i32) {
        self.close_popup();
        let Some(output) = self.output_for_pointer() else {
            return;
        };
        let (out_w, out_h) = self.output_size(&output);
        let bar = &self.config.bar;
        let top = bar.margin_top as i32 + bar.height as i32 + 8;
        let items = popup::tray_menu_level(&tree, &[]);
        let (w, h) = popup::tray_menu_size(&mut self.renderer, &self.config, items, false);
        let margin_sides = bar.margin_sides as i32;
        let left = (screen_x - w as i32 / 2).clamp(
            margin_sides,
            (out_w - margin_sides - w as i32).max(margin_sides),
        );
        let bottom = (out_h - top - h as i32).max(0);
        self.ensure_backdrops();
        if let Some(surface) = self.create_overlay(
            &output,
            Anchor::BOTTOM | Anchor::LEFT,
            w,
            h,
            (0, 0, bottom, left),
            KeyboardInteractivity::Exclusive,
            0,
            "happy-shell-menu",
        ) {
            self.popup = Some(Popup {
                surface,
                kind: PopupKind::TrayMenu(TrayMenuState {
                    tree,
                    stack: Vec::new(),
                    screen_x,
                    top,
                }),
            });
            self.dirty = true;
        }
    }

    /// Enter a tray submenu (id >= 0) or go back to the parent level (id < 0).
    fn tray_menu_navigate(&mut self, id: i32) {
        let Some(Popup {
            surface,
            kind: PopupKind::TrayMenu(state),
        }) = self.popup.as_ref()
        else {
            return;
        };
        let mut stack = state.stack.clone();
        if id >= 0 {
            let items = popup::tray_menu_level(&state.tree, &stack);
            match items.iter().position(|n| n.id == id && n.has_children) {
                Some(idx) => stack.push(idx),
                None => return,
            }
        } else if stack.pop().is_none() {
            return;
        }
        let tree = state.tree.clone();
        let output = surface.output.clone();
        let (screen_x, top) = (state.screen_x, state.top);

        let items = popup::tray_menu_level(&tree, &stack);
        let (w, h) =
            popup::tray_menu_size(&mut self.renderer, &self.config, items, !stack.is_empty());
        let (out_w, out_h) = self.output_size(&output);
        let margin_sides = self.config.bar.margin_sides as i32;
        let left = (screen_x - w as i32 / 2).clamp(
            margin_sides,
            (out_w - margin_sides - w as i32).max(margin_sides),
        );
        let bottom = (out_h - top - h as i32).max(0);

        if let Some(Popup {
            surface,
            kind: PopupKind::TrayMenu(state),
        }) = self.popup.as_mut()
        {
            state.stack = stack;
            state.tree = tree;
            surface.layer.set_size(w, h);
            surface.layer.set_margin(0, 0, bottom, left);
            surface.layer.commit();
        }
        let _ = self.conn.flush();
        self.dirty = true;
    }

    // -----------------------------------------------------------------------
    // Login / lock screen (ext-session-lock + PAM)
    // -----------------------------------------------------------------------

    fn lock_session(&mut self) {
        if self.lock.is_some() {
            return;
        }
        self.close_popup();
        self.hover = None;
        self.tooltip = None;
        self.osd = None;
        match self.session_lock_state.lock(&self.qh) {
            Ok(session_lock) => {
                let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
                let mut surfaces = Vec::new();
                for output in outputs {
                    let output_name = self.output_name(&output);
                    let wl_surface = self.compositor_state.create_surface(&self.qh);
                    let surface = session_lock.create_lock_surface(wl_surface, &output, &self.qh);
                    surfaces.push(LockSurface {
                        output,
                        output_name,
                        surface,
                        width: 0,
                        height: 0,
                        configured: false,
                        pool: None,
                        pool_width: 0,
                        bg: None,
                        bg_loaded: false,
                        current_bg: None,
                        avatar: None,
                        avatar_h: 0,
                        hits: Vec::new(),
                    });
                }
                let (username, full_name) = lock::user_identity();
                self.lock = Some(LockState {
                    session_lock,
                    surfaces,
                    ui: LockUi::new(username, full_name),
                });
                self.dirty = true;
                let _ = self.conn.flush();
            }
            Err(err) => eprintln!("happy-shell: session lock unavailable: {err}"),
        }
    }

    fn unlock_session(&mut self) {
        if let Some(state) = self.lock.take() {
            state.session_lock.unlock();
            let _ = self.conn.flush();
            self.dirty = true;
        }
    }

    fn submit_lock_password(&mut self) {
        let Some(state) = self.lock.as_mut() else {
            return;
        };
        if state.ui.password.is_empty() || state.ui.status == LockStatus::Checking {
            return;
        }
        state.ui.status = LockStatus::Checking;
        let password = std::mem::take(&mut state.ui.password);
        let user = state.ui.username.clone();
        let service = self.config.lock.pam_service.clone();
        let tx = self.update_tx.clone();
        self.dirty = true;
        let _ = std::thread::Builder::new()
            .name("pam-auth".into())
            .spawn(move || {
                let result = pam::authenticate(&service, &user, &password);
                if let Some(tx) = tx {
                    let _ = tx.send(Update::LockAuth(result));
                }
            });
    }

    fn on_lock_key(&mut self, event: KeyEvent) {
        enum Op {
            None,
            Submit,
            Power(String),
        }
        let mut op = Op::None;
        let mut changed = false;
        if let Some(state) = self.lock.as_mut() {
            let ui = &mut state.ui;
            if let Some(sel) = ui.power_menu {
                match event.keysym {
                    Keysym::Escape => {
                        ui.power_menu = None;
                        changed = true;
                    }
                    Keysym::Up => {
                        ui.power_menu = Some(sel.saturating_sub(1));
                        changed = true;
                    }
                    Keysym::Down => {
                        ui.power_menu = Some((sel + 1).min(lock::LOCK_POWER_ITEMS.len() - 1));
                        changed = true;
                    }
                    Keysym::Return | Keysym::KP_Enter => {
                        let key =
                            lock::LOCK_POWER_ITEMS[sel.min(lock::LOCK_POWER_ITEMS.len() - 1)].0;
                        op = Op::Power(lock::lock_power_command(&self.config, key));
                    }
                    _ => {}
                }
            } else {
                let ctrl_alt = self.modifiers.ctrl || self.modifiers.alt || self.modifiers.logo;
                match event.keysym {
                    Keysym::Return | Keysym::KP_Enter => op = Op::Submit,
                    Keysym::BackSpace => {
                        ui.backspace();
                        changed = true;
                    }
                    _ if !ctrl_alt => {
                        if let Some(text) = &event.utf8 {
                            for c in text.chars() {
                                if !c.is_control() {
                                    ui.type_char(c);
                                    changed = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if changed {
            self.dirty = true;
        }
        match op {
            Op::None => {}
            Op::Submit => self.submit_lock_password(),
            Op::Power(cmd) => run_detached(&cmd),
        }
    }

    /// Draw the lock screen on every configured lock surface.
    fn draw_lock(&mut self) -> bool {
        let Some(state) = self.lock.as_mut() else {
            return true;
        };
        let LockState { surfaces, ui, .. } = state;
        let mut all_ok = true;
        for s in surfaces.iter_mut() {
            if !s.configured || s.width == 0 || s.height == 0 {
                continue;
            }
            let (w, h) = (s.width, s.height);
            if !s.bg_loaded {
                s.bg_loaded = true;
                let resolved =
                    wallpaper::lock_background(&self.config.lock, s.output_name.as_deref());
                s.current_bg = resolved.clone();
                s.bg = resolved.and_then(|path| lock::load_wallpaper(&path, w, h));
            }
            if s.avatar_h != h {
                s.avatar_h = h;
                s.avatar = lock::load_avatar(&self.config.lock, &ui.username, lock::avatar_size(h));
            }
            self.renderer.resize(w, h);
            let has_bg = s.bg.is_some();
            if let Some(bg) = &s.bg {
                self.renderer.draw_pixmap(bg, 0, 0);
            }
            let hits = lock::draw_lock_screen(
                &mut self.renderer,
                &self.config,
                ui,
                s.avatar.as_ref(),
                w,
                h,
                has_bg,
            );
            s.hits = hits;

            if s.pool.is_none() || s.pool_width != w {
                let len = w as usize * h as usize * 4;
                match SlotPool::new(len, &self.shm) {
                    Ok(pool) => {
                        s.pool = Some(pool);
                        s.pool_width = w;
                    }
                    Err(err) => {
                        eprintln!("happy-shell: lock pool: {err}");
                        all_ok = false;
                        continue;
                    }
                }
            }
            let stride = (w * 4) as i32;
            let Some(pool) = s.pool.as_mut() else {
                all_ok = false;
                continue;
            };
            let (buffer, canvas) =
                match pool.create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888) {
                    Ok(v) => v,
                    Err(err) => {
                        eprintln!("happy-shell: lock buffer: {err}");
                        all_ok = false;
                        continue;
                    }
                };
            self.renderer.copy_to_argb(canvas);
            let wl = s.surface.wl_surface();
            wl.damage_buffer(0, 0, w as i32, h as i32);
            if let Err(err) = buffer.attach_to(wl) {
                eprintln!("happy-shell: lock attach: {err}");
                all_ok = false;
                continue;
            }
            wl.commit();
        }
        if let Err(err) = self.conn.flush() {
            eprintln!("happy-shell: wayland flush failed: {err}");
        }
        all_ok
    }

    fn sync_toasts(&mut self) {
        let count = self.widgets.notifications.len().min(popup::MAX_TOASTS);
        if count == 0 {
            if self.toasts.take().is_some() {
                self.dirty = true;
            }
            return;
        }
        let height = popup::toasts_height(count);
        let bar = &self.config.bar;
        let top = bar.margin_top as i32 + bar.height as i32 + 8;
        let right = bar.margin_sides as i32;
        if self.toasts.is_some() {
            let out_h = self
                .toasts
                .as_ref()
                .map(|t| self.output_size(&t.output).1)
                .unwrap_or(0);
            let t = self.toasts.as_mut().unwrap();
            if t.width != popup::TOAST_W || t.height != height {
                let bottom = (out_h - top - height as i32).max(0);
                t.layer.set_size(popup::TOAST_W, height);
                t.layer.set_margin(0, right, bottom, 0);
                t.layer.commit();
            }
            self.dirty = true;
            return;
        }
        let Some(output) = self.focused_or_first_output() else {
            return;
        };
        let (_, out_h) = self.output_size(&output);
        let bottom = (out_h - top - height as i32).max(0);
        if let Some(surface) = self.create_overlay(
            &output,
            Anchor::BOTTOM | Anchor::RIGHT,
            popup::TOAST_W,
            height,
            (0, right, bottom, 0),
            KeyboardInteractivity::None,
            0,
            "happy-shell-toasts",
        ) {
            self.toasts = Some(surface);
            self.dirty = true;
        }
    }

    fn on_key(&mut self, event: KeyEvent) {
        if self.lock.is_some() {
            self.on_lock_key(event);
            return;
        }
        let mut op = KeyOp::None;
        let mut changed = false;
        if let Some(popup) = self.popup.as_mut() {
            match &mut popup.kind {
                PopupKind::Calendar(state) => match event.keysym {
                    Keysym::Escape => op = KeyOp::Close,
                    Keysym::Left => {
                        state.month_offset -= 1;
                        changed = true;
                    }
                    Keysym::Right => {
                        state.month_offset += 1;
                        changed = true;
                    }
                    _ => {}
                },
                PopupKind::Launcher(state) => {
                    let ctrl_alt = self.modifiers.ctrl || self.modifiers.alt || self.modifiers.logo;
                    match event.keysym {
                        Keysym::Escape => op = KeyOp::Close,
                        Keysym::Return | Keysym::KP_Enter => op = KeyOp::LaunchSelected,
                        Keysym::Left => {
                            state.selected = state.selected.saturating_sub(1);
                            changed = true;
                        }
                        Keysym::Right => {
                            state.selected = state.selected.saturating_add(1);
                            changed = true;
                        }
                        Keysym::Up => {
                            state.selected = state.selected.saturating_sub(popup::LAUNCHER_COLS);
                            changed = true;
                        }
                        Keysym::Down => {
                            state.selected = state.selected.saturating_add(popup::LAUNCHER_COLS);
                            changed = true;
                        }
                        Keysym::Page_Up => {
                            state.selected =
                                state.selected.saturating_sub(popup::LAUNCHER_COLS * 5);
                            changed = true;
                        }
                        Keysym::Page_Down => {
                            state.selected =
                                state.selected.saturating_add(popup::LAUNCHER_COLS * 5);
                            changed = true;
                        }
                        Keysym::Home => {
                            state.selected = 0;
                            changed = true;
                        }
                        Keysym::End => {
                            state.selected = usize::MAX / 2;
                            changed = true;
                        }
                        Keysym::BackSpace => {
                            if state.query.pop().is_some() {
                                state.selected = 0;
                                state.scroll = 0;
                                changed = true;
                            }
                        }
                        _ if !ctrl_alt => {
                            if let Some(text) = &event.utf8 {
                                let printable: String =
                                    text.chars().filter(|c| !c.is_control()).collect();
                                if !printable.is_empty() {
                                    state.query.push_str(&printable);
                                    state.selected = 0;
                                    state.scroll = 0;
                                    changed = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                PopupKind::Power(state) => match event.keysym {
                    Keysym::Escape => op = KeyOp::Close,
                    Keysym::Up => {
                        state.selected = state.selected.saturating_sub(1);
                        changed = true;
                    }
                    Keysym::Down => {
                        state.selected = (state.selected + 1).min(popup::POWER_ITEMS.len() - 1);
                        changed = true;
                    }
                    Keysym::Return | Keysym::KP_Enter => op = KeyOp::PowerSelected,
                    _ => {}
                },
                PopupKind::Network(state) => {
                    if let Some(prompt) = state.password.as_mut() {
                        match event.keysym {
                            Keysym::Escape => {
                                state.password = None;
                                changed = true;
                            }
                            Keysym::Return | Keysym::KP_Enter => op = KeyOp::WifiPasswordSubmit,
                            Keysym::BackSpace => {
                                if prompt.input.pop().is_some() {
                                    changed = true;
                                }
                            }
                            _ => {
                                let ctrl_alt = self.modifiers.ctrl
                                    || self.modifiers.alt
                                    || self.modifiers.logo;
                                if !ctrl_alt {
                                    if let Some(text) = &event.utf8 {
                                        let printable: String =
                                            text.chars().filter(|c| !c.is_control()).collect();
                                        for ch in printable.chars() {
                                            if prompt.input.chars().count()
                                                < popup::WIFI_PASSWORD_MAX
                                            {
                                                prompt.input.push(ch);
                                                changed = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        match event.keysym {
                            Keysym::Escape => op = KeyOp::Close,
                            Keysym::Up => {
                                state.selected = state.selected.saturating_sub(1);
                                changed = true;
                            }
                            Keysym::Down => {
                                state.selected = state.selected.saturating_add(1);
                                changed = true;
                            }
                            Keysym::Home => {
                                state.selected = 0;
                                changed = true;
                            }
                            Keysym::End => {
                                state.selected = usize::MAX / 2;
                                changed = true;
                            }
                            Keysym::Return | Keysym::KP_Enter => op = KeyOp::WifiSelected,
                            _ => {}
                        }
                    }
                }
                PopupKind::TrayMenu(state) => match event.keysym {
                    Keysym::Escape => op = KeyOp::Close,
                    Keysym::Left | Keysym::BackSpace => {
                        if !state.stack.is_empty() {
                            op = KeyOp::TrayMenuBack;
                        }
                    }
                    _ => {}
                },
            }
        }
        if matches!(op, KeyOp::None) {
            if let Some(popup) = self.popup.as_mut() {
                let (w, h) = (popup.surface.width, popup.surface.height);
                if let PopupKind::Launcher(state) = &mut popup.kind {
                    let total = self
                        .apps
                        .as_deref()
                        .map(|apps| launcher::filter(apps, &state.query).len())
                        .unwrap_or(0);
                    let before = (state.selected, state.scroll);
                    popup::launcher_clamp(state, total, w, h);
                    if (state.selected, state.scroll) != before {
                        changed = true;
                    }
                } else if let PopupKind::Network(state) = &mut popup.kind {
                    if state.password.is_none() {
                        let total = self.widgets.wifi.networks.len();
                        let before = (state.selected, state.scroll);
                        popup::network_clamp(state, total, h);
                        if (state.selected, state.scroll) != before {
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.dirty = true;
        }
        match op {
            KeyOp::None => {}
            KeyOp::Close => self.close_popup(),
            KeyOp::LaunchSelected => self.launch_selected(),
            KeyOp::PowerSelected => self.run_power_selected(),
            KeyOp::WifiSelected => self.wifi_selected(),
            KeyOp::WifiPasswordSubmit => self.wifi_password_submit(),
            KeyOp::TrayMenuBack => self.tray_menu_navigate(-1),
        }
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    fn handle_action(&mut self, action: Action) {
        match action {
            Action::FocusWorkspace(id) => niri::focus_workspace(id),
            Action::Run(cmd) => {
                run_detached(&cmd);
                self.refresh_services();
            }
            Action::ToggleBluetooth => {
                run_detached(
                    "if bluetoothctl show 2>/dev/null | grep -q 'Powered: yes'; then bluetoothctl power off; else bluetoothctl power on; fi",
                );
                self.refresh_services();
            }
            Action::TrayCall {
                service,
                path,
                method,
            } => {
                let name = match method {
                    TrayMethod::Activate => "Activate",
                    TrayMethod::ContextMenu => "ContextMenu",
                };
                services::tray::call(service, path, name);
            }
            Action::OpenPopup(request) => self.toggle_popup(request),
            Action::ClosePopup => self.close_popup(),
            Action::WifiToggle => self.send_network(NetworkCommand::WifiToggle),
            Action::WifiScan => self.send_network(NetworkCommand::WifiScan),
            Action::WifiSelect(ssid) => self.wifi_select_ssid(ssid),
            Action::WifiPasswordSubmit => self.wifi_password_submit(),
            Action::WifiPasswordCancel => {
                if let Some(Popup {
                    kind: PopupKind::Network(state),
                    ..
                }) = self.popup.as_mut()
                {
                    if state.password.take().is_some() {
                        self.dirty = true;
                    }
                }
            }
            Action::WifiScroll(delta) => {
                let dims = match self.popup.as_ref() {
                    Some(Popup {
                        surface,
                        kind: PopupKind::Network(_),
                    }) => Some((surface.width, surface.height)),
                    _ => None,
                };
                let total = self.widgets.wifi.networks.len();
                if let Some((_, h)) = dims {
                    if let Some(Popup {
                        kind: PopupKind::Network(state),
                        ..
                    }) = self.popup.as_mut()
                    {
                        if state.password.is_none() {
                            popup::network_scroll(state, total, h, delta);
                            self.dirty = true;
                        }
                    }
                }
            }
            Action::TrayMenu {
                service,
                path,
                anchor_x,
            } => {
                let screen_x = self.config.bar.margin_sides as i32 + anchor_x.round() as i32;
                self.pending_tray_menu_anchor = Some(screen_x);
                if let Some(tx) = &self.update_tx {
                    services::tray::spawn_fetch_menu(service, path, tx.clone());
                }
            }
            Action::LockSubmit => self.submit_lock_password(),
            Action::LockBackground => {
                if let Some(state) = self.lock.as_mut() {
                    if state.ui.power_menu.take().is_some() {
                        self.dirty = true;
                    }
                }
            }
            Action::LockPowerMenu => {
                if let Some(state) = self.lock.as_mut() {
                    state.ui.power_menu = if state.ui.power_menu.is_some() {
                        None
                    } else {
                        Some(0)
                    };
                    self.dirty = true;
                }
            }
            Action::LockPowerCommand(cmd) => {
                if let Some(state) = self.lock.as_mut() {
                    state.ui.power_menu = None;
                }
                self.dirty = true;
                run_detached(&cmd);
            }
            // Session switching only exists in the greetd greeter mode.
            Action::SessionCycle => {}
            Action::TrayMenuNavigate(id) => self.tray_menu_navigate(id),
            Action::TrayMenuClick(id) => {
                if let Some(Popup {
                    kind: PopupKind::TrayMenu(state),
                    ..
                }) = self.popup.as_ref()
                {
                    services::tray::menu_event(
                        state.tree.service.clone(),
                        state.tree.path.clone(),
                        id,
                    );
                }
                self.close_popup();
            }
            Action::CalendarShift(delta) => {
                if let Some(Popup {
                    kind: PopupKind::Calendar(state),
                    ..
                }) = self.popup.as_mut()
                {
                    state.month_offset += delta;
                    self.dirty = true;
                }
            }
            Action::LauncherLaunch(id) => {
                let terminal = self.config.widget("launcher").s_or("terminal", "kitty -e");
                if self.apps.is_none() {
                    self.apps = Some(launcher::load_apps());
                }
                let launched = self
                    .apps
                    .as_deref()
                    .and_then(|apps| apps.iter().find(|a| a.id == id))
                    .map(|app| launcher::launch(app, &terminal))
                    .unwrap_or(false);
                if launched {
                    self.close_popup();
                }
            }
            Action::PowerCommand(cmd) => {
                self.close_popup();
                run_detached(&cmd);
            }
            Action::DismissNotification(id) => services::notifications::close(id),
            Action::RefreshSysMetrics => {
                // One-shot refresh on click; normal 1 s cadence continues.
                self.sys_poller
                    .refresh_now(&mut self.widgets.sys, &self.config);
                self.dirty = true;
            }
            Action::BrightnessStep(delta) => self.adjust_brightness(delta),
            Action::ToggleReading => {
                let next = self.widgets.reading.next();
                self.set_reading_mode(next);
            }
            Action::LauncherScroll(delta) => {
                let dims = match self.popup.as_ref() {
                    Some(Popup {
                        surface,
                        kind: PopupKind::Launcher(_),
                    }) => Some((surface.width, surface.height)),
                    _ => None,
                };
                let total = self.launcher_total();
                if let (Some((w, h)), Some(total)) = (dims, total) {
                    if let Some(Popup {
                        kind: PopupKind::Launcher(state),
                        ..
                    }) = self.popup.as_mut()
                    {
                        popup::launcher_scroll(state, total, w, h, delta);
                        self.dirty = true;
                    }
                }
            }
        }
    }

    fn launcher_total(&self) -> Option<usize> {
        let Some(Popup {
            kind: PopupKind::Launcher(state),
            ..
        }) = self.popup.as_ref()
        else {
            return None;
        };
        let apps = self.apps.as_deref()?;
        Some(launcher::filter(apps, &state.query).len())
    }

    // -----------------------------------------------------------------------
    // Reading mode (warm gamma via wlr-gamma-control)
    // -----------------------------------------------------------------------

    fn set_reading_mode(&mut self, mode: ReadingMode) {
        if self.widgets.reading == mode {
            return;
        }
        self.widgets.reading = mode;
        self.dirty = true;
        // Tear down the previous mode first.
        self.disable_gamma();
        self.destroy_mono_surfaces();
        match mode {
            ReadingMode::Off => {}
            ReadingMode::Warm => {
                self.gamma_disabled = false;
                self.enable_gamma();
            }
            ReadingMode::Mono => self.enable_mono(),
        }
    }

    fn enable_gamma(&mut self) {
        if self.gamma_disabled {
            return;
        }
        let Ok(manager) = self.gamma_manager.get() else {
            eprintln!("happy-shell: wlr-gamma-control is not available on this compositor");
            return;
        };
        let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
        for output in outputs {
            if self.gamma_controls.iter().any(|(o, _)| o == &output) {
                continue;
            }
            let control = manager.get_gamma_control(&output, &self.qh, ());
            self.gamma_controls.push((output, control));
        }
        let _ = self.conn.flush();
    }

    fn disable_gamma(&mut self) {
        for (_, control) in self.gamma_controls.drain(..) {
            control.destroy();
        }
        let _ = self.conn.flush();
    }

    /// Create the transparent fullscreen overlay used by black & white mode.
    fn enable_mono(&mut self) {
        let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
        let existing: Vec<wl_output::WlOutput> = self
            .mono_surfaces
            .iter()
            .map(|m| m.output.clone())
            .collect();
        for output in outputs {
            if existing.contains(&output) {
                continue;
            }
            let surface = self.compositor_state.create_surface(&self.qh);
            let layer = self.layer_shell.create_layer_surface(
                &self.qh,
                surface,
                Layer::Overlay,
                Some("happy-shell-mono"),
                Some(&output),
            );
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_size(0, 0);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_exclusive_zone(-1);
            // Empty input region: all pointer events pass through.
            let region = self
                .compositor_state
                .wl_compositor()
                .create_region(&self.qh, ());
            layer.wl_surface().set_input_region(Some(&region));
            region.destroy();
            layer.commit();
            self.mono_surfaces.push(MonoSurface {
                output,
                layer,
                configured: false,
                _buffer: None,
            });
        }
        let _ = self.conn.flush();
    }

    fn destroy_mono_surfaces(&mut self) {
        if self.mono_surfaces.is_empty() {
            return;
        }
        self.mono_surfaces.clear();
        let _ = self.conn.flush();
    }

    fn apply_gamma(&mut self, control: &ZwlrGammaControlV1, size: u32) {
        if size == 0 || self.widgets.reading != ReadingMode::Warm {
            return;
        }
        let Some(file) = create_ramp_file(size) else {
            return;
        };
        control.set_gamma(file.as_fd());
        let _ = self.conn.flush();
    }

    // -----------------------------------------------------------------------
    // Drawing
    // -----------------------------------------------------------------------

    /// Render and commit new frames for all dirty surfaces.
    pub fn redraw_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        if self.lock.is_some() {
            if self.draw_lock() {
                self.dirty = false;
            }
            return;
        }
        let mut all_ok = true;
        for index in 0..self.bars.len() {
            if !self.draw_bar(index) {
                all_ok = false;
            }
        }
        // Re-evaluate the hovered widget with the fresh hits (values may have
        // changed while hovering), then draw the tooltip overlay.
        self.refresh_tooltip();
        if !self.draw_popup() {
            all_ok = false;
        }
        if !self.draw_tooltip() {
            all_ok = false;
        }
        if !self.draw_osd() {
            all_ok = false;
        }
        if !self.draw_toasts() {
            all_ok = false;
        }
        if all_ok {
            self.dirty = false;
        }
    }

    // -----------------------------------------------------------------------
    // Hover tooltips
    // -----------------------------------------------------------------------

    fn hide_tooltip(&mut self) {
        if self.tooltip.take().is_some() {
            self.dirty = true;
        }
    }

    fn set_hover(&mut self, hover: Option<HoverState>) {
        let changed = match (&self.hover, &hover) {
            (None, None) => false,
            (Some(a), Some(b)) => {
                a.output != b.output || (a.x - b.x).abs() > 0.01 || (a.y - b.y).abs() > 0.01
            }
            _ => true,
        };
        if changed {
            self.hover = hover;
            self.refresh_tooltip();
        }
    }

    /// Update/create/remove the tooltip for the current hover position.
    /// Reuses the existing surface while the pointer stays on the same widget
    /// and the new text fits, so changing values do not recreate layers.
    fn refresh_tooltip(&mut self) {
        if self.lock.is_some() || self.popup.is_some() || self.hover.is_none() {
            self.hide_tooltip();
            return;
        }
        let hover = self.hover.clone().unwrap();
        let (text, center_x, bar_h, bar_w) = {
            let Some(bar) = self.bars.iter().find(|b| b.output == hover.output) else {
                self.hide_tooltip();
                return;
            };
            let Some(hit) = bar.hits.iter().find(|h| h.contains(hover.x, hover.y)) else {
                self.hide_tooltip();
                return;
            };
            let Some(text) = hit.actions.tooltip.clone() else {
                self.hide_tooltip();
                return;
            };
            (
                text,
                self.config.bar.margin_sides as f32 + hit.x + hit.w / 2.0,
                bar.height,
                bar.width,
            )
        };
        let out_w = self
            .output_state
            .info(&hover.output)
            .and_then(|i| i.logical_size)
            .map(|(w, _)| w)
            .unwrap_or((bar_w as i32 + 2 * self.config.bar.margin_sides as i32).max(1));
        // 6 px below the bar. With exclusive_zone = -1 the tooltip ignores
        // the bar's exclusive zone, so this is the real visible gap.
        let top = self.config.bar.margin_top as i32 + bar_h as i32 + 6;
        let font_size = (self.config.bar.font_size as f32 - 1.0).max(10.0);
        let icon_size = if self.config.bar.font_size > 0.0 {
            self.config.bar.icon_size() * font_size / self.config.bar.font_size
        } else {
            font_size
        };
        let text_w = self
            .renderer
            .measure_rich(&text, font_size, icon_size, Weight::NORMAL);
        let want_h = (self.renderer.line_height(font_size) + 10.0)
            .ceil()
            .max(18.0) as u32;
        let want_w = (text_w + 28.0).ceil().max(24.0) as u32;

        if let Some(tip) = self.tooltip.as_ref() {
            let same_anchor = tip.surface.output == hover.output
                && tip.top == top
                && (tip.center_x - center_x).abs() < 0.5;
            if same_anchor && tip.want_h == want_h && want_w <= tip.want_w {
                let changed = tip.text != text;
                if changed {
                    if let Some(tip) = self.tooltip.as_mut() {
                        tip.text = text;
                        self.dirty = true;
                    }
                }
                return;
            }
        }

        self.tooltip = None;
        let left = ((center_x - want_w as f32 / 2.0).round() as i32)
            .clamp(0, (out_w - want_w as i32).max(0));
        if let Some(surface) = self.create_overlay(
            &hover.output,
            Anchor::TOP | Anchor::LEFT,
            want_w,
            want_h,
            (top, 0, 0, left),
            KeyboardInteractivity::None,
            // -1: ignore the bar's exclusive zone so the tooltip sits right
            // below the bar at the requested top margin.
            -1,
            "happy-shell-tooltip",
        ) {
            self.tooltip = Some(TooltipState {
                surface,
                text,
                center_x,
                top,
                want_w,
                want_h,
            });
            self.dirty = true;
        }
    }

    fn draw_tooltip(&mut self) -> bool {
        let Some(tip) = self.tooltip.as_ref() else {
            return true;
        };
        if !tip.surface.configured {
            return true;
        }
        let (w, h) = (tip.surface.width, tip.surface.height);
        if w == 0 || h == 0 {
            return true;
        }
        self.renderer.resize(w, h);
        let pal = &self.config.palette;
        let (rx, ry) = (0.5f32, 0.5f32);
        let (rw, rh) = (w as f32 - 1.0, h as f32 - 1.0);
        let radius = 6.0f32.min(rh / 2.0);
        self.renderer
            .fill_round_rect(rx, ry, rw, rh, radius, pal.surface);
        self.renderer
            .stroke_round_rect(rx, ry, rw, rh, radius, 1.0, pal.border);
        let font_size = (self.config.bar.font_size as f32 - 1.0).max(10.0);
        let icon_size = if self.config.bar.font_size > 0.0 {
            self.config.bar.icon_size() * font_size / self.config.bar.font_size
        } else {
            font_size
        };
        let text_w = self
            .renderer
            .measure_rich(&tip.text, font_size, icon_size, Weight::NORMAL);
        let tx = ((w as f32 - text_w) / 2.0).max(0.0);
        self.renderer.draw_rich(
            tx,
            h as f32 / 2.0,
            &tip.text,
            font_size,
            icon_size,
            Weight::NORMAL,
            pal.fg,
        );
        let tip = self.tooltip.as_mut().unwrap();
        commit_overlay(
            &mut tip.surface,
            &self.renderer,
            &self.shm,
            &self.conn,
            &mut self.exit,
        )
    }

    // -----------------------------------------------------------------------
    // Bottom OSD (volume / brightness)
    // -----------------------------------------------------------------------

    /// Raise/lower the backlight and show the OSD immediately.
    fn adjust_brightness(&mut self, delta: i32) {
        if let Some(pct) = sys::step_backlight(&self.config, delta) {
            self.widgets.sys.backlight_percent = Some(pct);
            self.show_osd(popup::OsdKind::Brightness, pct, false);
            self.dirty = true;
        }
    }

    fn restart_osd_timer(&mut self) {
        self.osd_seq = self.osd_seq.wrapping_add(1);
        let seq = self.osd_seq;
        if let Some(tx) = self.update_tx.clone() {
            let _ = std::thread::Builder::new()
                .name("osd-hide".into())
                .spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1600));
                    let _ = tx.send(Update::OsdExpire(seq));
                });
        }
    }

    /// Show or update the bottom OSD on the focused output. Reuses the same
    /// overlay while it stays visible and resets the 1.6 s auto-hide timer.
    fn show_osd(&mut self, kind: popup::OsdKind, value: u8, muted: bool) {
        if self.lock.is_some() {
            return;
        }
        let Some(output) = self.focused_or_first_output() else {
            return;
        };
        let out_w = self
            .output_state
            .info(&output)
            .and_then(|i| i.logical_size)
            .map(|(w, _)| w)
            .unwrap_or(1920);
        let w = popup::OSD_W;
        let h = popup::OSD_H;
        let left = ((out_w - w as i32) / 2).max(0);
        let mut reuse = false;
        if let Some(osd) = self.osd.as_mut() {
            if osd.surface.output == output {
                osd.kind = kind;
                osd.value = value;
                osd.muted = muted;
                reuse = true;
            }
        }
        if reuse {
            self.dirty = true;
            self.restart_osd_timer();
            return;
        }
        self.osd = None;
        if let Some(surface) = self.create_overlay(
            &output,
            Anchor::BOTTOM | Anchor::LEFT,
            w,
            h,
            (0, 0, popup::OSD_BOTTOM, left),
            KeyboardInteractivity::None,
            -1,
            "happy-shell-osd",
        ) {
            self.osd = Some(OsdState {
                surface,
                kind,
                value,
                muted,
            });
            self.dirty = true;
            self.restart_osd_timer();
        }
    }

    fn draw_osd(&mut self) -> bool {
        let Some(osd) = self.osd.as_ref() else {
            return true;
        };
        if !osd.surface.configured {
            return true;
        }
        let (w, h) = (osd.surface.width, osd.surface.height);
        if w == 0 || h == 0 {
            return true;
        }
        self.renderer.resize(w, h);
        popup::draw_osd(
            &mut self.renderer,
            &self.config,
            osd.kind,
            osd.value,
            osd.muted,
            w,
            h,
        );
        let osd = self.osd.as_mut().unwrap();
        commit_overlay(
            &mut osd.surface,
            &self.renderer,
            &self.shm,
            &self.conn,
            &mut self.exit,
        )
    }

    fn draw_popup(&mut self) -> bool {
        let Some(popup) = self.popup.as_ref() else {
            return true;
        };
        if !popup.surface.configured {
            return true;
        }
        let (w, h) = (popup.surface.width, popup.surface.height);
        if w == 0 || h == 0 {
            return true;
        }
        if matches!(popup.kind, PopupKind::Launcher(_)) && self.apps.is_none() {
            self.apps = Some(launcher::load_apps());
        }
        self.renderer.resize(w, h);
        let hits = {
            let popup = self.popup.as_ref().unwrap();
            match &popup.kind {
                PopupKind::Calendar(state) => {
                    popup::draw_calendar(&mut self.renderer, &self.config, state, w, h)
                }
                PopupKind::Launcher(state) => popup::draw_launcher(
                    &mut self.renderer,
                    &self.config,
                    state,
                    self.apps.as_deref().unwrap_or(&[]),
                    &self.app_icons,
                    w,
                    h,
                ),
                PopupKind::Power(state) => {
                    popup::draw_power(&mut self.renderer, &self.config, state, w, h)
                }
                PopupKind::Network(state) => popup::draw_network(
                    &mut self.renderer,
                    &self.config,
                    state,
                    &self.widgets.wifi,
                    w,
                    h,
                ),
                PopupKind::TrayMenu(state) => {
                    let items = popup::tray_menu_level(&state.tree, &state.stack);
                    popup::draw_tray_menu(
                        &mut self.renderer,
                        &self.config,
                        items,
                        !state.stack.is_empty(),
                        w,
                        h,
                    )
                }
            }
        };
        let popup = self.popup.as_mut().unwrap();
        popup.surface.hits = hits;
        commit_overlay(
            &mut popup.surface,
            &self.renderer,
            &self.shm,
            &self.conn,
            &mut self.exit,
        )
    }

    fn draw_toasts(&mut self) -> bool {
        let Some(t) = self.toasts.as_ref() else {
            return true;
        };
        if !t.configured {
            return true;
        }
        let (w, h) = (t.width, t.height);
        if w == 0 || h == 0 {
            return true;
        }
        self.renderer.resize(w, h);
        let hits = popup::draw_toasts(
            &mut self.renderer,
            &self.config,
            &self.widgets.notifications,
            w,
            h,
        );
        let t = self.toasts.as_mut().unwrap();
        t.hits = hits;
        commit_overlay(t, &self.renderer, &self.shm, &self.conn, &mut self.exit)
    }

    /// Draw one bar. Returns false when the frame could not be submitted right
    /// now (e.g. the compositor still holds both buffers) and should be retried.
    fn draw_bar(&mut self, index: usize) -> bool {
        let Some(bar) = self.bars.get(index) else {
            return true;
        };
        if !bar.configured || bar.width == 0 || bar.height == 0 {
            return true;
        }
        let width = bar.width;
        let height = bar.height;
        let output_name = self.output_name(&bar.output);
        let workspaces: Vec<&Workspace> = match &output_name {
            Some(name) => self.niri.workspaces_on(name),
            None => Vec::new(),
        };

        self.renderer.resize(width, height);
        let hits = bar::draw_bar(
            &mut self.renderer,
            &self.config,
            &self.widgets,
            &workspaces,
            width as f32,
            height as f32,
            &self.last_clock,
        );

        let bar = &mut self.bars[index];
        bar.hits = hits;

        if bar.pool.is_none() || bar.pool_width != width {
            // Two frame slots so a new frame can be drawn while the previous
            // one is still held by the compositor.
            let len = width as usize * height as usize * 4 * 2;
            match SlotPool::new(len, &self.shm) {
                Ok(pool) => {
                    bar.pool = Some(pool);
                    bar.pool_width = width;
                }
                Err(err) => {
                    eprintln!("happy-shell: failed to create shm pool: {err}");
                    return false;
                }
            }
        }

        let stride = (width * 4) as i32;
        let Some(pool) = bar.pool.as_mut() else {
            return false;
        };
        let (buffer, canvas) = match pool.create_buffer(
            width as i32,
            height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) {
            Ok(v) => v,
            Err(err) => {
                // Buffer still busy; retry on the next tick.
                eprintln!("happy-shell: create_buffer failed: {err}");
                return false;
            }
        };

        self.renderer.copy_to_argb(canvas);

        let surface = bar.layer.wl_surface();
        surface.damage_buffer(0, 0, width as i32, height as i32);
        if let Err(err) = buffer.attach_to(surface) {
            eprintln!("happy-shell: buffer attach failed: {err}");
            return false;
        }
        bar.layer.commit();
        if let Err(err) = self.conn.flush() {
            eprintln!("happy-shell: wayland flush failed: {err}");
            self.exit = true;
            return false;
        }
        true
    }
}

/// Render the renderer's pixmap into an overlay surface's shm buffer and commit.
fn commit_overlay(
    surface: &mut OverlaySurface,
    renderer: &Renderer,
    shm: &Shm,
    conn: &Connection,
    exit: &mut bool,
) -> bool {
    let (w, h) = (surface.width, surface.height);
    if surface.pool.is_none() || surface.pool_width != w {
        let len = w as usize * h as usize * 4 * 2;
        match SlotPool::new(len, shm) {
            Ok(pool) => {
                surface.pool = Some(pool);
                surface.pool_width = w;
            }
            Err(err) => {
                eprintln!("happy-shell: overlay pool: {err}");
                return false;
            }
        }
    }
    let stride = (w * 4) as i32;
    let Some(pool) = surface.pool.as_mut() else {
        return false;
    };
    let (buffer, canvas) =
        match pool.create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("happy-shell: overlay buffer: {err}");
                return false;
            }
        };
    renderer.copy_to_argb(canvas);
    let wl_surface = surface.layer.wl_surface();
    wl_surface.damage_buffer(0, 0, w as i32, h as i32);
    if let Err(err) = buffer.attach_to(wl_surface) {
        eprintln!("happy-shell: overlay attach: {err}");
        return false;
    }
    surface.layer.commit();
    if let Err(err) = conn.flush() {
        eprintln!("happy-shell: wayland flush failed: {err}");
        *exit = true;
        return false;
    }
    true
}

fn run_detached(cmd: &str) {
    if let Err(err) = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        eprintln!("happy-shell: failed to run {cmd:?}: {err}");
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _session_lock: SessionLock) {}

    fn finished(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _session_lock: SessionLock,
    ) {
        // The compositor refused the lock or ended it.
        if self.lock.take().is_some() {
            self.dirty = true;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _serial: u32,
    ) {
        let wl = surface.wl_surface();
        let (w, h) = configure.new_size;
        let mut found = false;
        if let Some(state) = self.lock.as_mut() {
            if let Some(s) = state
                .surfaces
                .iter_mut()
                .find(|s| s.surface.wl_surface() == wl)
            {
                s.width = w.max(1);
                s.height = h.max(1);
                s.configured = true;
                found = true;
            }
        }
        if found {
            self.dirty = true;
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.dirty = true;
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.dirty = true;
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.bars.retain(|bar| bar.output != output);
        if let Some(pos) = self.gamma_controls.iter().position(|(o, _)| o == &output) {
            let (_, control) = self.gamma_controls.remove(pos);
            control.destroy();
        }
        self.mono_surfaces.retain(|m| m.output != output);
        self.backdrops.retain(|b| b.output != output);
        if self
            .popup
            .as_ref()
            .is_some_and(|p| p.surface.output == output)
        {
            self.popup = None;
            self.backdrops.clear();
        }
        if self.toasts.as_ref().is_some_and(|t| t.output == output) {
            self.toasts = None;
        }
        if self
            .tooltip
            .as_ref()
            .is_some_and(|t| t.surface.output == output)
        {
            self.tooltip = None;
        }
        if self
            .osd
            .as_ref()
            .is_some_and(|o| o.surface.output == output)
        {
            self.osd = None;
        }
        if self.hover.as_ref().is_some_and(|h| h.output == output) {
            self.hover = None;
        }
        self.dirty = true;
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        if let Some(pos) = self
            .mono_surfaces
            .iter()
            .position(|m| m.layer.wl_surface() == surface)
        {
            self.mono_surfaces.remove(pos);
            return;
        }
        if let Some(pos) = self
            .backdrops
            .iter()
            .position(|b| b.layer.wl_surface() == surface)
        {
            self.backdrops.remove(pos);
            return;
        }
        if self
            .popup
            .as_ref()
            .is_some_and(|p| p.surface.layer.wl_surface() == surface)
        {
            self.popup = None;
            self.backdrops.clear();
            return;
        }
        if self
            .toasts
            .as_ref()
            .is_some_and(|t| t.layer.wl_surface() == surface)
        {
            self.toasts = None;
            return;
        }
        if self
            .tooltip
            .as_ref()
            .is_some_and(|t| t.surface.layer.wl_surface() == surface)
        {
            self.tooltip = None;
            return;
        }
        if self
            .osd
            .as_ref()
            .is_some_and(|o| o.surface.layer.wl_surface() == surface)
        {
            self.osd = None;
            return;
        }
        self.bars.retain(|bar| bar.layer.wl_surface() != surface);
        if self.bars.is_empty() {
            self.exit = true;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let (w, h) = configure.new_size;
        let surface = layer.wl_surface();
        if let Some(idx) = self
            .mono_surfaces
            .iter()
            .position(|m| m.layer.wl_surface() == surface)
        {
            if !self.mono_surfaces[idx].configured {
                // niri applies the backdrop effect over the surface buffer size,
                // so the transparent buffer must match the whole output.
                let (mw, mh) = if w > 0 && h > 0 {
                    (w, h)
                } else {
                    let (ow, oh) = self.output_size(&self.mono_surfaces[idx].output);
                    (ow.max(1) as u32, oh.max(1) as u32)
                };
                let len = mw as usize * mh as usize * 4;
                let shm = &self.shm;
                if let Ok(mut pool) = SlotPool::new(len, shm) {
                    if let Ok((buffer, _canvas)) = pool.create_buffer(
                        mw as i32,
                        mh as i32,
                        (mw * 4) as i32,
                        wl_shm::Format::Argb8888,
                    ) {
                        // The shm buffer is already zero-filled (fully transparent);
                        // leave the sparse pages untouched.
                        if buffer.attach_to(surface).is_ok() {
                            let mono = &mut self.mono_surfaces[idx];
                            mono.configured = true;
                            mono.layer.commit();
                            mono._buffer = Some((pool, buffer));
                        }
                    }
                }
                let _ = self.conn.flush();
            }
            return;
        }
        if let Some(idx) = self
            .backdrops
            .iter()
            .position(|b| b.layer.wl_surface() == surface)
        {
            if self.backdrops[idx]._buffer.is_none() {
                let (bw, bh) = if w > 0 && h > 0 {
                    (w, h)
                } else {
                    let (ow, oh) = self.output_size(&self.backdrops[idx].output);
                    (ow.max(1) as u32, oh.max(1) as u32)
                };
                let len = bw as usize * bh as usize * 4;
                if let Ok(mut pool) = SlotPool::new(len + 64, &self.shm) {
                    if let Ok((buffer, _canvas)) = pool.create_buffer(
                        bw as i32,
                        bh as i32,
                        (bw * 4) as i32,
                        wl_shm::Format::Argb8888,
                    ) {
                        // Zero-filled sparse buffer: fully transparent, no pages
                        // are dirtied, so this click catcher costs ~0 RAM.
                        if buffer.attach_to(surface).is_ok() {
                            let bd = &mut self.backdrops[idx];
                            bd.layer.commit();
                            bd._buffer = Some((pool, buffer));
                        }
                    }
                }
                let _ = self.conn.flush();
            }
            return;
        }
        let bar_height = if h > 0 { h } else { self.config.bar.height };
        let bar_width = if w > 0 { w } else { self.fallback_width() };
        if let Some(bar) = self
            .bars
            .iter_mut()
            .find(|b| b.layer.wl_surface() == surface)
        {
            bar.height = bar_height;
            bar.width = bar_width;
            bar.configured = true;
            self.dirty = true;
            return;
        }
        if let Some(popup) = self
            .popup
            .as_mut()
            .filter(|p| p.surface.layer.wl_surface() == surface)
        {
            let s = &mut popup.surface;
            if w > 0 {
                s.width = w;
            }
            if h > 0 {
                s.height = h;
            }
            s.configured = true;
            self.dirty = true;
            return;
        }
        if let Some(t) = self
            .toasts
            .as_mut()
            .filter(|t| t.layer.wl_surface() == surface)
        {
            if w > 0 {
                t.width = w;
            }
            if h > 0 {
                t.height = h;
            }
            t.configured = true;
            self.dirty = true;
            return;
        }
        if let Some(tip) = self
            .tooltip
            .as_mut()
            .filter(|t| t.surface.layer.wl_surface() == surface)
        {
            let s = &mut tip.surface;
            if w > 0 {
                s.width = w;
            }
            if h > 0 {
                s.height = h;
            }
            s.configured = true;
            self.dirty = true;
            return;
        }
        if let Some(osd) = self
            .osd
            .as_mut()
            .filter(|o| o.surface.layer.wl_surface() == surface)
        {
            let s = &mut osd.surface;
            if w > 0 {
                s.width = w;
            }
            if h > 0 {
                s.height = h;
            }
            s.configured = true;
            self.dirty = true;
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(err) => eprintln!("happy-shell: failed to get pointer: {err}"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(err) => eprintln!("happy-shell: failed to get keyboard: {err}"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(pointer) = self.pointer.take() {
                pointer.release();
            }
        }
        if capability == Capability::Keyboard {
            if let Some(keyboard) = self.keyboard.take() {
                keyboard.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.on_key(event);
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.on_key(event);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        enum Target<'a> {
            Bar(&'a BarSurface),
            Popup(&'a Popup),
            Backdrop,
            Toasts(&'a OverlaySurface),
            Lock(&'a LockSurface),
        }

        let mut actions: Vec<Action> = Vec::new();
        let mut clicked_bar = false;
        let mut active_output: Option<wl_output::WlOutput> = None;
        let mut hover_change: Option<Option<HoverState>> = None;

        for event in events {
            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            let target = if let Some(bar) = self
                .bars
                .iter()
                .find(|b| b.layer.wl_surface() == &event.surface)
            {
                Some(Target::Bar(bar))
            } else if let Some(p) = self
                .popup
                .as_ref()
                .filter(|p| p.surface.layer.wl_surface() == &event.surface)
            {
                Some(Target::Popup(p))
            } else if self
                .backdrops
                .iter()
                .any(|b| b.layer.wl_surface() == &event.surface)
            {
                Some(Target::Backdrop)
            } else {
                self.toasts
                    .as_ref()
                    .filter(|t| t.layer.wl_surface() == &event.surface)
                    .map(Target::Toasts)
                    .or_else(|| {
                        self.lock.as_ref().and_then(|l| {
                            l.surfaces
                                .iter()
                                .find(|s| s.surface.wl_surface() == &event.surface)
                                .map(Target::Lock)
                        })
                    })
            };
            let Some(target) = target else {
                continue;
            };
            let (hits, output) = match &target {
                Target::Bar(b) => (b.hits.as_slice(), b.output.clone()),
                Target::Popup(p) => (p.surface.hits.as_slice(), p.surface.output.clone()),
                Target::Backdrop => {
                    if matches!(event.kind, PointerEventKind::Press { .. }) {
                        actions.push(Action::ClosePopup);
                    }
                    continue;
                }
                Target::Toasts(t) => (t.hits.as_slice(), t.output.clone()),
                Target::Lock(s) => (s.hits.as_slice(), s.output.clone()),
            };
            if matches!(event.kind, PointerEventKind::Press { .. }) {
                active_output = Some(output.clone());
                if matches!(target, Target::Bar(_)) {
                    clicked_bar = true;
                }
            }
            if matches!(target, Target::Bar(_)) {
                match &event.kind {
                    PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                        hover_change = Some(Some(HoverState {
                            output: output.clone(),
                            x,
                            y,
                        }));
                    }
                    PointerEventKind::Leave { .. } => {
                        hover_change = Some(None);
                    }
                    _ => {}
                }
            }
            let hit_action = |pick: &dyn Fn(&Hit) -> Option<&Action>| -> Option<Action> {
                hits.iter()
                    .filter(|h| h.contains(x, y))
                    .find_map(|h| pick(h).cloned())
            };
            let action = match &event.kind {
                PointerEventKind::Press { button, .. } => {
                    if *button == BTN_LEFT {
                        hit_action(&|h| h.actions.click.as_ref())
                    } else if *button == BTN_RIGHT {
                        hit_action(&|h| h.actions.right_click.as_ref())
                    } else {
                        None
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let step = if vertical.value120 != 0 {
                        vertical.value120
                    } else {
                        vertical.discrete * 120
                    };
                    if step == 0 {
                        None
                    } else if step > 0 {
                        hit_action(&|h| h.actions.scroll_down.as_ref())
                    } else {
                        hit_action(&|h| h.actions.scroll_up.as_ref())
                    }
                }
                _ => None,
            };
            if let Some(action) = action {
                actions.push(action);
            }
        }

        if let Some(output) = active_output {
            self.active_output = Some(output);
        }
        if let Some(change) = hover_change {
            self.set_hover(change);
        }
        // Clicking the bar dismisses an open popup first, unless the click is
        // itself an OpenPopup action (the clock toggles its calendar).
        if clicked_bar
            && self.popup.is_some()
            && !actions.iter().any(|a| matches!(a, Action::OpenPopup(_)))
        {
            self.close_popup();
        }
        for action in actions {
            self.handle_action(action);
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(App);
delegate_dispatch2!(App);

/// Warm gamma ramp for reading mode: red untouched, green and blue damped.
fn create_ramp_file(size: u32) -> Option<std::fs::File> {
    use std::io::Write;
    const FACTORS: [f32; 3] = [1.0, 0.84, 0.63];
    let n = size as usize;
    let mut data = Vec::with_capacity(n * 6);
    for factor in FACTORS {
        for i in 0..n {
            let t = i as f32 / (n.saturating_sub(1).max(1)) as f32;
            let v = (t * 65535.0 * factor).round().clamp(0.0, 65535.0) as u16;
            data.extend_from_slice(&v.to_ne_bytes());
        }
    }
    let path = format!("/dev/shm/happy-shell-gamma-{}", std::process::id());
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .ok()?;
    file.write_all(&data).ok()?;
    file.flush().ok()?;
    // niri reads the table from the current file offset, so rewind first.
    file.seek(SeekFrom::Start(0)).ok()?;
    let _ = fs::remove_file(&path);
    Some(file)
}

impl Dispatch2<ZwlrGammaControlManagerV1, App> for () {
    fn event(
        &self,
        _app: &mut App,
        _manager: &ZwlrGammaControlManagerV1,
        _event: <ZwlrGammaControlManagerV1 as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<ZwlrGammaControlV1, App> for () {
    fn event(
        &self,
        app: &mut App,
        control: &ZwlrGammaControlV1,
        event: <ZwlrGammaControlV1 as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
        match event {
            GammaControlEvent::GammaSize { size } => app.apply_gamma(control, size),
            GammaControlEvent::Failed => {
                eprintln!("happy-shell: gamma control failed; reading mode disabled");
                app.gamma_controls.retain(|(_, c)| c != control);
                app.gamma_disabled = true;
                if app.widgets.reading == ReadingMode::Warm {
                    app.widgets.reading = ReadingMode::Off;
                    app.dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch2<wl_region::WlRegion, App> for () {
    fn event(
        &self,
        _app: &mut App,
        _region: &wl_region::WlRegion,
        _event: <wl_region::WlRegion as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
    }
}
