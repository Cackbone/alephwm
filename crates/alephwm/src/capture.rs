//! Screen and window capture (ext-image-copy-capture): grim and the screencast portal.
//! Older tools use wlr-screencopy (screencopy.rs), drawn the same way.
//!
//! A screen is captured as drawn, zoom and view included. A window (picked through
//! ext-foreign-toplevel-list) is drawn on its own at its real size, wherever it is: on
//! another desktop, panned away, zoomed out or covered. Captures go into a client's
//! shared-memory buffer. A session's first frame is taken at once; the next ones when
//! there is something new (the screens drawn again, the window drawing a new picture), so
//! a still screen or window sends no frames.

use std::cell::Cell;
use std::collections::HashSet;
use std::time::Duration;

use aleph_core::WindowId;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
use smithay::backend::renderer::element::{AsRenderElements, Element, Kind, RenderElement};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, ExportMem, Offscreen};
use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::utils::{Clock, Monotonic, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelWeakHandle};
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler, OutputCaptureSourceState,
    ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{
    BufferConstraints, CaptureFailureReason, Frame, FrameRef, ImageCopyCaptureHandler, ImageCopyCaptureState, Session,
    SessionRef,
};

use crate::render::SceneRef;
use crate::state::Aleph;

#[derive(Default)]
pub struct CaptureState {
    sessions: Vec<Session>,
    /// Frames waiting for something new: the screens drawn again, or the window drawing.
    waiting: Vec<(SessionRef, Frame)>,
    /// Captured windows that drew a new picture since their last frame.
    dirty: HashSet<WindowId>,
}

/// What a capture shows.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    /// A screen, as an index into `screens`.
    Screen(usize),
    Window(WindowId),
}

/// Marks a session that already got its first frame.
struct Started(Cell<bool>);

impl ImageCaptureSourceHandler for Aleph {}

impl OutputCaptureSourceHandler for Aleph {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_source_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ToplevelCaptureSourceHandler for Aleph {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.toplevel_capture_source_state
    }

    fn toplevel_source_created(&mut self, source: ImageCaptureSource, toplevel: ForeignToplevelHandle) {
        source.user_data().insert_if_missing(|| toplevel.downgrade());
    }
}

fn shm_constraints(size: Size<i32, Physical>) -> BufferConstraints {
    BufferConstraints {
        size: (size.w, size.h).into(),
        shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
        dma: None,
    }
}

impl ImageCopyCaptureHandler for Aleph {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let size = self.capture_size(self.capture_source(source)?)?;
        Some(shm_constraints(size))
    }

    fn new_session(&mut self, session: Session) {
        self.capture.sessions.push(session);
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        session.user_data().insert_if_missing(|| Started(Cell::new(false)));
        let started = session.user_data().get::<Started>().expect("inserted above");
        if started.0.replace(true) {
            self.capture.waiting.push((session.clone(), frame));
        } else {
            self.capture_frame(session, frame);
        }
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        self.capture.waiting.retain(|(_, f)| *f != frame);
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.capture.sessions.retain(|s| *s != session);
        self.capture.waiting.retain(|(s, _)| *s != session);
    }
}

impl Aleph {
    /// What a capture source shows: a plugged screen, or a window that may be captured.
    fn capture_source(&self, source: &ImageCaptureSource) -> Option<Source> {
        if let Some(output) = source.user_data().get::<WeakOutput>() {
            let output = output.upgrade()?;
            return self.screens.iter().position(|s| s.output == output && s.plugged()).map(Source::Screen);
        }
        let handle = source.user_data().get::<ForeignToplevelWeakHandle>()?.upgrade()?;
        let id = *handle.user_data().get::<WindowId>()?;
        let w = self.world.window(id).filter(|w| w.mapped && !w.props.hide_from_capture)?;
        self.win(w.id).map(|_| Source::Window(id))
    }

    /// The size of a capture, in pixels.
    fn capture_size(&self, source: Source) -> Option<Size<i32, Physical>> {
        match source {
            Source::Screen(index) => Some(self.screens[index].region.size),
            Source::Window(id) => {
                let geo = self.win(id)?.window.geometry();
                let scale = self.window_capture_scale(id);
                let size = Size::from((
                    (geo.size.w as f64 * scale).round() as i32,
                    (geo.size.h as f64 * scale).round() as i32,
                ));
                (size.w > 0 && size.h > 0).then_some(size)
            }
        }
    }

    /// A window is captured at the scale of the screen it belongs to, as it draws there.
    fn window_capture_scale(&self, id: WindowId) -> f64 {
        self.world
            .window_output(id)
            .and_then(|o| self.screen(o))
            .map(|s| s.output.current_scale().fractional_scale())
            .unwrap_or(1.0)
    }

    /// After the screens were drawn: screen frames waiting for that are taken.
    pub fn capture_after_frame(&mut self) {
        let waiting = std::mem::take(&mut self.capture.waiting);
        for (session, frame) in waiting {
            if matches!(self.capture_source(&session.source()), Some(Source::Window(_))) {
                self.capture.waiting.push((session, frame));
            } else {
                self.capture_frame(&session, frame);
            }
        }
        self.screencopy_after_frame();
    }

    /// A window drew a new picture: frames waiting for it can be taken.
    pub fn window_committed_for_capture(&mut self, id: WindowId) {
        if self.capture.sessions.iter().any(|s| self.capture_source(&s.source()) == Some(Source::Window(id))) {
            self.capture.dirty.insert(id);
        }
    }

    /// Frames of windows that drew something new since their last one are taken.
    pub fn capture_windows(&mut self) {
        if self.capture.dirty.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut self.capture.waiting);
        for (session, frame) in waiting {
            match self.capture_source(&session.source()) {
                Some(Source::Window(id)) if self.capture.dirty.contains(&id) => self.capture_frame(&session, frame),
                Some(_) => self.capture.waiting.push((session, frame)),
                None => frame.fail(CaptureFailureReason::Stopped),
            }
        }
        let waiting_on: HashSet<WindowId> = self
            .capture
            .waiting
            .iter()
            .filter_map(|(s, _)| match self.capture_source(&s.source()) {
                Some(Source::Window(id)) => Some(id),
                _ => None,
            })
            .collect();
        // a window whose frame wasn't asked for yet stays new for when it is
        self.capture.dirty.retain(|id| waiting_on.contains(id));
    }

    /// A window closed: its captures end.
    pub fn stop_window_captures(&mut self, id: WindowId) {
        let sessions = std::mem::take(&mut self.capture.sessions);
        for session in sessions {
            let source = session.source();
            let ends = source
                .user_data()
                .get::<ForeignToplevelWeakHandle>()
                .and_then(|h| h.upgrade())
                .is_none_or(|h| h.user_data().get::<WindowId>() == Some(&id));
            if ends && source.user_data().get::<WeakOutput>().is_none() {
                for (_, frame) in self.capture.waiting.extract_if(.., |(s, _)| session == *s) {
                    frame.fail(CaptureFailureReason::Stopped);
                }
                session.stop();
            } else {
                self.capture.sessions.push(session);
            }
        }
        self.capture.dirty.remove(&id);
    }

    fn capture_frame(&mut self, session: &SessionRef, frame: Frame) {
        let Some(source) = self.capture_source(&session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        };
        let Some(size) = self.capture_size(source) else {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        };
        if session.current_constraints().is_some_and(|c| (c.size.w, c.size.h) != (size.w, size.h)) {
            // the screen or window changed size: the client must allocate again
            session.update_constraints(shm_constraints(size));
            frame.fail(CaptureFailureReason::BufferConstraints);
            return;
        }
        let result = match source {
            Source::Screen(index) => {
                self.render_capture(index, Rectangle::from_size(size), &frame.buffer(), session.draw_cursor())
            }
            Source::Window(id) => {
                let result = self.render_window_capture(id, size, &frame.buffer());
                self.capture.dirty.remove(&id);
                self.window_frame_callback(id);
                result
            }
        };
        match result {
            Ok(()) => {
                let now: Duration = Clock::<Monotonic>::new().now().into();
                frame.success(Transform::Normal, None, now);
            }
            Err(e) => {
                tracing::warn!("capture: {e}");
                frame.fail(CaptureFailureReason::Unknown);
            }
        }
    }

    /// Draws part of screen `index` as it is shown into a client's shared-memory buffer.
    /// `rect` is in the screen's pixels, from its top left corner.
    pub fn render_capture(
        &mut self,
        index: usize,
        rect: Rectangle<i32, Physical>,
        buffer: &WlBuffer,
        draw_cursor: bool,
    ) -> Result<(), String> {
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let origin = scene.screens[index].region.loc + rect.loc;
        let renderer = self.backend.renderer();
        let elements: Vec<_> = scene
            .elements_for(renderer, index, true)
            .into_iter()
            .filter(|e| draw_cursor || e.kind() != Kind::Cursor)
            .map(|e| RelocateRenderElement::from_element(e, (-origin.x, -origin.y), Relocate::Relative))
            .collect();
        draw_into_shm(renderer, rect.size, &elements, [0.0, 0.0, 0.0, 1.0], buffer)
    }

    /// Draws a window alone, at its real size, into a client's shared-memory buffer.
    fn render_window_capture(
        &mut self,
        id: WindowId,
        size: Size<i32, Physical>,
        buffer: &WlBuffer,
    ) -> Result<(), String> {
        let scale = self.window_capture_scale(id);
        let Some(win) = self.windows.iter().find(|w| w.id == id) else { return Err("the window is gone".into()) };
        let window = win.window.clone();
        let geo = window.geometry();
        let origin = Point::<i32, Physical>::from((
            (-geo.loc.x as f64 * scale).round() as i32,
            (-geo.loc.y as f64 * scale).round() as i32,
        ));
        let renderer = self.backend.renderer();
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            window.render_elements(renderer, origin, Scale::from(scale), 1.0);
        draw_into_shm(renderer, size, &elements, [0.0; 4], buffer)
    }

    /// A captured window may draw its next picture, even when no screen shows it.
    fn window_frame_callback(&mut self, id: WindowId) {
        let output = self
            .world
            .window_output(id)
            .and_then(|o| self.screen(o))
            .or_else(|| self.screens.iter().find(|s| s.plugged()))
            .map(|s| s.output.clone());
        let (Some(output), Some(win)) = (output, self.win(id)) else { return };
        let time = self.start.elapsed();
        win.window.send_frame(&output, time, None, |_, _| Some(output.clone()));
    }
}

/// Draws `elements` into a client's shared-memory buffer of `size` pixels.
fn draw_into_shm<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    elements: &[E],
    clear: [f32; 4],
    buffer: &WlBuffer,
) -> Result<(), String> {
    let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
    let mut texture: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, buffer_size).map_err(|e| e.to_string())?;
    let mut fb = renderer.bind(&mut texture).map_err(|e| e.to_string())?;
    let mut damage = OutputDamageTracker::new(size, 1.0, Transform::Normal);
    damage.render_output(renderer, &mut fb, 0, elements, clear).map_err(|e| format!("{e:?}"))?;
    let mapping = renderer
        .copy_framebuffer(&fb, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)
        .map_err(|e| e.to_string())?;
    let rgba = renderer.map_texture(&mapping).map_err(|e| e.to_string())?;
    let (w, h) = (size.w as usize, size.h as usize);
    smithay::wayland::shm::with_buffer_contents_mut(buffer, |ptr, len, data| {
        let (offset, stride) = (data.offset as usize, data.stride as usize);
        if data.width as usize != w || data.height as usize != h || offset + stride * h > len {
            return Err("the buffer doesn't match the captured area".to_string());
        }
        // SAFETY: the pool is `len` bytes long and the rows written stay inside it
        let out = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        for y in 0..h {
            let src = &rgba[y * w * 4..(y + 1) * w * 4];
            let dst = &mut out[offset + y * stride..offset + y * stride + w * 4];
            // RGBA bytes to the little-endian ARGB/XRGB layout: B, G, R, A
            for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                *d = [s[2], s[1], s[0], s[3]];
            }
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?
}

impl Aleph {
    /// A window is closing: its last picture fades out where it was (for
    /// `[view] animation_ms`).
    pub fn keep_closing_picture(&mut self, id: aleph_core::WindowId) {
        use smithay::backend::renderer::element::AsRenderElements;
        use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
        use smithay::backend::renderer::element::texture::TextureBuffer;
        use smithay::backend::renderer::gles::GlesRenderer;
        use smithay::utils::{Point, Scale, Size};

        let duration = Duration::from_millis(self.world.config().view.animation_ms as u64);
        if duration.is_zero() {
            return;
        }
        let Some((index, v)) =
            self.screens.iter().enumerate().find_map(|(i, s)| {
                self.world.visible_windows(s.id).into_iter().find(|v| v.window == id).map(|v| (i, v))
            })
        else {
            return;
        };
        let Some(win) = self.windows.iter().find(|w| w.id == id) else { return };
        let s = self.screens[index].draw;
        let size: Size<i32, Physical> = Size::from(((v.rect.w * s).round() as i32, (v.rect.h * s).round() as i32));
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        let scale = s * v.zoom;
        let geo = win.window.geometry();
        let renderer = self.backend.renderer();
        let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
        let Ok(mut texture) = renderer.create_buffer(Fourcc::Abgr8888, buffer_size) else { return };
        {
            let Ok(mut fb) = renderer.bind(&mut texture) else { return };
            let origin = Point::<i32, Physical>::from((
                (-geo.loc.x as f64 * scale).round() as i32,
                (-geo.loc.y as f64 * scale).round() as i32,
            ));
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                win.window.render_elements(renderer, origin, Scale::from(scale), 1.0);
            let mut damage = OutputDamageTracker::new(size, 1.0, Transform::Normal);
            if damage.render_output(renderer, &mut fb, 0, &elements, [0.0; 4]).is_err() {
                return;
            }
        }
        let texture = TextureBuffer::from_texture(renderer, texture, 1, Transform::Normal, None);
        let start = self.world.now();
        self.screens[index].closing.push(crate::state::Closing { texture, rect: v.rect, start, duration });
    }

    /// Whether frames must keep coming: the view or windows moving, windows fading out.
    pub fn animating(&self) -> bool {
        self.world.is_animating() || self.screens.iter().any(|s| !s.closing.is_empty())
    }
}
