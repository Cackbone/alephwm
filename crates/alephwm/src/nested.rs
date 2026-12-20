//! Running in a window inside another session: the configured screens side by side.

use std::path::PathBuf;
use std::sync::Arc;

use aleph_config::Config;
use smithay::backend::input::{AbsolutePositionEvent, Event, InputEvent};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent, WinitInput};
use smithay::reexports::calloop::{
    self, EventIterator, EventLoop, EventSource, Poll, PostAction, Readiness, Token, TokenFactory,
};
use smithay::reexports::wayland_server::Display;
use smithay::reexports::winit::dpi::PhysicalSize;
use smithay::reexports::winit::window::WindowAttributes;
use smithay::utils::{Physical, Point, Transform};

use crate::backend::{Backend, Nested, place_screens};
use crate::render::SceneRef;
use crate::state::{Aleph, Screen};

pub fn run(config: Arc<Config>, config_path: PathBuf) -> anyhow::Result<()> {
    let mut event_loop: EventLoop<'static, Aleph> = EventLoop::try_new()?;
    let display: Display<Aleph> = Display::new()?;
    let (placed, total) = place_screens(&config);

    let attrs = WindowAttributes::default()
        .with_title("AlephWM")
        .with_surface_size(PhysicalSize::new(total.w as u32, total.h as u32));
    let (graphics, winit_loop) =
        winit::init_from_attributes::<GlesRenderer>(attrs).map_err(|e| anyhow::anyhow!("can't open a window: {e}"))?;
    let damage = OutputDamageTracker::new(total, 1.0, Transform::Flipped180);
    let backend = Backend::Nested(Box::new(Nested { graphics, damage, size: total, host_cursor: None }));

    let mut state =
        Aleph::new(display, event_loop.handle(), event_loop.get_signal(), config, config_path, true, backend)?;
    state.init_buffers();
    state.add_screens(placed);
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
            _ => {}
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
        let x = (p.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0) - r.loc.x) / screen.scale;
        let y = (p.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0) - r.loc.y) / screen.scale;
        Some((screen.id, aleph_core::Point::new(x, y)))
    }

    fn nested_render(&mut self) {
        self.world.advance(self.start.elapsed());
        self.apply_effects();
        self.prepare_frame();
        let cursor = self.cursor.clone();
        self.backend.set_cursor(&cursor);
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let Backend::Nested(n) = &mut self.backend else { return };
        let age = n.graphics.buffer_age().unwrap_or(0);
        let rendered = match n.graphics.bind() {
            Ok((renderer, mut framebuffer)) => {
                let mut elements = Vec::new();
                for i in 0..scene.screens.len() {
                    elements.extend(scene.elements(renderer, i));
                }
                match n.damage.render_output(renderer, &mut framebuffer, age, &elements, [0.0, 0.0, 0.0, 1.0]) {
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
