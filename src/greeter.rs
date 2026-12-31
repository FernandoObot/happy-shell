//! Minimal greetd greeter mode (`happy-shell greeter`).
//!
//! Runs as the unprivileged greeter user inside a bare niri session and shows
//! the same GNOME-style login UI as the lock screen. Unlike the full shell it
//! starts no bar, tray, D-Bus services, notification server or niri IPC
//! thread.
//!
//! Memory layout: the dimmed wallpaper is a static full-output ROOT layer
//! surface painted once, while the UI lives on three small transparent layer
//! surfaces (top bar strip, center block, power menu) with their own tiny
//! double-buffered shm pools. Redrawing a keystroke therefore only allocates
//! and uploads a few hundred KB instead of a full 1080p frame, and niri's
//! buffer retention never blocks updates.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use calloop::channel;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopSignal};
use cosmic_text::Weight;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tiny_skia::Pixmap;

use crate::bar::{Action, Hit};
use crate::config::{Config, Rgba};
use crate::greetd::{self, GreetError};
use crate::lock::{self, LockStatus, LockUi, UserInfo};
use crate::render::Renderer;
use crate::sessions::{self, Session};
use crate::wallpaper;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// Config used when the greeter is launched without --config.
const SYSTEM_GREETER_CONFIG: &str = "/etc/greetd/happy-shell.kdl";

enum GreetEvent {
    Done(Result<(), GreetError>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceKind {
    Background,
    Bar,
    Center,
    Session,
    Menu,
}

struct GreeterSurface {
    output: wl_output::WlOutput,
    output_name: Option<String>,
    kind: SurfaceKind,
    layer: LayerSurface,
    /// Output logical size: coordinate space of draw_lock_screen().
    screen_w: u32,
    screen_h: u32,
    /// Logical position of this surface on the output (0,0 for bg and bar).
    origin_x: u32,
    origin_y: u32,
    /// Size to use when configure reports 0 (stretch axes).
    fallback_w: u32,
    fallback_h: u32,
    width: u32,
    height: u32,
    configured: bool,
    pool: Option<SlotPool>,
    pool_w: u32,
    pool_h: u32,
    frames: u64,
    /// Avatar (Center surface only).
    avatar: Option<Pixmap>,
    avatar_h: u32,
    hits: Vec<Hit>,
}

/// Integer geometry of the small UI surfaces for one output.
#[derive(Debug, Clone, Copy)]
struct GreeterLayout {
    bar_h: u32,
    center_x: u32,
    center_y: u32,
    center_w: u32,
    center_h: u32,
    menu_x: u32,
    menu_y: u32,
    menu_w: u32,
    menu_h: u32,
    /// Small surface holding the session-switch pill (only with 2+ sessions).
    session: Option<(u32, u32, u32, u32)>,
}

struct Greeter {
    conn: Connection,
    qh: QueueHandle<Greeter>,
    registry_state: RegistryState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    seat_state: SeatState,
    output_state: OutputState,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    modifiers: Modifiers,
    surfaces: Vec<GreeterSurface>,
    ui: LockUi,
    config: Config,
    renderer: Renderer,
    /// Installed desktop sessions (`.desktop` files) and the selected one.
    sessions: Vec<Session>,
    session_idx: usize,
    greetd_sock: PathBuf,
    update_tx: channel::Sender<GreetEvent>,
    dirty: bool,
    exit_ok: bool,
    loop_signal: LoopSignal,
}

fn load_config(explicit: Option<&Path>) -> Result<Config> {
    if let Some(path) = explicit {
        return Config::load(Some(path));
    }
    let system = Path::new(SYSTEM_GREETER_CONFIG);
    if system.is_file() {
        return Config::load(Some(system));
    }
    Config::load(None)
}

fn resolve_user(config: &Config) -> Result<UserInfo> {
    if let Some(name) = config.greeter.user.as_deref() {
        return lock::passwd_user(name)
            .with_context(|| format!("greeter user {name:?} not found in /etc/passwd"));
    }
    lock::default_regular_user().context(
        "no regular user found in /etc/passwd; set `greeter { user \"name\" }` in the config",
    )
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
        eprintln!("happy-shell greeter: failed to run {cmd:?}: {err}");
    }
}

/// Run the greeter until the login succeeds or the compositor closes it.
pub fn run(config_path: Option<&Path>) -> Result<()> {
    // Keep large temporary allocations (decoded wallpapers, full frames) on
    // mmap so they are returned to the OS as soon as they are dropped instead
    // of growing glibc's heap arena.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 256 * 1024);
    }
    let config = load_config(config_path)?;
    let user = resolve_user(&config)?;
    let sessions = sessions::discover_sessions();
    let last_session =
        sessions::last_session_path().and_then(|p| sessions::read_last_session_from(&p));
    let session_idx =
        sessions::choose_initial(&sessions, &config.greeter.session, last_session.as_deref());

    let greetd_sock = std::env::var_os("GREETD_SOCK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .context("GREETD_SOCK is not set; the greeter must be started by greetd")?;
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland; the greeter must run inside a compositor")?;
    let (globals, event_queue) =
        registry_queue_init::<Greeter>(&conn).context("failed to initialize Wayland registry")?;
    let qh = event_queue.handle();

    let compositor_state =
        CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("wlr-layer-shell-unstable-v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;
    let seat_state = SeatState::new(&globals, &qh);
    let output_state = OutputState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);
    let renderer = Renderer::new(&config.bar.font, &config.bar.icon_font);

    let mut event_loop: EventLoop<Greeter> =
        EventLoop::try_new().context("failed to create event loop")?;
    let loop_signal = event_loop.get_signal();
    let handle = event_loop.handle();
    let (update_tx, update_rx) = channel::channel::<GreetEvent>();

    let ui = LockUi::new(user.username.clone(), user.full_name.clone());
    let mut greeter = Greeter {
        conn: conn.clone(),
        qh: qh.clone(),
        registry_state,
        compositor_state,
        layer_shell,
        shm,
        seat_state,
        output_state,
        pointer: None,
        keyboard: None,
        modifiers: Modifiers::default(),
        surfaces: Vec::new(),
        ui,
        config,
        renderer,
        sessions,
        session_idx,
        greetd_sock,
        update_tx,
        dirty: true,
        exit_ok: false,
        loop_signal,
    };

    // Wayland events (configure, input, outputs...).
    let wayland_source = WaylandSource::new(conn.clone(), event_queue);
    handle
        .insert_source(wayland_source, |(), queue, greeter: &mut Greeter| {
            let dispatched = queue.dispatch_pending(greeter)?;
            greeter.sync_surfaces();
            greeter.redraw_if_dirty();
            Ok(dispatched)
        })
        .map_err(|err| anyhow!("failed to insert Wayland source: {err:?}"))?;

    // Result of the greetd authentication thread.
    handle
        .insert_source(update_rx, |event, _, greeter: &mut Greeter| {
            if let channel::Event::Msg(event) = event {
                greeter.on_greet_event(event);
            }
        })
        .map_err(|err| anyhow!("failed to insert greetd channel: {err:?}"))?;

    // 1 Hz clock tick (redraws only when the minute changes).
    let timer = Timer::from_duration(Duration::from_secs(1));
    handle
        .insert_source(timer, |_instant, _, greeter: &mut Greeter| {
            greeter.on_tick();
            greeter.redraw_if_dirty();
            TimeoutAction::ToDuration(Duration::from_secs(1))
        })
        .map_err(|err| anyhow!("failed to insert timer: {err:?}"))?;

    event_loop
        .run(None, &mut greeter, |_| {})
        .context("event loop error")?;
    if greeter.exit_ok {
        Ok(())
    } else {
        Err(anyhow!("greeter closed before login"))
    }
}

/// Compute the UI rectangles for an output of size `w` x `h`, matching the
/// constants used by draw_lock_screen(). The menu rectangle includes a small
/// padding so rounded corners/antialiasing are not clipped.
fn layout_for(
    renderer: &mut Renderer,
    cfg: &Config,
    ui: &LockUi,
    w: u32,
    h: u32,
    session_names: &[String],
) -> GreeterLayout {
    let (wf, hf) = (w as f32, h as f32);
    let s = (hf / 1080.0).clamp(0.8, 1.6);
    let fs = (cfg.bar.font_size as f32 * s).max(10.0);
    let bar_h = ((42.0 * s).round() as u32).max(1).min(h);
    let avatar_d = lock::avatar_size(h) as f32;
    let avatar_cy = hf * 0.365;
    let name_cy = avatar_cy + avatar_d / 2.0 + 30.0 * s;
    let field_w = (340.0 * s).clamp(260.0, wf * 0.6);
    let field_y = name_cy + 24.0 * s;
    let field_h = 46.0 * s;
    let status_cy = field_y + field_h + 22.0 * s;

    let name_w = renderer
        .measure_text(&ui.full_name, fs + 2.0, Weight::BOLD)
        .min(wf * 0.8);
    let content_w = name_w.max(field_w).max(320.0 * s).max(avatar_d);
    let center_w = (content_w + 32.0 * s).ceil().clamp(1.0, wf) as u32;
    let center_x = ((wf - center_w as f32) / 2.0).floor().clamp(0.0, wf) as u32;
    let center_y = (avatar_cy - avatar_d / 2.0 - 8.0 * s)
        .floor()
        .max(bar_h as f32 + 1.0)
        .min(hf) as u32;
    let center_bottom = (status_cy + fs * 0.9 + 10.0 * s).ceil().min(hf) as u32;
    let center_h = center_bottom
        .saturating_sub(center_y)
        .clamp(1, h.saturating_sub(center_y).max(1));

    // Session-switch pill centered just below the center block (only shown
    // when more than one desktop session is installed).
    let session = if session_names.len() > 1 {
        let pw = lock::session_pill_width(renderer, cfg, session_names, s);
        let ph = lock::session_pill_height(s);
        let px = ((wf - pw) / 2.0).floor().clamp(0.0, wf);
        let py = (center_bottom as f32 + 6.0 * s).floor().clamp(0.0, hf);
        let sx = (px - 4.0).floor().clamp(0.0, wf);
        let sy = (py - 4.0).floor().clamp(0.0, hf);
        let ex = (px + pw + 4.0).ceil().clamp(0.0, wf);
        let ey = (py + ph + 4.0).ceil().clamp(0.0, hf);
        if ex > sx && ey > sy {
            Some((sx as u32, sy as u32, (ex - sx) as u32, (ey - sy) as u32))
        } else {
            None
        }
    } else {
        None
    };

    // Power menu (top right, under the power button) plus 4 px padding.
    let menu_w = 214.0 * s;
    let row_h = 38.0 * s;
    let pad = 6.0 * s;
    let menu_h = pad * 2.0 + row_h * 3.0;
    let menu_x_f = (wf - 12.0 * s - menu_w).max(8.0);
    let menu_y_f = bar_h as f32 + 8.0 * s;
    let menu_x = (menu_x_f - 4.0).floor().clamp(0.0, wf) as u32;
    let menu_y = (menu_y_f - 4.0).floor().clamp(0.0, hf) as u32;
    let menu_w = ((menu_w + 8.0).ceil() as u32).clamp(1, w.saturating_sub(menu_x).max(1));
    let menu_h = ((menu_h + 8.0).ceil() as u32).clamp(1, h.saturating_sub(menu_y).max(1));

    GreeterLayout {
        bar_h,
        center_x,
        center_y,
        center_w,
        center_h,
        menu_x,
        menu_y,
        menu_w,
        menu_h,
        session,
    }
}

impl Greeter {
    fn output_name(&self, output: &wl_output::WlOutput) -> Option<String> {
        self.output_state
            .info(output)
            .and_then(|info| info.name.clone())
            .filter(|name| !name.is_empty())
    }

    #[allow(clippy::too_many_arguments)]
    fn add_surface(
        &mut self,
        output: &wl_output::WlOutput,
        output_name: &Option<String>,
        kind: SurfaceKind,
        layer_kind: Layer,
        anchor: Anchor,
        size: (u32, u32),
        margins: (i32, i32, i32, i32),
        keyboard: KeyboardInteractivity,
        namespace: &'static str,
        origin: (u32, u32),
        fallback: (u32, u32),
        screen: (u32, u32),
    ) {
        let surface = self.compositor_state.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            layer_kind,
            Some(namespace),
            Some(output),
        );
        layer.set_anchor(anchor);
        layer.set_size(size.0, size.1);
        // set_margin(top, right, bottom, left)
        layer.set_margin(margins.0, margins.1, margins.2, margins.3);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(keyboard);
        // Initial commit without a buffer so the compositor sends configure.
        layer.commit();
        self.surfaces.push(GreeterSurface {
            output: output.clone(),
            output_name: output_name.clone(),
            kind,
            layer,
            screen_w: screen.0,
            screen_h: screen.1,
            origin_x: origin.0,
            origin_y: origin.1,
            fallback_w: fallback.0,
            fallback_h: fallback.1,
            width: 0,
            height: 0,
            configured: false,
            pool: None,
            pool_w: 0,
            pool_h: 0,
            frames: 0,
            avatar: None,
            avatar_h: 0,
            hits: Vec::new(),
        });
    }

    fn create_output_surfaces(
        &mut self,
        output: &wl_output::WlOutput,
        output_name: &Option<String>,
        w: u32,
        h: u32,
    ) {
        let session_names: Vec<String> = self.sessions.iter().map(|s| s.name.clone()).collect();
        let layout = layout_for(
            &mut self.renderer,
            &self.config,
            &self.ui,
            w,
            h,
            &session_names,
        );
        // Static dimmed wallpaper (or solid shell colour) under everything.
        self.add_surface(
            output,
            output_name,
            SurfaceKind::Background,
            Layer::Background,
            Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            (0, 0),
            (0, 0, 0, 0),
            KeyboardInteractivity::None,
            "happy-shell-greeter-bg",
            (0, 0),
            (w, h),
            (w, h),
        );
        // Top bar strip: clock + power button.
        self.add_surface(
            output,
            output_name,
            SurfaceKind::Bar,
            Layer::Overlay,
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            (0, layout.bar_h),
            (0, 0, 0, 0),
            KeyboardInteractivity::None,
            "happy-shell-greeter-bar",
            (0, 0),
            (w, layout.bar_h),
            (w, h),
        );
        // Center block: avatar, name, password field, status line. This is
        // the surface that takes exclusive keyboard focus.
        self.add_surface(
            output,
            output_name,
            SurfaceKind::Center,
            Layer::Overlay,
            Anchor::TOP | Anchor::LEFT,
            (layout.center_w, layout.center_h),
            (layout.center_y as i32, 0, 0, layout.center_x as i32),
            KeyboardInteractivity::Exclusive,
            "happy-shell-greeter-center",
            (layout.center_x, layout.center_y),
            (layout.center_w, layout.center_h),
            (w, h),
        );
        // Session-switch pill (transparent padding; only with 2+ sessions).
        if let Some((sx, sy, sw, sh)) = layout.session {
            self.add_surface(
                output,
                output_name,
                SurfaceKind::Session,
                Layer::Overlay,
                Anchor::TOP | Anchor::LEFT,
                (sw, sh),
                (sy as i32, 0, 0, sx as i32),
                KeyboardInteractivity::None,
                "happy-shell-greeter-session",
                (sx, sy),
                (sw, sh),
                (w, h),
            );
        }
        // Power menu drop-down (transparent until opened).
        self.add_surface(
            output,
            output_name,
            SurfaceKind::Menu,
            Layer::Overlay,
            Anchor::TOP | Anchor::LEFT,
            (layout.menu_w, layout.menu_h),
            (layout.menu_y as i32, 0, 0, layout.menu_x as i32),
            KeyboardInteractivity::None,
            "happy-shell-greeter-menu",
            (layout.menu_x, layout.menu_y),
            (layout.menu_w, layout.menu_h),
            (w, h),
        );
    }

    /// Keep one background + bar + center + menu surface per connected output.
    fn sync_surfaces(&mut self) {
        let outputs: Vec<wl_output::WlOutput> = self.output_state.outputs().collect();
        self.surfaces.retain(|s| outputs.contains(&s.output));

        let mut infos: Vec<(wl_output::WlOutput, Option<String>, Option<(u32, u32)>)> = Vec::new();
        for output in &outputs {
            let name = self.output_name(output);
            let size = self
                .output_state
                .info(output)
                .and_then(|info| info.logical_size)
                .map(|(w, h)| (w.max(1) as u32, h.max(1) as u32));
            infos.push((output.clone(), name, size));
        }

        // Rebuild all surfaces of an output whose logical size changed.
        let mut stale: Vec<wl_output::WlOutput> = Vec::new();
        for (output, _, size) in &infos {
            let Some((w, h)) = size else {
                continue;
            };
            if let Some(s) = self.surfaces.iter().find(|s| &s.output == output) {
                if s.screen_w != *w || s.screen_h != *h {
                    stale.push(output.clone());
                }
            }
        }
        for output in &stale {
            self.surfaces.retain(|s| &s.output != output);
        }

        for (output, name, size) in infos {
            let Some((w, h)) = size else {
                continue;
            };
            if self.surfaces.iter().any(|s| s.output == output) {
                continue;
            }
            self.create_output_surfaces(&output, &name, w, h);
        }
    }

    fn on_tick(&mut self) {
        if self.ui.refresh_clock() {
            self.dirty = true;
        }
    }

    fn submit_password(&mut self) {
        if self.ui.password.is_empty() || self.ui.status == LockStatus::Checking {
            return;
        }
        self.ui.status = LockStatus::Checking;
        let password = std::mem::take(&mut self.ui.password);
        let username = self.ui.username.clone();
        let socket = self.greetd_sock.clone();
        let (cmd, env) = match self.sessions.get(self.session_idx) {
            Some(session) => (session.exec.clone(), session.start_env()),
            None => (vec![self.config.greeter.session.clone()], Vec::new()),
        };
        let tx = self.update_tx.clone();
        self.dirty = true;
        let spawned = std::thread::Builder::new()
            .name("greetd-auth".into())
            .spawn(move || {
                let result = greetd::login(&socket, &username, &password, &cmd, &env);
                let _ = tx.send(GreetEvent::Done(result));
            });
        if let Err(err) = spawned {
            eprintln!("happy-shell greeter: failed to spawn auth thread: {err}");
            self.ui.status = LockStatus::Error("No se pudo iniciar sesión".into());
            self.ui.password.clear();
        }
    }

    fn on_greet_event(&mut self, event: GreetEvent) {
        match event {
            GreetEvent::Done(Ok(())) => {
                // greetd accepted start_session: show the final frame, flush,
                // and exit cleanly so niri can quit and greetd starts the session.
                self.ui.password.clear();
                self.ui.status = LockStatus::Checking;
                self.dirty = true;
                self.redraw_if_dirty();
                let _ = self.conn.flush();
                self.exit_ok = true;
                self.loop_signal.stop();
            }
            GreetEvent::Done(Err(GreetError::Auth)) => {
                self.ui.status = LockStatus::Error("Contraseña incorrecta".into());
                self.ui.password.clear();
                self.dirty = true;
                self.redraw_if_dirty();
            }
            GreetEvent::Done(Err(GreetError::Failed(msg))) => {
                eprintln!("happy-shell greeter: {msg}");
                self.ui.status = LockStatus::Error("No se pudo iniciar sesión".into());
                self.ui.password.clear();
                self.dirty = true;
                self.redraw_if_dirty();
            }
        }
    }

    fn on_key(&mut self, event: KeyEvent) {
        enum Op {
            None,
            Submit,
            Power(String),
        }
        let mut op = Op::None;
        let mut changed = false;
        if let Some(sel) = self.ui.power_menu {
            match event.keysym {
                Keysym::Escape => {
                    self.ui.power_menu = None;
                    changed = true;
                }
                Keysym::Up => {
                    self.ui.power_menu = Some(sel.saturating_sub(1));
                    changed = true;
                }
                Keysym::Down => {
                    self.ui.power_menu = Some((sel + 1).min(lock::LOCK_POWER_ITEMS.len() - 1));
                    changed = true;
                }
                Keysym::Return | Keysym::KP_Enter => {
                    let key = lock::LOCK_POWER_ITEMS[sel.min(lock::LOCK_POWER_ITEMS.len() - 1)].0;
                    op = Op::Power(lock::lock_power_command(&self.config, key));
                }
                _ => {}
            }
        } else {
            let ctrl_alt = self.modifiers.ctrl || self.modifiers.alt || self.modifiers.logo;
            match event.keysym {
                Keysym::Tab if !ctrl_alt => self.cycle_session(1),
                Keysym::ISO_Left_Tab if !ctrl_alt => self.cycle_session(-1),
                Keysym::Return | Keysym::KP_Enter => op = Op::Submit,
                Keysym::BackSpace => {
                    self.ui.backspace();
                    changed = true;
                }
                _ if !ctrl_alt => {
                    if let Some(text) = &event.utf8 {
                        for c in text.chars() {
                            if !c.is_control() {
                                self.ui.type_char(c);
                                changed = true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if changed {
            self.dirty = true;
        }
        match op {
            Op::None => {}
            Op::Submit => self.submit_password(),
            Op::Power(cmd) => run_detached(&cmd),
        }
    }

    /// Switch to the next/previous installed desktop session.
    fn cycle_session(&mut self, delta: i32) {
        if self.sessions.len() <= 1 || self.ui.status == LockStatus::Checking {
            return;
        }
        let n = self.sessions.len() as i32;
        self.session_idx = (self.session_idx as i32 + delta).rem_euclid(n) as usize;
        if let Some(path) = sessions::last_session_path() {
            if let Some(session) = self.sessions.get(self.session_idx) {
                sessions::write_last_session_to(&path, &session.id);
            }
        }
        self.dirty = true;
    }

    fn handle_action(&mut self, action: Action) {
        match action {
            Action::LockSubmit => self.submit_password(),
            Action::SessionCycle => self.cycle_session(1),
            Action::LockBackground => {
                if self.ui.power_menu.take().is_some() {
                    self.dirty = true;
                }
            }
            Action::LockPowerMenu => {
                self.ui.power_menu = if self.ui.power_menu.is_some() {
                    None
                } else {
                    Some(0)
                };
                self.dirty = true;
            }
            Action::LockPowerCommand(cmd) => {
                self.ui.power_menu = None;
                self.dirty = true;
                run_detached(&cmd);
            }
            _ => {}
        }
    }

    fn redraw_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        if self.draw() {
            self.dirty = false;
        }
    }

    /// Redraw pending surfaces. The background is painted once; UI surfaces
    /// are small transparent buffers redrawn on each change.
    fn draw(&mut self) -> bool {
        let mut all_ok = true;
        let mut any_drawn = false;
        let session_name = self
            .sessions
            .get(self.session_idx)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        for s in self.surfaces.iter_mut() {
            if !s.configured || s.width == 0 || s.height == 0 {
                continue;
            }
            let res = match s.kind {
                SurfaceKind::Background => {
                    if s.frames > 0 {
                        continue;
                    }
                    draw_background(&self.config, &self.shm, s)
                }
                SurfaceKind::Session => draw_session_surface(
                    &mut self.renderer,
                    &self.config,
                    &session_name,
                    &self.shm,
                    s,
                ),
                _ => draw_ui(&mut self.renderer, &self.config, &self.ui, &self.shm, s),
            };
            match res {
                Ok(()) => any_drawn = true,
                Err(err) => {
                    eprintln!("happy-shell greeter: {err}");
                    all_ok = false;
                }
            }
        }
        if any_drawn {
            if let Err(err) = self.conn.flush() {
                eprintln!("happy-shell greeter: wayland flush failed: {err}");
                self.loop_signal.stop();
                return false;
            }
        }
        all_ok
    }
}

fn ensure_pool(s: &mut GreeterSurface, shm: &Shm, w: u32, h: u32) -> Result<(), String> {
    if s.pool.is_none() || s.pool_w != w || s.pool_h != h {
        let len = w as usize * h as usize * 4;
        s.pool =
            Some(SlotPool::new(len + 64, shm).map_err(|e| format!("shm pool ({}x{}): {e}", w, h))?);
        s.pool_w = w;
        s.pool_h = h;
    }
    Ok(())
}

fn fill_argb_solid(dst: &mut [u8], c: Rgba) {
    for px in dst.chunks_exact_mut(4) {
        px[0] = c.b;
        px[1] = c.g;
        px[2] = c.r;
        px[3] = c.a;
    }
}

/// Paint the static background surface once: dimmed wallpaper (PNG/JPEG) or
/// the plain solid shell colour.
fn draw_background(cfg: &Config, shm: &Shm, s: &mut GreeterSurface) -> Result<(), String> {
    let (w, h) = (s.width, s.height);
    let full_bg = wallpaper::greeter_background(&cfg.lock, s.output_name.as_deref())
        .and_then(|path| lock::load_wallpaper(&path, w, h));
    ensure_pool(s, shm, w, h)?;
    let pool = s.pool.as_mut().ok_or("missing shm pool")?;
    let (buffer, canvas) = pool
        .create_buffer(w as i32, h as i32, (w * 4) as i32, wl_shm::Format::Argb8888)
        .map_err(|e| format!("background buffer: {e}"))?;
    match &full_bg {
        Some(bg) => {
            let src = bg.data();
            let len = src.len().min(canvas.len()) / 4 * 4;
            for i in (0..len).step_by(4) {
                canvas[i] = src[i + 2];
                canvas[i + 1] = src[i + 1];
                canvas[i + 2] = src[i];
                canvas[i + 3] = src[i + 3];
            }
        }
        None => fill_argb_solid(canvas, cfg.palette.bg),
    }
    drop(full_bg);
    let wl = s.layer.wl_surface();
    wl.damage_buffer(0, 0, w as i32, h as i32);
    buffer
        .attach_to(wl)
        .map_err(|e| format!("background attach: {e}"))?;
    s.layer.commit();
    s.frames = 1;
    Ok(())
}

/// Draw one small transparent UI surface (top bar strip, center block or
/// power menu) and commit it. Coordinates stay in full-output space; the
/// renderer clips them to the surface rectangle.
fn draw_ui(
    renderer: &mut Renderer,
    cfg: &Config,
    ui: &LockUi,
    shm: &Shm,
    s: &mut GreeterSurface,
) -> Result<(), String> {
    let (w, h) = (s.width, s.height);
    ensure_pool(s, shm, w, h)?;
    if s.kind == SurfaceKind::Center && s.avatar_h != s.screen_h {
        s.avatar_h = s.screen_h;
        s.avatar = lock::load_avatar(&cfg.lock, &ui.username, lock::avatar_size(s.screen_h));
    }
    renderer.resize_region(w, h, s.origin_x as i32, s.origin_y as i32, None);
    let avatar = if s.kind == SurfaceKind::Center {
        s.avatar.as_ref()
    } else {
        None
    };
    // has_wallpaper=true: never paint the solid full-screen fallback here;
    // pixels outside the UI elements stay transparent so the background
    // surface shows through.
    let hits = lock::draw_lock_screen(renderer, cfg, ui, avatar, s.screen_w, s.screen_h, true);
    s.hits = hits;

    let pool = s.pool.as_mut().ok_or("missing shm pool")?;
    let (buffer, canvas) = pool
        .create_buffer(w as i32, h as i32, (w * 4) as i32, wl_shm::Format::Argb8888)
        .map_err(|e| format!("ui buffer: {e}"))?;
    renderer.copy_to_argb(canvas);
    let wl = s.layer.wl_surface();
    wl.damage_buffer(0, 0, w as i32, h as i32);
    buffer
        .attach_to(wl)
        .map_err(|e| format!("ui attach: {e}"))?;
    s.layer.commit();
    s.frames += 1;
    Ok(())
}

/// Draw the small session-switch pill surface (current desktop name + swap
/// icon). The surface is pill size plus 4 px padding for antialiasing.
fn draw_session_surface(
    renderer: &mut Renderer,
    cfg: &Config,
    session_name: &str,
    shm: &Shm,
    s: &mut GreeterSurface,
) -> Result<(), String> {
    let (w, h) = (s.width, s.height);
    ensure_pool(s, shm, w, h)?;
    renderer.resize_region(w, h, s.origin_x as i32, s.origin_y as i32, None);
    let scale = (s.screen_h as f32 / 1080.0).clamp(0.8, 1.6);
    let pad = 4.0f32;
    let rect = (
        s.origin_x as f32 + pad,
        s.origin_y as f32 + pad,
        (w as f32 - pad * 2.0).max(1.0),
        (h as f32 - pad * 2.0).max(1.0),
    );
    s.hits = lock::draw_session_pill(renderer, cfg, session_name, rect, scale);

    let pool = s.pool.as_mut().ok_or("missing shm pool")?;
    let (buffer, canvas) = pool
        .create_buffer(w as i32, h as i32, (w * 4) as i32, wl_shm::Format::Argb8888)
        .map_err(|e| format!("session buffer: {e}"))?;
    renderer.copy_to_argb(canvas);
    let wl = s.layer.wl_surface();
    wl.damage_buffer(0, 0, w as i32, h as i32);
    buffer
        .attach_to(wl)
        .map_err(|e| format!("session attach: {e}"))?;
    s.layer.commit();
    s.frames += 1;
    Ok(())
}

impl CompositorHandler for Greeter {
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

impl OutputHandler for Greeter {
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
        self.surfaces.retain(|s| s.output != output);
        self.dirty = true;
    }
}

impl LayerShellHandler for Greeter {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        // The compositor tore down one of our surfaces: stop so niri/greetd
        // restart the greeter instead of leaving a half-drawn login screen.
        self.loop_signal.stop();
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let surface = layer.wl_surface();
        let Some(idx) = self
            .surfaces
            .iter()
            .position(|s| s.layer.wl_surface() == surface)
        else {
            return;
        };
        let (mut w, mut h) = configure.new_size;
        let s = &mut self.surfaces[idx];
        if w == 0 {
            w = s.fallback_w;
        }
        if h == 0 {
            h = s.fallback_h;
        }
        s.width = w.max(1);
        s.height = h.max(1);
        s.configured = true;
        self.dirty = true;
    }
}

impl SeatHandler for Greeter {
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
                Err(err) => eprintln!("happy-shell greeter: failed to get pointer: {err}"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(err) => eprintln!("happy-shell greeter: failed to get keyboard: {err}"),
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

impl KeyboardHandler for Greeter {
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

impl PointerHandler for Greeter {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut actions: Vec<Action> = Vec::new();
        for event in events {
            let Some(s) = self
                .surfaces
                .iter()
                .find(|s| s.layer.wl_surface() == &event.surface)
            else {
                continue;
            };
            let press = match &event.kind {
                PointerEventKind::Press { button, .. } => {
                    if *button == BTN_LEFT {
                        Some(true)
                    } else if *button == BTN_RIGHT {
                        Some(false)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(left) = press else {
                continue;
            };
            if s.kind == SurfaceKind::Background {
                // Clicking the wallpaper dismisses the power menu.
                actions.push(Action::LockBackground);
                continue;
            }
            // Pointer coordinates are surface-local; hits use output coords.
            let x = event.position.0 as f32 + s.origin_x as f32;
            let y = event.position.1 as f32 + s.origin_y as f32;
            let hit_action = |pick: &dyn Fn(&Hit) -> Option<&Action>| -> Option<Action> {
                s.hits
                    .iter()
                    .filter(|h| h.contains(x, y))
                    .find_map(|h| pick(h).cloned())
            };
            let action = if left {
                hit_action(&|h| h.actions.click.as_ref())
            } else {
                hit_action(&|h| h.actions.right_click.as_ref())
            };
            if let Some(action) = action {
                actions.push(action);
            }
        }
        for action in actions {
            self.handle_action(action);
        }
        self.redraw_if_dirty();
    }
}

impl ShmHandler for Greeter {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Greeter {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Greeter);
delegate_dispatch2!(Greeter);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits_common_outputs() {
        let cfg = Config::default();
        let mut renderer = Renderer::new(&cfg.bar.font, &cfg.bar.icon_font);
        let ui = LockUi::new("fernando".into(), "Luis Fernando Gutierrez Arellano".into());
        let names = vec!["GNOME".to_string(), "Niri".to_string()];
        for (w, h) in [(1920u32, 1080u32), (1440, 900), (1280, 720), (3840, 2160)] {
            let l = layout_for(&mut renderer, &cfg, &ui, w, h, &names);
            assert!(l.bar_h > 0 && l.bar_h < h, "{w}x{h} bar");
            assert!(l.center_w > 0 && l.center_h > 0, "{w}x{h} center");
            assert!(l.center_x + l.center_w <= w, "{w}x{h} center x");
            assert!(l.center_y + l.center_h <= h, "{w}x{h} center y");
            assert!(l.center_y > l.bar_h, "{w}x{h} center overlaps bar");
            assert!(l.menu_w > 0 && l.menu_h > 0, "{w}x{h} menu");
            assert!(l.menu_x + l.menu_w <= w, "{w}x{h} menu x");
            assert!(l.menu_y + l.menu_h <= h, "{w}x{h} menu y");
            assert!(l.menu_y >= l.bar_h, "{w}x{h} menu overlaps bar");
            let (sx, sy, sw, sh) = l.session.expect("session pill rect");
            assert!(sw > 0 && sh > 0, "{w}x{h} session");
            assert!(sx + sw <= w && sy + sh <= h, "{w}x{h} session bounds");
            assert!(
                sy >= l.center_y + l.center_h,
                "{w}x{h} session overlaps center"
            );
            assert!(
                sy.saturating_sub(4) > l.bar_h,
                "{w}x{h} session overlaps bar"
            );
        }
        // A single session hides the selector.
        let one = vec!["Niri".to_string()];
        assert!(
            layout_for(&mut renderer, &cfg, &ui, 1920, 1080, &one)
                .session
                .is_none()
        );
    }
}
