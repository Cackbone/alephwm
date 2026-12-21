//! Screen capture (ext-image-copy-capture, with outputs as sources): grim and the
//! screencast portal. Older tools use wlr-screencopy (screencopy.rs), drawn the same way. A capture is the screen as drawn, zoom and view included, into a
//! client's shared-memory buffer. A session's first frame is taken at once; the next ones
//! when the screens are drawn again, so a still screen sends no frames.

use std::cell::Cell;
use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
use smithay::backend::renderer::element::{Element, Kind};
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::{Bind, ExportMem, Offscreen};
use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::utils::{Clock, Monotonic, Physical, Rectangle, Transform};
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler, OutputCaptureSourceState,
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
    /// Frames waiting for the screens to be drawn again.
    waiting: Vec<(SessionRef, Frame)>,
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

impl ImageCopyCaptureHandler for Aleph {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let index = self.capture_screen(source)?;
        let size = self.screens[index].region.size;
        Some(BufferConstraints {
            size: (size.w, size.h).into(),
            shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
            dma: None,
        })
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
    /// The screen a capture source shows, as an index into `screens`.
    fn capture_screen(&self, source: &ImageCaptureSource) -> Option<usize> {
        let output = source.user_data().get::<WeakOutput>()?.upgrade()?;
        self.screens.iter().position(|s| s.output == output && s.plugged())
    }

    /// After the screens were drawn: frames waiting for that are taken.
    pub fn capture_after_frame(&mut self) {
        for (session, frame) in std::mem::take(&mut self.capture.waiting) {
            self.capture_frame(&session, frame);
        }
        self.screencopy_after_frame();
    }

    fn capture_frame(&mut self, session: &SessionRef, frame: Frame) {
        let Some(index) = self.capture_screen(&session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        };
        let size = self.screens[index].region.size;
        if session.current_constraints().is_some_and(|c| (c.size.w, c.size.h) != (size.w, size.h)) {
            // the screen changed size: the client must allocate again
            session.update_constraints(BufferConstraints {
                size: (size.w, size.h).into(),
                shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
                dma: None,
            });
            frame.fail(CaptureFailureReason::BufferConstraints);
            return;
        }
        let whole = Rectangle::from_size(size);
        match self.render_capture(index, whole, &frame.buffer(), session.draw_cursor()) {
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
        let buffer_size = rect.size.to_logical(1).to_buffer(1, Transform::Normal);
        let mut texture: GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, buffer_size).map_err(|e| e.to_string())?;
        let mut fb = renderer.bind(&mut texture).map_err(|e| e.to_string())?;
        let elements: Vec<_> = scene
            .elements_for(renderer, index, true)
            .into_iter()
            .filter(|e| draw_cursor || e.kind() != Kind::Cursor)
            .map(|e| RelocateRenderElement::from_element(e, (-origin.x, -origin.y), Relocate::Relative))
            .collect();
        let mut damage = OutputDamageTracker::new(rect.size, 1.0, Transform::Normal);
        damage.render_output(renderer, &mut fb, 0, &elements, [0.0, 0.0, 0.0, 1.0]).map_err(|e| format!("{e:?}"))?;
        let mapping = renderer
            .copy_framebuffer(&fb, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)
            .map_err(|e| e.to_string())?;
        let rgba = renderer.map_texture(&mapping).map_err(|e| e.to_string())?;
        let (w, h) = (rect.size.w as usize, rect.size.h as usize);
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
