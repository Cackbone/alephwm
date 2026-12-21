//! The lock screen (ext-session-lock). While locked, each screen shows only the lock
//! client's surface for it (black where it has none) and only those surfaces get input;
//! bindings are off unless marked `allow_when_locked`. A lock client that dies without
//! unlocking leaves the screens locked and black until another one locks and unlocks.

use std::sync::Mutex;
use std::time::Duration;

use smithay::input::pointer::MotionEvent;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Size};
use smithay::wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker};

use crate::state::{Aleph, Under};

#[derive(Default)]
pub struct LockState {
    /// The lock client's request, answered once a locked frame was drawn.
    pending: Option<SessionLocker>,
    /// A frame was drawn locked since the request.
    pub drawn: bool,
}

/// The lock surface a screen shows, kept with its output.
#[derive(Default)]
struct LockSlot(Mutex<Option<LockSurface>>);

/// The live lock surface for a screen, if any.
pub fn lock_surface(output: &Output) -> Option<WlSurface> {
    let slot = output.user_data().get::<LockSlot>()?;
    let s = slot.0.lock().unwrap();
    s.as_ref().filter(|s| s.alive()).map(|s| s.wl_surface().clone())
}

fn set_lock_surface(output: &Output, surface: Option<LockSurface>) {
    output.user_data().insert_if_missing_threadsafe(LockSlot::default);
    if let Some(slot) = output.user_data().get::<LockSlot>() {
        *slot.0.lock().unwrap() = surface;
    }
}

impl SessionLockHandler for Aleph {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        for screen in &self.screens {
            set_lock_surface(&screen.output, None);
        }
        self.lock = LockState { pending: Some(confirmation), drawn: false };
        self.world.set_locked(true);
        // grabs and drags end: nothing but the lock surfaces gets input
        self.drag = None;
        self.layer_focus = None;
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        keyboard.unset_grab(self);
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), smithay::backend::input::InputTime::now());
        self.refocus_for_lock();
    }

    fn unlock(&mut self) {
        for screen in &self.screens {
            set_lock_surface(&screen.output, None);
        }
        self.lock = LockState::default();
        self.world.set_locked(false);
        self.refocus_for_lock();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else { return };
        let Some(screen) = self.screen_of_output(&output) else { return };
        let size = Size::<u32, Logical>::from((screen.layout.w.round() as u32, screen.layout.h.round() as u32));
        surface.with_pending_state(|s| s.size = Some(size));
        surface.send_configure();
        set_lock_surface(&output, Some(surface));
        self.refocus_for_lock();
    }
}

impl Aleph {
    /// After locking, unlocking or a new lock surface: keyboard and pointer go where they
    /// now belong.
    fn refocus_for_lock(&mut self) {
        self.update_keyboard_focus();
        if let Some((output, at)) = self.world.pointer()
            && let Some(location) = self.to_global(output, at)
        {
            let under = self.surface_under(output, at).map(|u| (u.surface, u.origin));
            let pointer = self.seat.get_pointer().expect("the seat has a pointer");
            let time = smithay::backend::input::InputTime::now();
            pointer.motion(self, under, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
            pointer.frame(self);
        }
        self.redraw = true;
    }

    /// The surface holding the keyboard while locked: the lock surface of the active
    /// screen, or any.
    pub fn lock_focus(&self) -> Option<WlSurface> {
        let active = self.world.active_output().and_then(|o| self.screen(o)).and_then(|s| lock_surface(&s.output));
        active.or_else(|| self.screens.iter().find_map(|s| lock_surface(&s.output)))
    }

    /// What the pointer is over while locked: the screen's lock surface, all of it.
    pub fn lock_under(&self, output: aleph_core::OutputId, _at: aleph_core::Point) -> Option<Under> {
        let screen = self.screen(output)?;
        let surface = lock_surface(&screen.output)?;
        let origin = Point::<f64, Logical>::from((screen.layout.x, screen.layout.y));
        Some(Under { surface, origin, window: None, layer: None })
    }

    /// After a frame: the lock is confirmed once the screens were drawn locked, and the
    /// lock surfaces are told they can draw again.
    pub fn lock_after_frame(&mut self) {
        if self.lock.drawn
            && let Some(confirmation) = self.lock.pending.take()
        {
            confirmation.lock();
        }
        if !self.world.is_locked() {
            return;
        }
        let time = self.start.elapsed();
        for screen in self.screens.iter().filter(|s| s.plugged()) {
            if let Some(surface) = lock_surface(&screen.output) {
                let output = screen.output.clone();
                smithay::desktop::utils::send_frames_surface_tree(
                    &surface,
                    &output,
                    time,
                    Some(Duration::from_secs(1)),
                    |_, _| Some(output.clone()),
                );
            }
        }
    }
}
