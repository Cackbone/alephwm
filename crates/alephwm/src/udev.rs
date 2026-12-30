//! Running on real screens: the session (seat, VT switching), the GPU that draws and the
//! screens plugged into it, with hotplug, and input devices through libinput.
//!
//! One GPU draws and drives screens: the primary one (the boot display, or the device in
//! `ALEPHWM_DRM_DEVICE`). Screens wired to another GPU are not driven.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aleph_config::{AccelProfile, Config};
use aleph_core::{OutputId, OutputIdentity};
use anyhow::Context;
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::FrameFlags;
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode};
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::input::{
    Event, GestureBeginEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputEvent, PointerMotionEvent,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorBuffer;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu};
use smithay::desktop::layer_map_for_output;
use smithay::input::pointer::{CursorImageStatus, RelativeMotionEvent};
use smithay::output::{Mode, Output, OutputModeSource, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, RegistrationToken};
use smithay::reexports::drm::control::{ModeTypeFlags, connector, crtc};
use smithay::reexports::input::{self as libinput, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_server::Display;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{DeviceFd, Point, Rectangle, Transform};
use smithay::wayland::compositor::{SurfaceData, send_surface_state};
use smithay::wayland::fractional_scale::with_fractional_scale;
use smithay_drm_extras::drm_scanner::{DrmScanEvent, DrmScanner};

use aleph_config::MouseInput;

use crate::backend::Backend;
use crate::cursor::Cursors;
use crate::render::{SceneRef, ScreenElement};
use crate::state::{Aleph, Screen};

type Outputs = DrmOutputManager<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;
type Surface = DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

/// What is drawn where no window or panel is (only seen if a screen has nothing at all).
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

pub struct Udev {
    pub session: LibSeatSession,
    pub renderer: GlesRenderer,
    node: DrmNode,
    outputs: Outputs,
    scanner: DrmScanner,
    heads: HashMap<crtc::Handle, Head>,
    libinput: Libinput,
    devices: Vec<libinput::Device>,
    cursors: Cursors,
    /// Screens turned off by `power-off-monitors`, until the next input.
    monitors_off: bool,
}

/// A screen being driven, and the frames on their way to it.
struct Head {
    name: String,
    surface: Surface,
    /// A frame is queued and its vblank hasn't come yet.
    queued: bool,
    /// Something changed since its last frame.
    dirty: bool,
    /// Frame callbacks owed after a frame with nothing new to show.
    idle_frames: Option<RegistrationToken>,
    refresh: Duration,
}

pub fn run(config: Arc<Config>, config_path: PathBuf, login_session: bool) -> anyhow::Result<()> {
    let mut event_loop: EventLoop<'static, Aleph> = EventLoop::try_new()?;
    let display: Display<Aleph> = Display::new()?;

    let (mut session, session_events) =
        LibSeatSession::new().context("no seat session (run it from a text console or a display manager)")?;
    let seat = session.seat();
    let path = match std::env::var_os("ALEPHWM_DRM_DEVICE") {
        Some(p) => PathBuf::from(p),
        None => primary_gpu(&seat)?
            .or_else(|| all_gpus(&seat).ok()?.into_iter().next())
            .ok_or_else(|| anyhow::anyhow!("no GPU found"))?,
    };
    tracing::info!(device = %path.display(), "drawing with");
    only_this_gpus_egl_driver(&path);
    if login_session {
        set_session_env();
    }

    let fd = session.open(&path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let node = DrmNode::from_file(&fd)?;
    let (drm, drm_events) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd)?;
    // SAFETY: the GBM device outlives the display, which the renderer keeps.
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let render_node =
        EGLDevice::device_for_display(&egl).ok().and_then(|d| d.try_get_render_node().ok().flatten()).unwrap_or(node);
    let context = EGLContext::new(&egl)?;
    // SAFETY: the context is current only on this thread.
    let renderer = unsafe { GlesRenderer::new(context)? };
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let outputs = DrmOutputManager::new(
        drm,
        GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT),
        GbmFramebufferExporter::new(gbm.clone(), Some(render_node).into()),
        Some(gbm),
        [Fourcc::Argb8888, Fourcc::Xrgb8888],
        render_formats,
    );

    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|()| anyhow::anyhow!("libinput can't use seat {seat}"))?;

    let backend = Backend::Udev(Box::new(Udev {
        session,
        renderer,
        node,
        outputs,
        scanner: DrmScanner::new(),
        heads: HashMap::new(),
        libinput: libinput.clone(),
        devices: Vec::new(),
        cursors: Cursors::load(),
        monitors_off: false,
    }));
    let mut state =
        Aleph::new(display, event_loop.handle(), event_loop.get_signal(), config, config_path, false, backend)?;
    state.init_buffers();

    let handle = event_loop.handle();
    handle
        .insert_source(drm_events, |event, _, state: &mut Aleph| match event {
            DrmEvent::VBlank(crtc) => state.vblank(crtc),
            DrmEvent::Error(e) => tracing::warn!("display: {e}"),
        })
        .map_err(|e| anyhow::anyhow!("display events: {e}"))?;
    handle
        .insert_source(session_events, |event, _, state: &mut Aleph| match event {
            SessionEvent::PauseSession => state.pause(),
            SessionEvent::ActivateSession => state.resume(),
        })
        .map_err(|e| anyhow::anyhow!("session events: {e}"))?;
    let udev = UdevBackend::new(&seat)?;
    handle
        .insert_source(udev, |event, _, state: &mut Aleph| match event {
            UdevEvent::Changed { device_id } => {
                if matches!(&state.backend, Backend::Udev(u) if u.node.dev_id() == device_id) {
                    state.scan_connectors();
                }
            }
            UdevEvent::Added { path, .. } => tracing::info!(device = %path.display(), "GPU added (not used)"),
            UdevEvent::Removed { .. } => {}
        })
        .map_err(|e| anyhow::anyhow!("udev events: {e}"))?;
    handle
        .insert_source(LibinputInputBackend::new(libinput), |event, _, state: &mut Aleph| state.libinput_event(event))
        .map_err(|e| anyhow::anyhow!("input events: {e}"))?;

    state.scan_connectors();
    match state.screens.iter().find(|s| s.plugged()) {
        Some(s) => {
            let (id, centre) = (s.id, aleph_core::Point::new(s.layout.w / 2.0, s.layout.h / 2.0));
            state.pointer_moved_to(id, centre, smithay::backend::input::InputTime::now());
        }
        None => tracing::warn!("no screen connected"),
    }
    state.start_session();
    if login_session {
        export_session_env(&state);
    }
    tracing::info!(socket = ?state.socket_name, "running on the screens");
    event_loop.run(None, &mut state, |state| {
        state.idle();
        state.draw_screens();
    })?;
    state.stop_session();
    Ok(())
}

impl Aleph {
    /// Compares the connected screens with the ones driven, and follows the changes.
    fn scan_connectors(&mut self) {
        let Backend::Udev(u) = &mut self.backend else { return };
        let events = match u.scanner.scan_connectors(u.outputs.device()) {
            Ok(events) => events,
            Err(e) => {
                tracing::warn!("reading the screens: {e}");
                return;
            }
        };
        for event in events {
            match event {
                DrmScanEvent::Connected { connector, crtc: Some(crtc) } => self.connector_connected(connector, crtc),
                DrmScanEvent::Disconnected { connector, crtc: Some(crtc) } => {
                    self.connector_disconnected(&connector, crtc)
                }
                DrmScanEvent::Changed { connector, crtc: Some(crtc) } => {
                    self.connector_disconnected(&connector, crtc);
                    self.connector_connected(connector, crtc);
                }
                _ => {}
            }
        }
    }

    fn connector_connected(&mut self, connector: connector::Info, crtc: crtc::Handle) {
        let name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        let wanted = self.config().outputs.iter().find(|o| o.name == name).cloned();
        let Backend::Udev(u) = &mut self.backend else { return };
        let info = crate::edid::for_connector(u.outputs.device(), connector.handle()).unwrap_or_default();
        let identity =
            OutputIdentity { connector: name.clone(), make: info.make, model: info.model, serial: info.serial };
        let Some(mode) = pick_mode(&connector, wanted.as_ref().and_then(|w| w.mode.as_deref())) else {
            tracing::warn!(screen = name, "no usable mode");
            return;
        };
        let wl_mode = Mode::from(mode);
        let transform = wanted.as_ref().and_then(|w| w.transform).map(to_transform).unwrap_or(Transform::Normal);
        let surface = u.outputs.lock().initialize_output::<_, ScreenElement>(
            crtc,
            mode,
            &[connector.handle()],
            OutputModeSource::Static { size: wl_mode.size, scale: 1.0.into(), transform },
            None,
            &mut u.renderer,
            &DrmOutputRenderElements::default(),
        );
        let surface = match surface {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(screen = name, "can't drive it: {e}");
                return;
            }
        };
        let refresh = Duration::from_micros(1_000_000_000 / wl_mode.refresh.max(1) as u64);
        u.heads
            .insert(crtc, Head { name: name.clone(), surface, queued: false, dirty: true, idle_frames: None, refresh });
        tracing::info!(
            screen = name,
            make = identity.make,
            model = identity.model,
            mode = ?wl_mode.size,
            refresh = wl_mode.refresh,
            "screen connected"
        );

        let scale = wanted.as_ref().and_then(|w| w.scale).unwrap_or(1.0);
        let pixels = transform.transform_size(wl_mode.size);
        let (w, h) = (pixels.w as f64 / scale, pixels.h as f64 / scale);
        let position =
            wanted.as_ref().and_then(|w| w.position).map(|[x, y]| (x as f64, y as f64)).unwrap_or_else(|| {
                let right = self
                    .screens
                    .iter()
                    .filter(|s| s.plugged() && s.identity.connector != name)
                    .map(|s| s.layout.x + s.layout.w)
                    .fold(0.0, f64::max);
                (right, 0.0)
            });
        let layout = aleph_core::Rect::new(position.0, position.1, w, h);
        let area = Rectangle::from_size(pixels);

        let existing = self.screens.iter().position(|s| s.identity.connector == name);
        let output = match existing {
            Some(i) => self.screens[i].output.clone(),
            None => Output::new(
                name.clone(),
                PhysicalProperties {
                    size: connector.size().map_or((0, 0).into(), |(w, h)| (w as i32, h as i32).into()),
                    subpixel: Subpixel::Unknown,
                    make: identity.make.clone(),
                    model: identity.model.clone(),
                    serial_number: identity.serial.clone(),
                },
            ),
        };
        for m in connector.modes() {
            output.add_mode(Mode::from(*m));
        }
        output.set_preferred(wl_mode);
        output.change_current_state(
            Some(wl_mode),
            Some(transform),
            Some(Scale::Fractional(scale)),
            Some((position.0 as i32, position.1 as i32).into()),
        );
        let global = output.create_global::<Aleph>(&self.dh);
        let id = self.world.output_connected(identity.clone(), layout, scale);
        let screen = Screen {
            id,
            identity,
            output,
            global: Some(global),
            natural: area,
            region: area,
            scale,
            draw: scale,
            layout,
            background: SolidColorBuffer::default(),
            grid: None,
            closing: Vec::new(),
        };
        match existing {
            Some(i) => {
                if let Some(old) = self.screens[i].global.take() {
                    self.dh.remove_global::<Aleph>(old);
                }
                self.screens[i] = screen;
            }
            None => self.screens.push(screen),
        }
        self.apply_effects();
        self.redraw = true;
    }

    /// Plugged-in screens take the position and scale the configuration now gives them, as
    /// they did when they connected (on a configuration reload). A screen with no position
    /// set keeps its place. Only real screens: those drawn side by side in a window or
    /// headless keep theirs.
    pub fn apply_screen_settings(&mut self) {
        if !matches!(self.backend, Backend::Udev(_)) {
            return;
        }
        let mut changed = Vec::new();
        for screen in self.screens.iter_mut().filter(|s| s.plugged()) {
            let wanted = self.world.config().outputs.iter().find(|o| o.name == screen.identity.connector);
            let scale = wanted.and_then(|w| w.scale).unwrap_or(1.0);
            let Some(mode) = screen.output.current_mode() else { continue };
            let pixels = screen.output.current_transform().transform_size(mode.size);
            let (x, y) = wanted
                .and_then(|w| w.position)
                .map_or((screen.layout.x, screen.layout.y), |[x, y]| (x as f64, y as f64));
            let layout = aleph_core::Rect::new(x, y, pixels.w as f64 / scale, pixels.h as f64 / scale);
            if layout == screen.layout && scale == screen.scale {
                continue;
            }
            tracing::info!(screen = screen.identity.connector, ?layout, scale, "screen moved or rescaled");
            screen.layout = layout;
            screen.scale = scale;
            screen.draw = scale;
            screen.grid = None;
            screen.output.change_current_state(
                None,
                None,
                Some(Scale::Fractional(scale)),
                Some((x as i32, y as i32).into()),
            );
            self.world.output_changed(screen.id, layout, scale);
            changed.push((screen.output.clone(), scale));
        }
        for (output, scale) in changed {
            // its bars and windows learn the new scale; the bars are laid out again
            let int_scale = scale.ceil() as i32;
            let tell = |surface: &WlSurface, states: &SurfaceData| {
                with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
                send_surface_state(surface, states, int_scale, Transform::Normal);
            };
            {
                let mut map = layer_map_for_output(&output);
                map.arrange();
                for layer in map.layers() {
                    layer.with_surfaces(tell);
                }
            }
            for win in self.windows.iter().filter(|w| w.shown_on.as_ref() == Some(&output)) {
                win.window.with_surfaces(tell);
            }
            self.layers_changed(&output);
        }
        self.redraw = true;
    }

    fn connector_disconnected(&mut self, connector: &connector::Info, crtc: crtc::Handle) {
        let name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        if let Backend::Udev(u) = &mut self.backend
            && let Some(head) = u.heads.remove(&crtc)
            && let Some(token) = head.idle_frames
        {
            self.handle.remove(token);
        }
        tracing::info!(screen = name, "screen disconnected");
        let _ = self.unplug(&name);
    }

    /// A frame reached the screen: the next one can be drawn.
    fn vblank(&mut self, crtc: crtc::Handle) {
        let Backend::Udev(u) = &mut self.backend else { return };
        let Some(head) = u.heads.get_mut(&crtc) else { return };
        if let Err(e) = head.surface.frame_submitted() {
            tracing::debug!("frame: {e}");
        }
        head.queued = false;
        let (name, dirty) = (head.name.clone(), head.dirty);
        self.send_frames_to(&name);
        if dirty || self.animating() {
            self.draw_screen(crtc);
        }
    }

    /// Draws the screens that need it and aren't waiting for a frame to show.
    fn draw_screens(&mut self) {
        let animating = self.animating();
        let Backend::Udev(u) = &mut self.backend else { return };
        if u.monitors_off || !u.session.is_active() {
            return;
        }
        if self.redraw || animating {
            for head in u.heads.values_mut() {
                head.dirty = true;
            }
            self.redraw = false;
        }
        let ready: Vec<crtc::Handle> = u.heads.iter().filter(|(_, h)| h.dirty && !h.queued).map(|(c, _)| *c).collect();
        for crtc in ready {
            self.draw_screen(crtc);
        }
    }

    fn draw_screen(&mut self, crtc: crtc::Handle) {
        self.world.advance(self.start.elapsed());
        self.apply_effects();
        self.prepare_frame();
        let millis = self.start.elapsed().as_millis() as u32;
        let Backend::Udev(u) = &mut self.backend else { return };
        if u.monitors_off || !u.session.is_active() {
            return;
        }
        let Some(name) = u.heads.get(&crtc).map(|h| h.name.clone()) else { return };
        let Some(index) = self.screens.iter().position(|s| s.identity.connector == name && s.plugged()) else {
            return;
        };
        let screen = &self.screens[index];
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let mut elements = scene.elements(&mut u.renderer, index);
        // the pointer, drawn from the cursor theme when no app draws it
        let named = match &self.cursor {
            CursorImageStatus::Named(icon) => Some(icon.name()),
            _ => None,
        };
        if let Some(name) = named
            && let Some((_, at)) = self.world.pointer().filter(|(o, _)| *o == screen.id)
            && let Some(frame) = u.cursors.frame(name, screen.draw, millis)
        {
            let side = (u.cursors.size as f64 * screen.draw).round();
            let k = side / frame.image_size as f64;
            let x = screen.region.loc.x as f64 + at.x * screen.draw - frame.hotspot.0 as f64 * k;
            let y = screen.region.loc.y as f64 + at.y * screen.draw - frame.hotspot.1 as f64 * k;
            let (w, h) = frame.pixels;
            let size = ((w as f64 * k).round() as i32, (h as f64 * k).round() as i32);
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                &mut u.renderer,
                Point::from((x, y)),
                &frame.buffer,
                None,
                None,
                Some(size.into()),
                Kind::Cursor,
            ) {
                elements.insert(0, ScreenElement::Cursor(e));
            }
        }
        let Some(head) = u.heads.get_mut(&crtc) else { return };
        head.dirty = false;
        match head.surface.render_frame(&mut u.renderer, &elements, CLEAR, FrameFlags::DEFAULT) {
            Ok(result) if !result.is_empty => match head.surface.queue_frame(()) {
                Ok(()) => head.queued = true,
                Err(e) => tracing::warn!(screen = name, "showing a frame: {e}"),
            },
            Ok(_) => {
                // nothing new: apps still get their frame callbacks, a refresh later
                if head.idle_frames.is_none() {
                    let refresh = head.refresh;
                    let token =
                        self.handle.insert_source(Timer::from_duration(refresh), move |_, _, state: &mut Aleph| {
                            if let Backend::Udev(u) = &mut state.backend
                                && let Some(head) = u.heads.get_mut(&crtc)
                            {
                                head.idle_frames = None;
                            }
                            state.send_frames_to(&name);
                            TimeoutAction::Drop
                        });
                    if let (Ok(token), Backend::Udev(u)) = (token, &mut self.backend)
                        && let Some(head) = u.heads.get_mut(&crtc)
                    {
                        head.idle_frames = Some(token);
                    }
                }
            }
            Err(e) => tracing::warn!(screen = name, "drawing: {e:?}"),
        }
    }

    /// Frame callbacks for what one screen shows.
    fn send_frames_to(&mut self, name: &str) {
        let Some(screen) = self.screens.iter().find(|s| s.identity.connector == name && s.plugged()) else { return };
        let (id, output) = (screen.id, screen.output.clone());
        self.send_frames_on(id, &output);
    }

    /// Another VT took the screens and input devices.
    fn pause(&mut self) {
        let Backend::Udev(u) = &mut self.backend else { return };
        tracing::info!("session paused");
        u.libinput.suspend();
        u.outputs.pause();
    }

    /// Back on this VT: devices come back and every screen is drawn again.
    fn resume(&mut self) {
        let Backend::Udev(u) = &mut self.backend else { return };
        tracing::info!("session resumed");
        if u.libinput.resume().is_err() {
            tracing::warn!("input devices didn't come back");
        }
        if let Err(e) = u.outputs.lock().activate(false) {
            tracing::warn!("screens didn't come back: {e}");
        }
        for head in u.heads.values_mut() {
            head.queued = false;
            head.dirty = true;
            head.surface.reset_buffers();
        }
        self.scan_connectors();
        self.redraw = true;
    }

    /// `power-off-monitors` and `power-on-monitors`; any input turns them back on.
    pub fn monitors_power(&mut self, on: bool) {
        let Backend::Udev(u) = &mut self.backend else { return };
        if u.monitors_off != on {
            return;
        }
        u.monitors_off = !on;
        for head in u.heads.values_mut() {
            if on {
                head.queued = false;
                head.dirty = true;
                head.surface.reset_buffers();
            } else {
                let _ = head.surface.with_compositor(|c| c.clear());
            }
        }
        self.redraw = on;
    }

    /// Switches to another VT (Ctrl+Alt+F1…F12).
    pub fn change_vt(&mut self, vt: i32) -> bool {
        let Backend::Udev(u) = &mut self.backend else { return false };
        if let Err(e) = u.session.change_vt(vt) {
            tracing::warn!("switching to VT {vt}: {e}");
        }
        true
    }

    fn libinput_event(&mut self, event: InputEvent<LibinputInputBackend>) {
        if let Backend::Udev(u) = &self.backend
            && u.monitors_off
            && !matches!(event, InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. })
        {
            self.monitors_power(true);
        }
        type I = LibinputInputBackend;
        match event {
            InputEvent::DeviceAdded { mut device } => {
                self.configure_device(&mut device);
                if let Backend::Udev(u) = &mut self.backend {
                    u.devices.push(device);
                }
            }
            InputEvent::DeviceRemoved { device } => {
                if let Backend::Udev(u) = &mut self.backend {
                    u.devices.retain(|d| d != &device);
                }
            }
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotion { event } => {
                let (delta, raw) = (event.delta(), event.delta_unaccel());
                self.pointer_moved_by(delta, raw, event.time());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let screens: Vec<_> = self.screens.iter().filter(|s| s.plugged()).map(|s| s.layout).collect();
                if let Some(b) = aleph_core::layout::bounding_box(&screens) {
                    use smithay::backend::input::AbsolutePositionEvent;
                    let p = (b.x + event.x_transformed(b.w as i32), b.y + event.y_transformed(b.h as i32));
                    if let Some((output, at)) = self.locate_global(p.0, p.1) {
                        self.pointer_moved_to(output, at, event.time());
                    }
                }
            }
            InputEvent::PointerButton { event } => self.on_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_axis::<I>(event),
            InputEvent::GesturePinchBegin { event } => {
                self.gesture_begin(MouseInput::Pinch, GestureBeginEvent::<I>::fingers(&event))
            }
            InputEvent::GesturePinchUpdate { event } => {
                let (dx, dy) =
                    (GesturePinchUpdateEvent::<I>::delta_x(&event), GesturePinchUpdateEvent::<I>::delta_y(&event));
                self.gesture_update(Some(event.scale()), dx, dy)
            }
            InputEvent::GesturePinchEnd { .. } => self.gesture_end(),
            InputEvent::GestureSwipeBegin { event } => {
                self.gesture_begin(MouseInput::Swipe, GestureBeginEvent::<I>::fingers(&event))
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let (dx, dy) =
                    (GestureSwipeUpdateEvent::<I>::delta_x(&event), GestureSwipeUpdateEvent::<I>::delta_y(&event));
                self.gesture_update(None, dx, dy)
            }
            InputEvent::GestureSwipeEnd { .. } => self.gesture_end(),
            _ => {}
        }
    }

    /// Applies the configuration's trackpad or mouse settings to a device.
    fn configure_device(&self, device: &mut libinput::Device) {
        let input = &self.config().input;
        let settings = if device.config_tap_finger_count() > 0 { &input.trackpad } else { &input.mouse };
        if let Some(on) = settings.tap_to_click {
            let _ = device.config_tap_set_enabled(on);
        }
        if let Some(on) = settings.natural_scroll {
            let _ = device.config_scroll_set_natural_scroll_enabled(on);
        }
        if let Some(on) = settings.disable_while_typing {
            let _ = device.config_dwt_set_enabled(on);
        }
        if let Some(profile) = settings.accel_profile {
            let _ = device.config_accel_set_profile(match profile {
                AccelProfile::Flat => libinput::AccelProfile::Flat,
                AccelProfile::Adaptive => libinput::AccelProfile::Adaptive,
            });
        }
        if let Some(speed) = settings.accel_speed {
            let _ = device.config_accel_set_speed(speed);
        }
    }

    /// After a configuration reload: the devices take the new settings.
    pub fn reconfigure_devices(&mut self) {
        let Backend::Udev(u) = &mut self.backend else { return };
        let mut devices = std::mem::take(&mut u.devices);
        for d in &mut devices {
            self.configure_device(d);
        }
        if let Backend::Udev(u) = &mut self.backend {
            u.devices = devices;
        }
    }

    /// The mouse or trackpad moved: the pointer goes across screens that touch, and stops
    /// at the outer edges.
    fn pointer_moved_by(
        &mut self,
        delta: Point<f64, smithay::utils::Logical>,
        raw: Point<f64, smithay::utils::Logical>,
        time: smithay::backend::input::InputTime,
    ) {
        let (output, at) = match self.world.pointer() {
            Some(p) => p,
            None => {
                let Some(s) = self.screens.iter().find(|s| s.plugged()) else { return };
                (s.id, aleph_core::Point::new(s.layout.w / 2.0, s.layout.h / 2.0))
            }
        };
        let Some(screen) = self.screen(output) else { return };
        let (gx, gy) = (screen.layout.x + at.x + delta.x, screen.layout.y + at.y + delta.y);
        let (output, at) = self.locate_global(gx, gy).unwrap_or_else(|| {
            let r = screen.layout;
            let x = (gx - r.x).clamp(0.0, (r.w - 1.0).max(0.0));
            let y = (gy - r.y).clamp(0.0, (r.h - 1.0).max(0.0));
            (output, aleph_core::Point::new(x, y))
        });
        self.pointer_moved_to(output, at, time);
        let under = self.surface_under(output, at).map(|u| (u.surface, u.origin));
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        pointer.relative_motion(self, under, &RelativeMotionEvent { delta, delta_unaccel: raw, time });
        pointer.frame(self);
    }

    /// The screen at a point of the screen layout, and the point in its coordinates.
    fn locate_global(&self, x: f64, y: f64) -> Option<(OutputId, aleph_core::Point)> {
        self.screens.iter().filter(|s| s.plugged()).find_map(|s| {
            let r = s.layout;
            (x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
                .then(|| (s.id, aleph_core::Point::new(x - r.x, y - r.y)))
        })
    }
}

/// The mode asked for (`2560x1440` or `2560x1440@59.95`), or the screen's preferred one.
fn pick_mode(connector: &connector::Info, wanted: Option<&str>) -> Option<smithay::reexports::drm::control::Mode> {
    let modes = connector.modes();
    if let Some(wanted) = wanted {
        let (size, rate) = match wanted.split_once('@') {
            Some((s, r)) => (s, r.parse::<f64>().ok()),
            None => (wanted, None),
        };
        if let Some((w, h)) =
            size.split_once('x').and_then(|(w, h)| Some((w.parse::<u16>().ok()?, h.parse::<u16>().ok()?)))
        {
            let fitting = modes.iter().filter(|m| m.size() == (w, h));
            let best = match rate {
                Some(r) => fitting.min_by(|a, b| {
                    let d = |m: &&smithay::reexports::drm::control::Mode| (refresh_hz(m) - r).abs();
                    d(a).total_cmp(&d(b))
                }),
                None => fitting.max_by(|a, b| refresh_hz(a).total_cmp(&refresh_hz(b))),
            };
            if let Some(m) = best {
                return Some(*m);
            }
            tracing::warn!(mode = wanted, "the screen has no such mode; using its preferred one");
        }
    }
    modes.iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)).or(modes.first()).copied()
}

fn refresh_hz(m: &smithay::reexports::drm::control::Mode) -> f64 {
    let (htotal, vtotal) = (m.hsync().2 as f64, m.vsync().2 as f64);
    if htotal == 0.0 || vtotal == 0.0 {
        return m.vrefresh() as f64;
    }
    m.clock() as f64 * 1000.0 / (htotal * vtotal)
}

fn to_transform(t: aleph_config::Transform) -> Transform {
    use aleph_config::Transform as T;
    match t {
        T::Normal => Transform::Normal,
        T::R90 => Transform::_90,
        T::R180 => Transform::_180,
        T::R270 => Transform::_270,
        T::Flipped => Transform::Flipped,
        T::Flipped90 => Transform::Flipped90,
        T::Flipped180 => Transform::Flipped180,
        T::Flipped270 => Transform::Flipped270,
    }
}

/// libglvnd loads every installed EGL driver, tens of MB each; only the one for the GPU
/// that draws is needed. Its kernel driver tells which: the proprietary NVIDIA one, or
/// Mesa for the rest. Apps started later don't inherit the restriction.
fn only_this_gpus_egl_driver(device: &Path) {
    if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_some()
        || std::env::var_os("__EGL_VENDOR_LIBRARY_DIRS").is_some()
    {
        return;
    }
    let Some(card) = device.file_name() else { return };
    let driver = std::fs::read_link(Path::new("/sys/class/drm").join(card).join("device/driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    let Some(driver) = driver else { return };
    let library = if driver == "nvidia" { "libEGL_nvidia" } else { "libEGL_mesa" };
    let mut files = Vec::new();
    for dir in ["/etc/glvnd/egl_vendor.d", "/usr/share/glvnd/egl_vendor.d"] {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::read_to_string(&path).is_ok_and(|json| json.contains(library)) {
                files.push(path.to_string_lossy().into_owned());
            }
        }
    }
    if files.is_empty() {
        return;
    }
    tracing::info!(driver, egl = files.join(":"), "EGL driver");
    // SAFETY: still single-threaded; nothing reads the environment concurrently.
    unsafe { std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", files.join(":")) };
}

/// A login session tells apps what it is.
fn set_session_env() {
    for (key, value) in [("XDG_CURRENT_DESKTOP", "alephwm"), ("XDG_SESSION_DESKTOP", "alephwm")] {
        if std::env::var_os(key).is_none() {
            // SAFETY: still single-threaded; nothing reads the environment concurrently.
            unsafe { std::env::set_var(key, value) };
        }
    }
    // SAFETY: as above.
    unsafe { std::env::set_var("XDG_SESSION_TYPE", "wayland") };
}

/// D-Bus activated services (portals, notifications) and systemd user units learn where
/// this session's display is.
fn export_session_env(state: &Aleph) {
    let mut env = state.child_env();
    // the login PATH too, so services started for the session find the user's programs
    // (a screen-sharing chooser calling `alephwm`, say)
    for key in ["PATH", "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_SESSION_TYPE"] {
        if env.iter().any(|(k, _)| k == key) {
            continue;
        }
        if let Ok(v) = std::env::var(key) {
            env.push((key.into(), v));
        }
    }
    let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    let mut cmd = std::process::Command::new("dbus-update-activation-environment");
    cmd.arg("--systemd").args(&names).envs(env.iter().map(|(k, v)| (k, v)));
    match cmd.status() {
        Ok(s) if s.success() => {}
        Ok(s) => tracing::warn!("dbus-update-activation-environment: {s}"),
        Err(e) => tracing::warn!("dbus-update-activation-environment: {e}"),
    }
}
