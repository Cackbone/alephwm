//! Screen capture for tools that predate the standard protocol (wlr-screencopy):
//! wf-recorder, and older screencast portals. The pictures are the ones of capture.rs: a
//! screen as drawn, zoom and view included, whole or a region of it, into a client's
//! shared-memory buffer. `copy` is answered at once; `copy_with_damage` (recorders) when
//! the screens are drawn again, or after a quarter second on a still screen, so recorders
//! stay responsive (they only notice Ctrl+C on a frame) without redrawing for nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use smithay::output::{Output, WeakOutput};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::utils::{Clock, Monotonic, Physical, Rectangle};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::Aleph;

const VERSION: u32 = 3;

/// The longest a recorder waits for a frame on a still screen.
const STILL_FRAME: Duration = Duration::from_millis(250);

pub struct ScreencopyState {
    #[allow(dead_code)] // holds its protocol global
    global: GlobalId,
    /// `copy_with_damage` frames waiting for the screens to be drawn again.
    waiting: Vec<(ZwlrScreencopyFrameV1, WlBuffer)>,
    /// Answers the waiting frames if the screens aren't drawn meanwhile.
    still: Option<RegistrationToken>,
}

impl ScreencopyState {
    pub fn new(dh: &DisplayHandle) -> ScreencopyState {
        let global = dh.create_global::<Aleph, ZwlrScreencopyManagerV1, _>(VERSION, ManagerGlobal);
        ScreencopyState { global, waiting: Vec::new(), still: None }
    }
}

pub struct ManagerGlobal;
/// Set once a client's first frame was asked for.
pub struct ManagerData(AtomicBool);

/// A capture asked for: which screen, which part of it in the screen's pixels, and
/// whether the pointer is drawn. `None` when it can't be taken (it has failed).
pub struct FrameData {
    target: Option<(WeakOutput, Rectangle<i32, Physical>, bool)>,
    used: AtomicBool,
    /// The client's first frame: taken at the next drawing even if nothing changed.
    first: bool,
}

impl GlobalDispatch2<ZwlrScreencopyManagerV1, Aleph> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut Aleph,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        data_init: &mut DataInit<'_, Aleph>,
    ) {
        data_init.init(resource, ManagerData(AtomicBool::new(false)));
    }
}

impl Dispatch2<ZwlrScreencopyManagerV1, Aleph> for ManagerData {
    fn request(
        &self,
        state: &mut Aleph,
        _client: &Client,
        _manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Aleph>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, area) = match request {
            Request::CaptureOutput { frame, overlay_cursor, output } => (frame, overlay_cursor != 0, output, None),
            Request::CaptureOutputRegion { frame, overlay_cursor, output, x, y, width, height } => {
                (frame, overlay_cursor != 0, output, Some((x, y, width, height)))
            }
            Request::Destroy => return,
            _ => return,
        };
        let target = Output::from_resource(&output).and_then(|output| {
            let screen = state.screens.iter().find(|s| s.output == output && s.plugged())?;
            let whole = Rectangle::from_size(screen.region.size);
            let rect = match area {
                None => whole,
                // the region is in the screen's logical coordinates
                Some((x, y, w, h)) => {
                    let s = screen.draw;
                    let at = |v: i32| (v as f64 * s).round() as i32;
                    let rect = Rectangle::new((at(x), at(y)).into(), (at(w), at(h)).into());
                    rect.intersection(whole)?
                }
            };
            (!rect.is_empty()).then(|| (output.downgrade(), rect, cursor))
        });
        let first = !self.0.swap(true, Ordering::Relaxed);
        let frame = data_init.init(frame, FrameData { target, used: AtomicBool::new(false), first });
        let data = frame.data::<FrameData>().expect("just set");
        match &data.target {
            Some((_, rect, _)) => {
                let (w, h) = (rect.size.w as u32, rect.size.h as u32);
                frame.buffer(wl_shm::Format::Xrgb8888, w, h, w * 4);
                if frame.version() >= 3 {
                    frame.buffer_done();
                }
            }
            None => frame.failed(),
        }
    }
}

impl Dispatch2<ZwlrScreencopyFrameV1, Aleph> for FrameData {
    fn request(
        &self,
        state: &mut Aleph,
        _client: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        use zwlr_screencopy_frame_v1::Request;
        let (buffer, with_damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        if self.used.swap(true, Ordering::Relaxed) {
            frame.post_error(zwlr_screencopy_frame_v1::Error::AlreadyUsed, "this frame was already copied");
            return;
        }
        if self.target.is_none() {
            frame.failed();
            return;
        }
        if with_damage {
            state.screencopy.waiting.push((frame.clone(), buffer));
            state.redraw |= self.first;
            if state.screencopy.still.is_none() {
                let timer = Timer::from_duration(STILL_FRAME);
                let token = state.handle.insert_source(timer, |_, _, state: &mut Aleph| {
                    state.screencopy.still = None;
                    state.screencopy_after_frame();
                    TimeoutAction::Drop
                });
                state.screencopy.still = token.ok();
            }
        } else {
            state.screencopy_copy(frame, &buffer, false);
        }
    }

    fn destroyed(&self, state: &mut Aleph, _client: ClientId, frame: &ZwlrScreencopyFrameV1) {
        state.screencopy.waiting.retain(|(f, _)| f != frame);
    }
}

impl Aleph {
    /// After the screens were drawn: recorders waiting for a new picture get it.
    pub fn screencopy_after_frame(&mut self) {
        if let Some(token) = self.screencopy.still.take() {
            self.handle.remove(token);
        }
        for (frame, buffer) in std::mem::take(&mut self.screencopy.waiting) {
            if frame.is_alive() {
                self.screencopy_copy(&frame, &buffer, true);
            }
        }
    }

    fn screencopy_copy(&mut self, frame: &ZwlrScreencopyFrameV1, buffer: &WlBuffer, damage: bool) {
        let Some(Some((output, rect, cursor))) = frame.data::<FrameData>().map(|d| d.target.clone()) else {
            frame.failed();
            return;
        };
        let index = output.upgrade().and_then(|o| self.screens.iter().position(|s| s.output == o && s.plugged()));
        // the screen is gone, or changed size since the client allocated its buffer
        let Some(index) = index.filter(|&i| Rectangle::from_size(self.screens[i].region.size).contains_rect(rect))
        else {
            frame.failed();
            return;
        };
        match self.render_capture(index, rect, buffer, cursor) {
            Ok(()) => {
                frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if damage && frame.version() >= 2 {
                    frame.damage(0, 0, rect.size.w as u32, rect.size.h as u32);
                }
                let now: Duration = Clock::<Monotonic>::new().now().into();
                let secs = now.as_secs();
                frame.ready((secs >> 32) as u32, secs as u32, now.subsec_nanos());
            }
            Err(e) => {
                tracing::warn!("screencopy: {e}");
                frame.failed();
            }
        }
    }
}
