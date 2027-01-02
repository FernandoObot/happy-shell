mod app;
mod bar;
mod config;
mod greetd;
mod greeter;
mod icons;
mod ipc;
mod launcher;
mod lock;
mod niri;
mod pam;
mod popup;
mod render;
mod services;
mod sessions;
mod state;
mod wallpaper;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use calloop::EventLoop;
use calloop::channel;
use calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::Connection;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1;
use smithay_client_toolkit::registry::{GlobalProxy, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::session_lock::SessionLockState;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shm::Shm;

use crate::app::App;
use crate::config::Config;
use crate::render::Renderer;
use crate::state::Update;

const EXAMPLE_CONFIG: &str = include_str!("../config/config.kdl");

fn app_tray_icon_size(config: &Config) -> u32 {
    config.widget("tray").i_or("icon-size", 16).clamp(8, 64) as u32
}

fn print_help() {
    println!(
        "happy-shell {} - a lightweight Wayland shell for niri

USAGE:
    happy-shell [OPTIONS]
    happy-shell <COMMAND>

COMMANDS (sent to the running instance; useful for compositor keybindings):
    launcher       Toggle the application launcher
    power          Toggle the power menu
    calendar       Toggle the calendar popup
    network        Toggle the native Wi-Fi / network popup
    reading        Toggle the warm reading / night-light mode
    lock           Lock the session (GNOME-style login / lock screen)
    brightness-up  Raise the backlight by 10 % (shows the OSD)
    brightness-down Lower the backlight by 10 % (shows the OSD)
    close          Close any open popup

LOCAL MODES:
    greeter        Run the greetd login screen (started by greetd inside niri)
    greeter-sync   Mirror the current skwd wallpaper for the greeter

OPTIONS:
    -c, --config <PATH>    Path to the KDL config file
        --print-config     Print an example config to stdout
    -v, --version          Print version
    -h, --help             Print this help

Without --config, $XDG_CONFIG_HOME/happy-shell/config.kdl is used when present,
otherwise built-in defaults apply.",
        env!("CARGO_PKG_VERSION")
    );
}

enum Cli {
    Run(Option<PathBuf>),
    Command(String),
    Greeter(Option<PathBuf>),
    GreeterSync,
}

fn parse_args() -> Result<Cli> {
    let mut config_path = None;
    let mut mode: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "launcher" | "power" | "calendar" | "network" | "reading" | "lock"
            | "brightness-up" | "brightness-down" | "close" => {
                return Ok(Cli::Command(arg));
            }
            "greeter" | "greeter-sync" => {
                mode = Some(arg);
            }
            "-c" | "--config" => {
                let path = args.next().context("--config requires a path")?;
                config_path = Some(PathBuf::from(path));
            }
            "--print-config" => {
                print!("{EXAMPLE_CONFIG}");
                std::process::exit(0);
            }
            "-v" | "--version" => {
                println!("happy-shell {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                eprintln!("happy-shell: unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
    }
    match mode.as_deref() {
        Some("greeter") => Ok(Cli::Greeter(config_path)),
        Some("greeter-sync") => Ok(Cli::GreeterSync),
        _ => Ok(Cli::Run(config_path)),
    }
}

fn run(config_path: Option<&Path>) -> Result<()> {
    let config = Config::load(config_path)?;
    let bar = &config.bar;

    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland; run happy-shell inside a Wayland session")?;
    let (globals, event_queue) =
        registry_queue_init::<App>(&conn).context("failed to initialize Wayland registry")?;
    let qh = event_queue.handle();

    let compositor_state =
        CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("wlr-layer-shell-unstable-v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;
    let seat_state = SeatState::new(&globals, &qh);
    let output_state = OutputState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);
    let gamma_manager: GlobalProxy<ZwlrGammaControlManagerV1> =
        GlobalProxy::from(globals.bind(&qh, 1..=1, ()));
    let session_lock_state = SessionLockState::new(&globals, &qh);

    let tray_icon_size = app_tray_icon_size(&config);
    let show_workspaces = config.has_module("workspaces");
    let renderer = Renderer::new(&bar.font, &bar.icon_font);
    let mut app = App::new(
        conn.clone(),
        qh.clone(),
        registry_state,
        compositor_state,
        layer_shell,
        shm,
        seat_state,
        output_state,
        session_lock_state,
        gamma_manager,
        config,
        renderer,
    );

    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().context("failed to create event loop")?;
    let handle = event_loop.handle();

    // Wayland events (layer surface configure, pointer input, outputs...).
    let wayland_source = WaylandSource::new(conn.clone(), event_queue);
    handle
        .insert_source(wayland_source, |(), queue, app: &mut App| {
            let dispatched = queue.dispatch_pending(app)?;
            app.sync_bars();
            app.redraw_if_dirty();
            Ok(dispatched)
        })
        .map_err(|err| anyhow!("failed to insert Wayland source: {err:?}"))?;

    // Widget services (audio, network, bluetooth, mpris, tray).
    let (update_tx, update_rx) = channel::channel::<Update>();
    app.set_update_tx(update_tx.clone());
    let mut refreshers = Vec::new();
    services::audio::spawn(update_tx.clone());
    let network_tx = services::network::spawn(update_tx.clone());
    app.set_network_tx(network_tx);
    refreshers.push(services::bluetooth::spawn(update_tx.clone()));
    refreshers.push(services::mpris::spawn(update_tx.clone()));
    services::tray::spawn(update_tx.clone(), tray_icon_size);
    services::notifications::spawn(update_tx.clone());
    services::appicons::spawn(update_tx.clone());
    drop(update_tx);
    app.set_refreshers(refreshers);
    handle
        .insert_source(update_rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(update) = event {
                app.apply_update(update);
                app.redraw_if_dirty();
            }
        })
        .map_err(|err| anyhow!("failed to insert update channel: {err:?}"))?;

    // Control socket: `happy-shell launcher|power|calendar|close`.
    let (ipc_tx, ipc_rx) = channel::channel::<String>();
    ipc::spawn_server(ipc_tx);
    handle
        .insert_source(ipc_rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(cmd) = event {
                app.on_control(&cmd);
            }
        })
        .map_err(|err| anyhow!("failed to insert ipc channel: {err:?}"))?;

    // niri IPC events (workspaces) — only needed when that module is shown.
    if show_workspaces {
        let (niri_tx, niri_rx) = channel::channel::<niri_ipc::Event>();
        niri::spawn_event_thread(niri_tx);
        handle
            .insert_source(niri_rx, |event, _, app: &mut App| {
                if let channel::Event::Msg(event) = event {
                    app.on_niri_event(event);
                    app.redraw_if_dirty();
                }
            })
            .map_err(|err| anyhow!("failed to insert niri channel: {err:?}"))?;
    }

    // 1 Hz tick for the clock (and future polling widgets).
    let timer = Timer::from_duration(Duration::from_secs(1));
    handle
        .insert_source(timer, |_instant, _, app: &mut App| {
            app.on_tick();
            app.redraw_if_dirty();
            TimeoutAction::ToDuration(Duration::from_secs(1))
        })
        .map_err(|err| anyhow!("failed to insert timer: {err:?}"))?;

    event_loop
        .run(None, &mut app, |_| {})
        .context("event loop error")?;
    Ok(())
}

fn main() {
    match parse_args() {
        Ok(Cli::Command(cmd)) => {
            if ipc::send(&cmd) {
                std::process::exit(0);
            }
            eprintln!(
                "happy-shell: no running instance found (socket {})",
                ipc::socket_path().display()
            );
            std::process::exit(1);
        }
        Ok(Cli::Run(config_path)) => {
            if let Err(err) = run(config_path.as_deref()) {
                eprintln!("happy-shell: {err:#}");
                std::process::exit(1);
            }
        }
        Ok(Cli::Greeter(config_path)) => {
            if let Err(err) = greeter::run(config_path.as_deref()) {
                eprintln!("happy-shell greeter: {err:#}");
                std::process::exit(1);
            }
        }
        Ok(Cli::GreeterSync) => {
            if let Err(err) = wallpaper::sync_greeter_snapshot_from_home() {
                eprintln!("happy-shell: greeter wallpaper sync failed: {err}");
                std::process::exit(1);
            }
        }
        Err(err) => {
            eprintln!("happy-shell: {err:#}");
            std::process::exit(2);
        }
    }
}
