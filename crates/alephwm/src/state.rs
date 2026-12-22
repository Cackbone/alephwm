//! The compositor's state: the Wayland side, and the [`World`] holding the rules.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use aleph_config::Config;
use aleph_core::{OutputId, OutputIdentity, Rect, WindowId, World};
use smithay::backend::renderer::element::solid::SolidColorBuffer;
use smithay::backend::renderer::gles::GlesPixelProgram;
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::desktop::{LayerSurface, PopupManager, Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::keyboard::XkbConfig;
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, LoopSignal, Mode, PostAction};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Logical, Physical, Point, Rectangle};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::image_capture_source::{OutputCaptureSourceState, ToplevelCaptureSourceState};
use smithay::wayland::image_copy_capture::ImageCopyCaptureState;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control::DataControlState;
use smithay::wayland::session_lock::SessionLockManagerState;
use smithay::wayland::shell::wlr_layer::{Layer, WlrLayerShellState};
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xdg_activation::XdgActivationState;

use crate::backend::Backend;
use crate::input::{Drag, InputState};
use crate::ipc::IpcServer;
use crate::spawn::Spawner;

/// Per-client data.
#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// A screen: the World's output, the Wayland output clients see, and where the backend
/// draws it.
pub struct Screen {
    pub id: OutputId,
    pub identity: OutputIdentity,
    pub output: Output,
    /// The wl_output global; `None` while unplugged.
    pub global: Option<GlobalId>,
    /// Where the screen sits in the backend's frame at full size, in physical pixels.
    pub natural: Rectangle<i32, Physical>,
    /// Where it is drawn right now: `natural`, shrunk with the others when the frame is
    /// smaller than them all (a window).
    pub region: Rectangle<i32, Physical>,
    /// The output's scale, as clients see it.
    pub scale: f64,
    /// Frame pixels per logical unit as drawn: `scale`, shrunk with `region`.
    pub draw: f64,
    /// Position and logical size in the layout.
    pub layout: Rect,
    pub background: SolidColorBuffer,
    /// The canvas's dot grid, and what it was drawn for.
    pub grid: Option<(PixelShaderElement, [f32; 4])>,
    /// Windows that closed, fading out: their last picture.
    pub closing: Vec<Closing>,
}

/// A closed window's last picture, drawn for a moment as it fades out.
pub struct Closing {
    pub texture:
        smithay::backend::renderer::element::texture::TextureBuffer<smithay::backend::renderer::gles::GlesTexture>,
    /// Where it was, in screen coordinates.
    pub rect: aleph_core::Rect,
    pub start: std::time::Duration,
    pub duration: std::time::Duration,
}

impl Closing {
    pub fn progress(&self, now: std::time::Duration) -> f64 {
        (now.saturating_sub(self.start).as_secs_f64() / self.duration.as_secs_f64().max(1e-3)).clamp(0.0, 1.0)
    }
}

impl Screen {
    pub fn plugged(&self) -> bool {
        self.global.is_some()
    }
}

/// A window known to the World.
pub struct Win {
    pub id: WindowId,
    pub window: Window,
    pub mapped: bool,
    /// An X11 window whose launch is being looked up: it is shown once that is known.
    pub awaiting_launch: bool,
    /// The screen it was last shown on, for output enter/leave.
    pub shown_on: Option<Output>,
    pub borders: [SolidColorBuffer; 4],
}

/// What is under the pointer.
pub struct Under {
    pub surface: WlSurface,
    /// The surface's origin in global coordinates (so that `pointer - origin` is the
    /// surface-local position, zoom included).
    pub origin: Point<f64, Logical>,
    pub window: Option<WindowId>,
    pub layer: Option<LayerSurface>,
}

pub struct Aleph {
    pub dh: DisplayHandle,
    pub handle: LoopHandle<'static, Aleph>,
    pub signal: LoopSignal,
    pub socket_name: OsString,
    pub start: Instant,
    pub config_path: PathBuf,
    pub world: World,
    pub backend: Backend,
    pub screens: Vec<Screen>,
    pub windows: Vec<Win>,
    /// Toplevels that haven't made their first commit yet.
    pub pending: Vec<Window>,
    pub popups: PopupManager,
    /// A layer surface (launcher, lock dialog) holding the keyboard instead of the windows.
    pub layer_focus: Option<WlSurface>,
    pub cursor: CursorImageStatus,
    pub redraw: bool,
    /// The shader drawing the canvas's dot grid, once compiled.
    pub grid_program: Option<GlesPixelProgram>,
    pub drag: Option<Drag>,
    pub input: InputState,
    pub spawner: Spawner,
    /// Asks which process X11 windows come from (see `x11`).
    pub x11_pids: Option<std::sync::mpsc::Sender<crate::x11::Query>>,
    pub ipc: Option<IpcServer>,
    /// The lock screen's state (see `lock`).
    pub lock: crate::lock::LockState,
    /// A frame was prepared since the last `idle`: what follows a frame runs then.
    pub frame_prepared: bool,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    #[allow(dead_code)] // holds its protocol global
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Aleph>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    pub layer_shell_state: WlrLayerShellState,
    #[allow(dead_code)] // holds its protocol global
    pub xdg_decoration_state: XdgDecorationState,
    pub xdg_activation_state: XdgActivationState,
    #[allow(dead_code)] // holds its protocol global
    pub fractional_scale_state: FractionalScaleManagerState,
    #[allow(dead_code)] // holds its protocol global
    pub viewporter_state: ViewporterState,
    #[allow(dead_code)] // holds its protocol global
    pub presentation_state: PresentationState,
    pub shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    #[allow(dead_code)] // holds its protocol global
    pub pointer_constraints_state: PointerConstraintsState,
    #[allow(dead_code)] // holds its protocol global
    pub relative_pointer_state: RelativePointerManagerState,
    #[allow(dead_code)] // holds its protocol global
    pub cursor_shape_state: CursorShapeManagerState,
    #[allow(dead_code)] // holds its protocol global
    pub single_pixel_state: SinglePixelBufferState,
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub session_lock_state: SessionLockManagerState,
    pub idle_notifier_state: IdleNotifierState<Aleph>,
    #[allow(dead_code)] // holds its protocol global
    pub idle_inhibit_state: IdleInhibitManagerState,
    /// Surfaces holding idle off while shown.
    pub idle_inhibitors: Vec<WlSurface>,
    #[allow(dead_code)] // holds its protocol global
    pub output_capture_source_state: OutputCaptureSourceState,
    pub image_copy_capture_state: ImageCopyCaptureState,
    #[allow(dead_code)] // holds its protocol global
    pub toplevel_capture_source_state: ToplevelCaptureSourceState,
    /// Windows listed for capture tools (ext-foreign-toplevel-list).
    pub foreign_toplevel_list: ForeignToplevelListState,
    pub capture: crate::capture::CaptureState,
    pub toplevels: crate::toplevels::ToplevelsState,
    pub screencopy: crate::screencopy::ScreencopyState,
    pub workspaces: crate::workspaces::WorkspacesState,
    pub seat: Seat<Aleph>,
}

impl Aleph {
    pub fn new(
        display: Display<Aleph>,
        handle: LoopHandle<'static, Aleph>,
        signal: LoopSignal,
        config: Arc<Config>,
        config_path: PathBuf,
        nested: bool,
        backend: Backend,
    ) -> anyhow::Result<Aleph> {
        let dh = display.handle();
        let compositor_state = CompositorState::new::<Aleph>(&dh);
        let xdg_shell_state = XdgShellState::new::<Aleph>(&dh);
        let shm_state = ShmState::new::<Aleph>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Aleph>(&dh);
        let data_device_state = DataDeviceState::new::<Aleph>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Aleph>(&dh);
        let data_control_state = DataControlState::new::<Aleph, _>(&dh, Some(&primary_selection_state), |_| true);
        let layer_shell_state = WlrLayerShellState::new::<Aleph>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Aleph>(&dh);
        let xdg_activation_state = XdgActivationState::new::<Aleph>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Aleph>(&dh);
        let viewporter_state = ViewporterState::new::<Aleph>(&dh);
        let presentation_state = PresentationState::new::<Aleph>(&dh, libc_clock_monotonic());
        let shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Aleph>(&dh);
        let pointer_constraints_state = PointerConstraintsState::new::<Aleph>(&dh);
        let relative_pointer_state = RelativePointerManagerState::new::<Aleph>(&dh);
        let cursor_shape_state = CursorShapeManagerState::new::<Aleph>(&dh);
        let single_pixel_state = SinglePixelBufferState::new::<Aleph>(&dh);
        let session_lock_state = SessionLockManagerState::new::<Aleph, _>(&dh, |_| true);
        let idle_notifier_state = IdleNotifierState::new(&dh, handle.clone());
        let idle_inhibit_state = IdleInhibitManagerState::new::<Aleph>(&dh);
        let output_capture_source_state = OutputCaptureSourceState::new::<Aleph>(&dh);
        let image_copy_capture_state = ImageCopyCaptureState::new::<Aleph>(&dh);
        let toplevel_capture_source_state = ToplevelCaptureSourceState::new::<Aleph>(&dh);
        let foreign_toplevel_list = ForeignToplevelListState::new::<Aleph>(&dh);
        let toplevels = crate::toplevels::ToplevelsState::new(&dh);
        let screencopy = crate::screencopy::ScreencopyState::new(&dh);
        let workspaces = crate::workspaces::WorkspacesState::new(&dh);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "seat0");
        let kb = &config.input.keyboard;
        let xkb = XkbConfig {
            rules: "",
            model: &kb.model,
            layout: &kb.layout,
            variant: &kb.variant,
            options: if kb.options.is_empty() { None } else { Some(kb.options.clone()) },
        };
        seat.add_keyboard(xkb, kb.repeat_delay as i32, kb.repeat_rate as i32)
            .map_err(|e| anyhow::anyhow!("keyboard layout: {e}"))?;
        seat.add_pointer();

        let socket = ListeningSocketSource::new_auto()?;
        let socket_name = socket.socket_name().to_os_string();
        handle
            .insert_source(socket, |stream, _, state: &mut Aleph| {
                if let Err(e) = state.dh.insert_client(stream, Arc::new(ClientState::default())) {
                    tracing::warn!("client rejected: {e}");
                }
            })
            .map_err(|e| anyhow::anyhow!("wayland socket: {e}"))?;
        handle
            .insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state| {
                // SAFETY: the display is never dropped while the loop runs.
                unsafe {
                    display.get_mut().dispatch_clients(state).unwrap();
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| anyhow::anyhow!("display source: {e}"))?;

        let world = World::new(config, nested);
        Ok(Aleph {
            dh,
            handle,
            signal,
            socket_name,
            start: Instant::now(),
            config_path,
            world,
            backend,
            screens: Vec::new(),
            windows: Vec::new(),
            pending: Vec::new(),
            popups: PopupManager::default(),
            layer_focus: None,
            cursor: CursorImageStatus::default_named(),
            redraw: true,
            grid_program: None,
            drag: None,
            input: InputState::default(),
            spawner: Spawner::default(),
            x11_pids: None,
            ipc: None,
            lock: Default::default(),
            frame_prepared: false,
            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            data_control_state,
            layer_shell_state,
            xdg_decoration_state,
            xdg_activation_state,
            fractional_scale_state,
            viewporter_state,
            presentation_state,
            shortcuts_inhibit_state,
            pointer_constraints_state,
            relative_pointer_state,
            cursor_shape_state,
            single_pixel_state,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            session_lock_state,
            idle_notifier_state,
            idle_inhibit_state,
            idle_inhibitors: Vec::new(),
            output_capture_source_state,
            image_copy_capture_state,
            toplevel_capture_source_state,
            foreign_toplevel_list,
            capture: Default::default(),
            toplevels,
            screencopy,
            workspaces,
            seat,
        })
    }

    pub fn config(&self) -> &Config {
        self.world.config()
    }

    // ------------------------------------------------------------------ lookups

    pub fn win(&self, id: WindowId) -> Option<&Win> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// The window whose toplevel surface this is.
    pub fn win_by_surface(&self, surface: &WlSurface) -> Option<&Win> {
        self.windows.iter().find(|w| w.window.toplevel().is_some_and(|t| t.wl_surface() == surface))
    }

    pub fn screen(&self, id: OutputId) -> Option<&Screen> {
        self.screens.iter().find(|s| s.id == id)
    }

    pub fn screen_of_output(&self, output: &Output) -> Option<&Screen> {
        self.screens.iter().find(|s| &s.output == output)
    }

    /// The screen at a point of the layout, and the point in its coordinates. Points
    /// between screens go to the nearest one.
    pub fn locate(&self, global: Point<f64, Logical>) -> Option<(OutputId, aleph_core::Point)> {
        let p = aleph_core::Point::new(global.x, global.y);
        let screen = self.screens.iter().filter(|s| s.plugged()).min_by(|a, b| {
            let da = a.layout.clamp_point(p).distance2(p);
            let db = b.layout.clamp_point(p).distance2(p);
            da.total_cmp(&db)
        })?;
        let q = screen.layout.clamp_point(p);
        Some((screen.id, aleph_core::Point::new(q.x - screen.layout.x, q.y - screen.layout.y)))
    }

    pub fn to_global(&self, output: OutputId, at: aleph_core::Point) -> Option<Point<f64, Logical>> {
        let s = self.screen(output)?;
        Some(Point::from((s.layout.x + at.x, s.layout.y + at.y)))
    }

    /// The surface under a point of a screen: panels above, then windows, then panels below.
    pub fn surface_under(&self, output: OutputId, at: aleph_core::Point) -> Option<Under> {
        if self.world.is_locked() {
            return self.lock_under(output, at);
        }
        let screen = self.screen(output)?;
        let global = Point::<f64, Logical>::from((screen.layout.x + at.x, screen.layout.y + at.y));
        let local = Point::<f64, Logical>::from((at.x, at.y));
        let layers = layer_map_for_output(&screen.output);
        let layer_hit = |layer: Layer| -> Option<Under> {
            let l = layers.layer_under(layer, local)?;
            let geo = layers.layer_geometry(l)?;
            let (surface, loc) = l.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)?;
            let origin = global - local + (geo.loc + loc).to_f64();
            Some(Under { surface, origin, window: None, layer: Some(l.clone()) })
        };
        let fullscreen =
            self.world.visible_windows(output).iter().any(|v| v.kind == aleph_core::VisibleKind::Fullscreen);
        if let Some(u) = layer_hit(Layer::Overlay) {
            return Some(u);
        }
        if !fullscreen && let Some(u) = layer_hit(Layer::Top) {
            return Some(u);
        }
        for v in self.world.visible_windows(output).iter().rev() {
            let Some(win) = self.win(v.window) else { continue };
            let geo = win.window.geometry();
            // the point in the window's surface coordinates, zoom undone
            let p = Point::<f64, Logical>::from(((at.x - v.rect.x) / v.zoom, (at.y - v.rect.y) / v.zoom))
                + geo.loc.to_f64();
            if let Some((surface, loc)) = win.window.surface_under(p, WindowSurfaceType::ALL) {
                let surface_local = p - loc.to_f64();
                let origin = global - surface_local;
                return Some(Under { surface, origin, window: Some(v.window), layer: None });
            }
        }
        if fullscreen && let Some(u) = layer_hit(Layer::Top) {
            return Some(u);
        }
        layer_hit(Layer::Bottom).or_else(|| layer_hit(Layer::Background))
    }
}

/// The clock id presentation feedback uses.
fn libc_clock_monotonic() -> u32 {
    1 // CLOCK_MONOTONIC
}
