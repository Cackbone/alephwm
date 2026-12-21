//! Running in a window inside another session: the configured screens side by side.

use std::path::PathBuf;
use std::sync::Arc;

use aleph_config::Config;
use aleph_config::MouseInput;
use smithay::backend::input::{
    AbsolutePositionEvent, Event, GestureBeginEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputEvent,
};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent, WinitGraphicsBackend, WinitInput};
use smithay::reexports::calloop::{
    self, EventIterator, EventLoop, EventSource, Poll, PostAction, Readiness, Token, TokenFactory,
};
use smithay::reexports::wayland_server::Display;
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::monitor::Fullscreen;
use smithay::reexports::winit::platform::wayland::WindowAttributesWayland;
use smithay::reexports::winit::window::WindowAttributes;
use smithay::utils::{Physical, Point, Size, Transform};

use crate::backend::{Backend, Nested, place_screens};
use crate::render::SceneRef;
use crate::state::{Aleph, Screen};

pub fn run(config: Arc<Config>, config_path: PathBuf) -> anyhow::Result<()> {
    let mut event_loop: EventLoop<'static, Aleph> = EventLoop::try_new()?;
    let display: Display<Aleph> = Display::new()?;
    // the window's size in the host's logical pixels: the screens' logical sizes
    let (_, logical) = place_screens(&config, 1.0);

    let attrs = WindowAttributes::default()
        .with_title("AlephWM")
        .with_surface_size(LogicalSize::new(logical.w as u32, logical.h as u32))
        .with_platform_attributes(Box::new(WindowAttributesWayland::default().with_name("alephwm", "alephwm")));
    let (graphics, winit_loop) =
        winit::init_from_attributes::<GlesRenderer>(attrs).map_err(|e| anyhow::anyhow!("can't open a window: {e}"))?;
    fit_host(&graphics, logical);
    if let Some(name) = &config.nested.host_output {
        fullscreen_on(&graphics, name);
    }
    // the host shows the window at its own scale (which may not be the scale of the screen
    // it ends up on): drawing at that density keeps apps sharp
    let density = graphics.scale_factor();
    let (placed, _) = place_screens(&config, density);
    let size = graphics.window_size();
    let damage = OutputDamageTracker::new(size, 1.0, Transform::Flipped180);
    let backend = Backend::Nested(Box::new(Nested { graphics, damage, size, host_cursor: None }));

    let mut state =
        Aleph::new(display, event_loop.handle(), event_loop.get_signal(), config, config_path, true, backend)?;
    state.init_buffers();
    state.add_screens(placed);
    state.fit_screens(size);
    state.apply_effects();

    event_loop
        .handle()
        .insert_source(HostWindow(winit_loop), |event, _, state| match event {
            WinitEvent::Input(event) => state.nested_input(event),
            WinitEvent::Redraw => state.nested_render(),
            WinitEvent::CloseRequested => state.signal.stop(),
            WinitEvent::Resized { .. } | WinitEvent::Focus(_) => state.redraw = true,
        })
        .map_err(|e| anyhow::anyhow!("window events: {e}"))?;

    state.start_session();
    tracing::info!(socket = ?state.socket_name, "running in a window");
    event_loop.run(None, &mut state, |state| state.idle())?;
    state.stop_session();
    Ok(())
}

/// Shrinks the window, keeping its shape, if it wouldn't fit on the smallest of the host's
/// screens: the window can land on any of them. Sizes are the host's logical pixels.
fn fit_host(graphics: &WinitGraphicsBackend<GlesRenderer>, want: Size<i32, Physical>) {
    let window = graphics.window();
    let screens: Vec<(f64, f64)> = window
        .available_monitors()
        .filter_map(|m| {
            let size = m.current_video_mode()?.size();
            let scale = m.scale_factor().max(0.1);
            Some((size.width as f64 / scale, size.height as f64 / scale))
        })
        .collect();
    let w = screens.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
    let h = screens.iter().map(|s| s.1).fold(f64::INFINITY, f64::min);
    if screens.is_empty() {
        return;
    }
    let f = (0.9 * w / want.w as f64).min(0.8 * h / want.h as f64);
    if f < 1.0 {
        let size = LogicalSize::new((want.w as f64 * f) as u32, (want.h as f64 * f) as u32);
        let _ = window.request_surface_size(size.into());
    }
}

/// Asks the host to show the window fullscreen on one of its screens.
fn fullscreen_on(graphics: &WinitGraphicsBackend<GlesRenderer>, name: &str) {
    let window = graphics.window();
    let monitors: Vec<_> = window.available_monitors().collect();
    match monitors.iter().find(|m| m.name().as_deref() == Some(name)) {
        Some(m) => window.set_fullscreen(Some(Fullscreen::Borderless(Some(m.clone())))),
        None => {
            let names: Vec<String> = monitors.iter().filter_map(|m| m.name().map(|n| n.into_owned())).collect();
            tracing::warn!("no host screen named {name} (there are: {}); opening as a window", names.join(", "));
        }
    }
}

impl Aleph {
    fn nested_input(&mut self, event: InputEvent<WinitInput>) {
        match event {
            InputEvent::Keyboard { event } => self.on_key::<WinitInput>(event),
            InputEvent::PointerMotionAbsolute { event } => {
                let Backend::Nested(n) = &self.backend else { return };
                let size = n.graphics.window_size();
                let p = event.position_transformed(size.to_logical(1));
                if let Some((output, at)) = self.nested_locate(Point::from((p.x, p.y))) {
                    self.pointer_moved_to(output, at, event.time());
                }
            }
            InputEvent::PointerButton { event } => self.on_button::<WinitInput>(event),
            InputEvent::PointerAxis { event } => self.on_axis::<WinitInput>(event),
            InputEvent::GesturePinchBegin { event } => {
                self.gesture_begin(MouseInput::Pinch, GestureBeginEvent::<WinitInput>::fingers(&event))
            }
            InputEvent::GesturePinchUpdate { event } => {
                let (dx, dy) = (
                    GesturePinchUpdateEvent::<WinitInput>::delta_x(&event),
                    GesturePinchUpdateEvent::<WinitInput>::delta_y(&event),
                );
                self.gesture_update(Some(event.scale()), dx, dy)
            }
            InputEvent::GesturePinchEnd { .. } => self.gesture_end(),
            InputEvent::GestureSwipeBegin { event } => {
                self.gesture_begin(MouseInput::Swipe, GestureBeginEvent::<WinitInput>::fingers(&event))
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let (dx, dy) = (
                    GestureSwipeUpdateEvent::<WinitInput>::delta_x(&event),
                    GestureSwipeUpdateEvent::<WinitInput>::delta_y(&event),
                );
                self.gesture_update(None, dx, dy)
            }
            InputEvent::GestureSwipeEnd { .. } => self.gesture_end(),
            other => tracing::debug!("input from the host not handled: {other:?}"),
        }
    }

    /// The screen under a point of the window, and the point in its coordinates.
    fn nested_locate(&self, p: Point<f64, Physical>) -> Option<(aleph_core::OutputId, aleph_core::Point)> {
        let screen = self.screens.iter().filter(|s| s.plugged()).min_by(|a, b| {
            let d = |s: &Screen| {
                let r = s.region.to_f64();
                let cx = p.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0);
                let cy = p.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0);
                (cx - p.x).powi(2) + (cy - p.y).powi(2)
            };
            d(a).total_cmp(&d(b))
        })?;
        let r = screen.region.to_f64();
        let x = (p.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0) - r.loc.x) / screen.draw;
        let y = (p.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0) - r.loc.y) / screen.draw;
        Some((screen.id, aleph_core::Point::new(x, y)))
    }

    fn nested_render(&mut self) {
        // the host may have resized the window
        if let Backend::Nested(n) = &mut self.backend {
            let size = n.graphics.window_size();
            if size != n.size {
                n.size = size;
                n.damage = OutputDamageTracker::new(size, 1.0, Transform::Flipped180);
                self.fit_screens(size);
            }
        }
        self.world.advance(self.start.elapsed());
        self.apply_effects();
        self.prepare_frame();
        let cursor = self.cursor.clone();
        self.backend.set_cursor(&cursor);
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let Backend::Nested(n) = &mut self.backend else { return };
        // Each frame is drawn whole: the window's buffer age can only be asked while it is
        // the current target, which uploading apps' buffers in between frames undoes.
        let age = 0;
        let rendered = match n.graphics.bind() {
            Ok((renderer, mut framebuffer)) => {
                let mut elements = Vec::new();
                for i in 0..scene.screens.len() {
                    elements.extend(scene.elements(renderer, i));
                }
                match n.damage.render_output(renderer, &mut framebuffer, age, &elements, crate::render::BACKDROP) {
                    Ok(r) => Some(r.damage.cloned()),
                    Err(e) => {
                        tracing::warn!("render: {e:?}");
                        None
                    }
                }
            }
            Err(e) => {
                tracing::warn!("bind: {e}");
                None
            }
        };
        if let Some(damage) = rendered {
            let _ = n.graphics.submit(damage.as_deref());
        }
        self.redraw = false;
        self.send_frames();
    }
}

/// The host window's events, ending the session when the host goes away (the plain source
/// just stops delivering events).
struct HostWindow(winit::WinitEventLoop);

impl EventSource for HostWindow {
    type Event = WinitEvent;
    type Metadata = ();
    type Ret = ();
    type Error = std::io::Error;

    const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

    fn process_events<F>(&mut self, readiness: Readiness, token: Token, mut callback: F) -> std::io::Result<PostAction>
    where
        F: FnMut(WinitEvent, &mut ()),
    {
        let action = self.0.process_events(readiness, token, &mut callback)?;
        if action == PostAction::Remove {
            callback(WinitEvent::CloseRequested, &mut ());
        }
        Ok(action)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.0.register(poll, factory)
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.0.reregister(poll, factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.0.unregister(poll)
    }

    fn before_sleep(&mut self) -> calloop::Result<Option<(Readiness, Token)>> {
        self.0.before_sleep()
    }

    fn before_handle_events(&mut self, events: EventIterator<'_>) {
        self.0.before_handle_events(events)
    }
}
