use chrono::Local;
use niri_ipc::{Event, Workspace};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    reexports::client::{
        Connection, QueueHandle,
        protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    },
    seat::{
        Capability, SeatHandler, SeatState,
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

use crate::bar::{self, Hit, HitAction};
use crate::config::Config;
use crate::niri::{self, NiriState};
use crate::render::Renderer;

const BTN_LEFT: u32 = 0x110;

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

/// Wayland client state shared by every bar surface.
pub struct App {
    conn: Connection,
    qh: QueueHandle<App>,

    registry_state: RegistryState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,

    pointer: Option<wl_pointer::WlPointer>,
    bars: Vec<BarSurface>,
    dirty: bool,
    pub exit: bool,

    config: Config,
    renderer: Renderer,
    niri: NiriState,
    last_clock: String,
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
            pointer: None,
            bars: Vec::new(),
            dirty: false,
            exit: false,
            config,
            renderer,
            niri: NiriState::default(),
            last_clock,
        }
    }

    pub fn on_niri_event(&mut self, event: Event) {
        if self.niri.on_event(event) {
            self.dirty = true;
        }
    }

    /// Called once per second: redraw only if the formatted clock changed.
    pub fn on_tick(&mut self) {
        let text = Local::now().format(&self.config.bar.clock_format).to_string();
        if text != self.last_clock {
            self.last_clock = text;
            self.dirty = true;
        }
    }

    fn output_name(&self, output: &wl_output::WlOutput) -> Option<String> {
        self.output_state
            .info(output)
            .and_then(|info| info.name.clone())
            .filter(|name| !name.is_empty())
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
        layer.set_margin(bar_cfg.margin_top as i32, 0, 0, bar_cfg.margin_sides as i32);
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

    fn handle_action(&mut self, action: HitAction) {
        match action {
            HitAction::FocusWorkspace(id) => niri::focus_workspace(id),
        }
    }

    /// Render and commit new frames for all dirty bar surfaces.
    pub fn redraw_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        let mut all_ok = true;
        for index in 0..self.bars.len() {
            if !self.draw_bar(index) {
                all_ok = false;
            }
        }
        if all_ok {
            self.dirty = false;
        }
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

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {
        self.dirty = true;
    }

    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {
        self.dirty = true;
    }

    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.bars.retain(|bar| bar.output != output);
        self.dirty = true;
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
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
        let height = if h > 0 { h } else { self.config.bar.height };
        let width = if w > 0 { w } else { self.fallback_width() };
        let surface = layer.wl_surface();
        let Some(bar) = self.bars.iter_mut().find(|b| b.layer.wl_surface() == surface) else {
            return;
        };
        bar.height = height;
        bar.width = width;
        bar.configured = true;
        self.dirty = true;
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
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut actions = Vec::new();
        for event in events {
            let PointerEventKind::Press { button, .. } = event.kind else {
                continue;
            };
            if button != BTN_LEFT {
                continue;
            }
            let x = event.position.0 as f32;
            let y = event.position.1 as f32;
            let Some(bar) = self
                .bars
                .iter()
                .find(|bar| bar.layer.wl_surface() == &event.surface)
            else {
                continue;
            };
            if let Some(hit) = bar.hits.iter().find(|hit| hit.contains(x, y)) {
                actions.push(hit.action.clone());
            }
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
