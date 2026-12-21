//! Keyboard and pointer input: bindings first, then the apps.

use aleph_config::{Mods, MouseAction, MouseContext, MouseInput};
use aleph_core::layout::Edges;
use aleph_core::{OutputId, Point, WindowId};
use smithay::backend::input::{
    Axis, AxisSource, ButtonState, Event, InputBackend, InputTime, KeyState, KeyboardKeyEvent, PointerAxisEvent,
    PointerButtonEvent,
};
use smithay::input::keyboard::{FilterResult, ModifiersState};
use smithay::input::keyboard::{Keycode, xkb};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, Focus, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use std::time::Duration;

use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, SERIAL_COUNTER, Serial};
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};

use crate::state::Aleph;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

/// Input bookkeeping.
#[derive(Default)]
pub struct InputState {
    /// Keys and buttons a binding took: their release is not sent to the app either.
    pub suppressed_keys: std::collections::HashSet<u32>,
    pub suppressed_buttons: std::collections::HashSet<u32>,
    /// Scrolling accumulated towards the next scroll-binding step.
    pub scroll_acc: f64,
    /// The bound key being held, repeating.
    pub repeat: Option<Repeat>,
    /// The touchpad gesture a binding is following.
    pub gesture: Option<Gesture>,
}

#[derive(Debug, Clone, Copy)]
pub enum Gesture {
    Zoom { output: OutputId, scale: f64 },
    Pan { output: OutputId },
}

pub struct Repeat {
    keycode: u32,
    mods: Mods,
    raw: Option<u32>,
    modified: u32,
    timer: RegistrationToken,
}

/// A drag the compositor runs: moving or resizing a window, or dragging the canvas.
pub struct Drag {
    pub window: Option<WindowId>,
    pub kind: DragKind,
    /// The screen it started on: resize and pan deltas use its coordinates.
    pub output: OutputId,
    pub last: Point,
}

#[derive(Clone, Copy, PartialEq)]
pub enum DragKind {
    Move,
    Resize,
    Pan,
}

fn mods_of(m: &ModifiersState) -> Mods {
    let mut out = Mods::NONE;
    if m.shift {
        out |= Mods::SHIFT;
    }
    if m.ctrl {
        out |= Mods::CTRL;
    }
    if m.alt {
        out |= Mods::ALT;
    }
    if m.logo {
        out |= Mods::SUPER;
    }
    out
}

impl Aleph {
    pub fn on_key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        self.key(event.key_code(), event.state(), event.time());
    }

    fn key(&mut self, keycode: Keycode, state: KeyState, time: InputTime) {
        self.activity();
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        if state == KeyState::Released && self.input.repeat.as_ref().is_some_and(|r| r.keycode == keycode.raw()) {
            self.stop_repeat();
        }
        let repeat = keyboard.input(self, keycode, state, SERIAL_COUNTER.next_serial(), time, |data, mods, handle| {
            data.world.modifiers_changed(mods_of(mods));
            if state == KeyState::Released {
                // the release of a key a binding took doesn't reach the app either
                return if data.input.suppressed_keys.remove(&keycode.raw()) {
                    FilterResult::Intercept(None)
                } else {
                    FilterResult::Forward
                };
            }
            let raw = handle.raw_syms().first().map(|k| k.raw());
            let modified = handle.modified_sym().raw();
            // Ctrl+Alt+F1…F12, on real screens
            let vt = xkb::keysyms::KEY_XF86Switch_VT_1..=xkb::keysyms::KEY_XF86Switch_VT_12;
            if vt.contains(&modified) && data.change_vt((modified - vt.start() + 1) as i32) {
                data.input.suppressed_keys.insert(keycode.raw());
                return FilterResult::Intercept(None);
            }
            let mods = mods_of(mods);
            let locked = data.world.is_locked();
            match data.world.key_pressed(mods, raw, modified, false, locked) {
                Some(repeats) => {
                    data.input.suppressed_keys.insert(keycode.raw());
                    FilterResult::Intercept(repeats.then_some((mods, raw, modified)))
                }
                None => FilterResult::Forward,
            }
        });
        if let Some(Some((mods, raw, modified))) = repeat {
            self.start_repeat(keycode.raw(), mods, raw, modified);
        }
        self.apply_effects();
    }

    fn start_repeat(&mut self, keycode: u32, mods: Mods, raw: Option<u32>, modified: u32) {
        self.stop_repeat();
        let kb = &self.config().input.keyboard;
        let delay = Duration::from_millis(kb.repeat_delay.max(1) as u64);
        let every = Duration::from_millis((1000 / kb.repeat_rate.max(1)) as u64);
        let timer = self.handle.insert_source(Timer::from_duration(delay), move |_, _, state: &mut Aleph| {
            let Some(r) = &state.input.repeat else { return TimeoutAction::Drop };
            let (mods, raw, modified) = (r.mods, r.raw, r.modified);
            let locked = state.world.is_locked();
            let again = state.world.key_pressed(mods, raw, modified, true, locked) == Some(true);
            state.apply_effects();
            if again {
                TimeoutAction::ToDuration(every)
            } else {
                state.input.repeat = None;
                TimeoutAction::Drop
            }
        });
        if let Ok(timer) = timer {
            self.input.repeat = Some(Repeat { keycode, mods, raw, modified, timer });
        }
    }

    fn stop_repeat(&mut self) {
        if let Some(r) = self.input.repeat.take() {
            self.handle.remove(r.timer);
        }
    }

    /// The pointer moved to a point of a screen (the backend worked out which).
    pub fn pointer_moved_to(&mut self, output: OutputId, at: Point, time: InputTime) {
        self.activity();
        let Some(location) = self.to_global(output, at) else { return };
        let under = self.surface_under(output, at);
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        if !pointer.is_grabbed() {
            let over = under.as_ref().and_then(|u| u.window);
            self.world.pointer_motion_over(output, at, over);
            self.apply_effects();
        } else {
            self.world.pointer_dragged(output, at);
        }
        let focus = under.map(|u| (u.surface, u.origin));
        pointer.motion(self, focus, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
        pointer.frame(self);
        self.redraw = true;
    }

    pub fn on_button<I: InputBackend>(&mut self, event: I::PointerButtonEvent) {
        self.button(event.button_code(), event.state(), event.time());
    }

    /// A press and a release, for tests driven over IPC.
    pub fn debug_click(&mut self, button: &str) -> Result<(), String> {
        self.debug_button(button, true)?;
        self.debug_button(button, false)
    }

    /// A press or a release alone, for drags driven over IPC.
    /// Press keys and release them, as from `alephwm msg debug key super+Return`. The
    /// keycodes come from the keyboard layout in use, so `ampersand` presses the key that
    /// types it.
    pub fn debug_key(&mut self, combo: &str) -> Result<(), String> {
        let (mods, key) = match combo.rsplit_once('+') {
            Some((mods, "")) => (mods.strip_suffix('+').unwrap_or(mods), "+"),
            Some((mods, key)) => (mods, key),
            None => ("", combo),
        };
        let mut syms = Vec::new();
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            syms.push(match m.to_ascii_lowercase().as_str() {
                "super" | "logo" => "Super_L",
                "shift" => "Shift_L",
                "ctrl" | "control" => "Control_L",
                "alt" => "Alt_L",
                other => return Err(format!("unknown modifier {other}")),
            });
        }
        let sym = if key.chars().count() == 1 {
            xkb::utf32_to_keysym(key.chars().next().expect("one char") as u32)
        } else {
            match xkb::keysym_from_name(key, xkb::KEYSYM_NO_FLAGS) {
                k if k.raw() != 0 => k,
                _ => xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE),
            }
        };
        if sym.raw() == 0 {
            return Err(format!("unknown key {key}"));
        }
        let shifts = ["Shift_L", "ISO_Level3_Shift"];
        let mut wanted: Vec<xkb::Keysym> =
            syms.iter().chain(&shifts).map(|n| xkb::keysym_from_name(n, xkb::KEYSYM_NO_FLAGS)).collect();
        wanted.push(sym);
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let found: Vec<Option<(Keycode, u32)>> = keyboard.with_xkb_state(self, |ctx| {
            let Ok(xkb) = ctx.xkb().lock() else { return Vec::new() };
            // SAFETY: only read, while the lock is held
            let keymap = unsafe { xkb.keymap() };
            let layout = xkb.active_layout().0;
            wanted
                .iter()
                .map(|w| {
                    let mut found = None;
                    keymap.key_for_each(|keymap, code| {
                        if found.is_none() {
                            found = (0..keymap.num_levels_for_key(code, layout))
                                .find(|l| keymap.key_get_syms_by_level(code, layout, *l).contains(w))
                                .map(|l| (code, l));
                        }
                    });
                    found
                })
                .collect()
        });
        if found.len() != wanted.len() {
            return Err("no keyboard layout".into());
        }
        let mut codes = Vec::new();
        for (name, f) in syms.iter().zip(&found) {
            codes.push(f.ok_or_else(|| format!("no {name} key on this layout"))?.0);
        }
        let (code, level) = found[found.len() - 1].ok_or_else(|| format!("no key types {key} on this layout"))?;
        let extra = match level {
            0 => None,
            1 => found[syms.len()],
            _ => found[syms.len() + 1],
        };
        if let Some((c, _)) = extra
            && !codes.contains(&c)
        {
            codes.push(c);
        }
        let time = InputTime::now();
        for c in &codes {
            self.key(*c, KeyState::Pressed, time);
        }
        self.key(code, KeyState::Pressed, time);
        self.key(code, KeyState::Released, time);
        for c in codes.iter().rev() {
            self.key(*c, KeyState::Released, time);
        }
        Ok(())
    }

    pub fn debug_button(&mut self, button: &str, pressed: bool) -> Result<(), String> {
        let code = match button {
            "left" => BTN_LEFT,
            "right" => BTN_RIGHT,
            "middle" => BTN_MIDDLE,
            other => return Err(format!("unknown button {other}")),
        };
        let state = if pressed { ButtonState::Pressed } else { ButtonState::Released };
        self.button(code, state, InputTime::now());
        Ok(())
    }

    fn button(&mut self, button: u32, state: ButtonState, time: InputTime) {
        self.activity();
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        tracing::debug!(button, ?state, grabbed = pointer.is_grabbed(), "button event");
        if state == ButtonState::Pressed && !pointer.is_grabbed() {
            if self.button_binding(button, serial) {
                self.input.suppressed_buttons.insert(button);
                return;
            }
            self.click_focus();
        } else if state == ButtonState::Released
            && self.input.suppressed_buttons.remove(&button)
            && !pointer.is_grabbed()
        {
            // the app didn't get the press, so it doesn't get the release; a drag the press
            // started still gets it, to end
            return;
        }
        pointer.button(self, &ButtonEvent { button, state, serial, time });
        pointer.frame(self);
    }

    /// Whether the pointer is on the empty canvas (the wallpaper counts) or over a window
    /// or a panel.
    fn pointer_context(&self, output: OutputId, at: Point) -> MouseContext {
        match self.surface_under(output, at) {
            None => MouseContext::Canvas,
            Some(u) if u.window.is_none() && u.layer.as_ref().is_some_and(|l| l.layer() == Layer::Background) => {
                MouseContext::Canvas
            }
            Some(_) => MouseContext::Window,
        }
    }

    /// A touchpad gesture starts: a binding may follow it (pinch to zoom, swipe to pan).
    pub fn gesture_begin(&mut self, input: MouseInput, fingers: u32) {
        self.activity();
        self.input.gesture = None;
        let wanted = match input {
            MouseInput::Pinch => 2,
            MouseInput::Swipe => 3,
            _ => return,
        };
        let Some((output, at)) = self.world.pointer() else { return };
        if fingers != wanted {
            return;
        }
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let mods = mods_of(&keyboard.modifier_state());
        let on = self.pointer_context(output, at);
        let action = self.world.mouse_binding(mods, input, on);
        tracing::debug!(?input, fingers, ?mods, ?on, ?action, "gesture");
        self.input.gesture = match action {
            Some(MouseAction::Zoom) => Some(Gesture::Zoom { output, scale: 1.0 }),
            Some(MouseAction::Pan) => Some(Gesture::Pan { output }),
            _ => None,
        };
    }

    /// A gesture moves: `scale` is the pinch's total since it began, `dx`/`dy` the
    /// fingers' motion since the last update.
    pub fn gesture_update(&mut self, scale: Option<f64>, dx: f64, dy: f64) {
        match self.input.gesture {
            Some(Gesture::Zoom { output, scale: last }) => {
                let Some(scale) = scale.filter(|s| *s > 0.0) else { return };
                self.input.gesture = Some(Gesture::Zoom { output, scale });
                if let Some((o, at)) = self.world.pointer()
                    && o == output
                {
                    self.world.zoom_by(output, scale / last, at);
                }
            }
            Some(Gesture::Pan { output }) => self.world.pan_by(output, dx, dy),
            None => return,
        }
        self.apply_effects();
    }

    pub fn gesture_end(&mut self) {
        self.input.gesture = None;
    }

    /// A button press with modifiers held: a mouse binding may take it.
    fn button_binding(&mut self, button: u32, serial: Serial) -> bool {
        let input = match button {
            BTN_LEFT => MouseInput::Left,
            BTN_RIGHT => MouseInput::Right,
            BTN_MIDDLE => MouseInput::Middle,
            BTN_SIDE => MouseInput::Side,
            BTN_EXTRA => MouseInput::Extra,
            _ => return false,
        };
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let mods = mods_of(&keyboard.modifier_state());
        let Some((output, at)) = self.world.pointer() else { return false };
        let on = self.pointer_context(output, at);
        let action = self.world.mouse_binding(mods, input, on);
        tracing::debug!(?mods, ?input, ?on, ?action, "button");
        let Some(action) = action else { return false };
        let window = self.world.window_at(output, at);
        match action {
            MouseAction::Move | MouseAction::Resize => {
                let Some(id) = window else { return true };
                let kind = if action == MouseAction::Move { DragKind::Move } else { DragKind::Resize };
                self.begin_drag(Some(id), kind, output, at, serial);
            }
            MouseAction::Pan => self.begin_drag(None, DragKind::Pan, output, at, serial),
            MouseAction::Zoom => return false,
            MouseAction::Action(a) => {
                let _ = self.world.dispatch_at_pointer(&a, output, at);
                self.apply_effects();
            }
        }
        true
    }

    fn begin_drag(&mut self, window: Option<WindowId>, kind: DragKind, output: OutputId, at: Point, serial: Serial) {
        match (kind, window) {
            (DragKind::Move, Some(id)) => self.world.begin_move(id, output, at),
            (DragKind::Resize, Some(id)) => {
                let edges = self.world.edges_near(id, at);
                self.world.begin_resize(id, edges, at);
            }
            _ => {}
        }
        if let Some(id) = window {
            self.world.focus_window(id).ok();
        }
        self.apply_effects();
        self.drag = Some(Drag { window, kind, output, last: at });
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let start = GrabStartData { focus: None, button: BTN_LEFT, location: pointer.current_location() };
        pointer.set_grab(self, DragGrab { start }, serial, Focus::Clear);
    }

    /// An app asked to be moved or resized (its title bar or edge was dragged).
    pub fn start_client_drag(&mut self, id: WindowId, serial: Serial, edges: Option<Edges>) {
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        if !pointer.has_grab(serial) {
            return;
        }
        let Some((output, at)) = self.world.pointer() else { return };
        match edges {
            None => self.world.begin_move(id, output, at),
            Some(edges) => self.world.begin_resize(id, edges, at),
        }
        let kind = if edges.is_some() { DragKind::Resize } else { DragKind::Move };
        self.drag = Some(Drag { window: Some(id), kind, output, last: at });
        let start = pointer.grab_start_data().unwrap_or(GrabStartData {
            focus: None,
            button: BTN_LEFT,
            location: pointer.current_location(),
        });
        pointer.set_grab(self, DragGrab { start }, serial, Focus::Clear);
        self.apply_effects();
    }

    fn drag_motion(&mut self, location: smithay::utils::Point<f64, Logical>) {
        let Some(drag) = &self.drag else { return };
        let (kind, window, origin_output, last) = (drag.kind, drag.window, drag.output, drag.last);
        let Some((output, at)) = self.locate(location) else { return };
        // resize and pan keep measuring on the screen they started on
        let on_origin = self
            .screen(origin_output)
            .map(|s| Point::new(location.x - s.layout.x, location.y - s.layout.y))
            .unwrap_or(at);
        match (kind, window) {
            (DragKind::Move, Some(id)) => self.world.update_move(id, output, at),
            (DragKind::Resize, Some(id)) => self.world.update_resize(id, on_origin),
            (DragKind::Pan, _) => self.world.pan_by(origin_output, on_origin.x - last.x, on_origin.y - last.y),
            _ => {}
        }
        if let Some(d) = &mut self.drag {
            d.last = on_origin;
        }
        self.world.pointer_motion_over(output, at, None);
        self.apply_effects();
    }

    fn drag_end(&mut self) {
        if let Some(drag) = self.drag.take()
            && let Some(id) = drag.window
        {
            self.world.end_grab(id);
            self.apply_effects();
        }
    }

    /// A click focuses what it lands on: a window, or a panel that takes the keyboard.
    fn click_focus(&mut self) {
        let Some((output, at)) = self.world.pointer() else { return };
        let under = self.surface_under(output, at);
        if let Some(layer) = under.as_ref().and_then(|u| u.layer.as_ref()) {
            let wants = layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None;
            if wants {
                self.layer_focus = Some(layer.wl_surface().clone());
                self.update_keyboard_focus();
            }
            return;
        }
        // leaving a launcher by clicking elsewhere, unless it holds the keyboard exclusively
        if let Some(l) = self.layer_focus.clone() {
            let exclusive = self.screens.iter().any(|s| {
                let map = smithay::desktop::layer_map_for_output(&s.output);
                map.layers().any(|layer| {
                    layer.wl_surface() == &l
                        && matches!(layer.layer(), Layer::Top | Layer::Overlay)
                        && layer.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                })
            });
            if exclusive {
                return;
            }
            self.layer_focus = None;
        }
        self.world.pointer_click_over(output, at, under.and_then(|u| u.window));
        self.apply_effects();
        self.update_keyboard_focus();
    }

    pub fn on_axis<I: InputBackend>(&mut self, event: I::PointerAxisEvent) {
        let source = event.source();
        let h = event
            .amount(Axis::Horizontal)
            .unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.0);
        let v = event
            .amount(Axis::Vertical)
            .unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.0);
        let scroll = Scroll {
            source,
            h,
            v,
            h120: event.amount_v120(Axis::Horizontal),
            v120: event.amount_v120(Axis::Vertical),
            time: event.time(),
        };
        self.scroll(scroll);
    }

    /// Scroll where the pointer is, as if from `alephwm msg debug scroll`.
    pub fn debug_scroll(&mut self, dx: f64, dy: f64, touchpad: bool) {
        let (source, h120, v120) = if touchpad {
            (AxisSource::Finger, None, None)
        } else {
            (AxisSource::Wheel, Some(dx * 8.0), Some(dy * 8.0))
        };
        self.scroll(Scroll { source, h: dx, v: dy, h120, v120, time: InputTime::now() });
    }

    fn scroll(&mut self, event: Scroll) {
        self.activity();
        let Scroll { source, h, v, .. } = event;
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let mods = mods_of(&keyboard.modifier_state());
        if let Some((output, at)) = self.world.pointer() {
            let on = self.pointer_context(output, at);
            let wheel = matches!(source, AxisSource::Wheel | AxisSource::WheelTilt);
            tracing::debug!(?source, h, v, ?mods, ?on, "scroll");
            // an action bound to a scroll direction runs once per notch
            let direction = if v < 0.0 {
                Some(MouseInput::ScrollUp)
            } else if v > 0.0 {
                Some(MouseInput::ScrollDown)
            } else if h < 0.0 {
                Some(MouseInput::ScrollLeft)
            } else if h > 0.0 {
                Some(MouseInput::ScrollRight)
            } else {
                None
            };
            if let Some(input) = direction
                && let Some(MouseAction::Action(action)) = self.world.mouse_binding(mods, input, on)
            {
                self.input.scroll_acc += if v != 0.0 { v.abs() } else { h.abs() };
                while self.input.scroll_acc >= 15.0 {
                    self.input.scroll_acc -= 15.0;
                    let _ = self.world.dispatch_at_pointer(&action, output, at);
                }
                self.apply_effects();
                return;
            }
            // panning and zooming follow the wheel or the fingers
            let input = if wheel { MouseInput::Wheel } else { MouseInput::TouchpadScroll };
            match self.world.mouse_binding(mods, input, on) {
                Some(MouseAction::Pan) => {
                    self.world.pan_by(output, -h, -v);
                    self.apply_effects();
                    return;
                }
                Some(MouseAction::Zoom) => {
                    let factor = if wheel {
                        let notches = event.v120.map_or(v / 15.0, |n| n / 120.0);
                        self.world.config().view.zoom_step.powf(-notches)
                    } else {
                        (-v / 300.0).exp()
                    };
                    self.world.zoom_by(output, factor, at);
                    self.apply_effects();
                    return;
                }
                _ => {}
            }
        }
        self.input.scroll_acc = 0.0;
        let mut frame = AxisFrame::new(event.time).source(source);
        if h != 0.0 {
            frame = frame.value(Axis::Horizontal, h);
            if let Some(d) = event.h120 {
                frame = frame.v120(Axis::Horizontal, d as i32);
            }
        }
        if v != 0.0 {
            frame = frame.value(Axis::Vertical, v);
            if let Some(d) = event.v120 {
                frame = frame.v120(Axis::Vertical, d as i32);
            }
        }
        if source == AxisSource::Finger {
            // fingers lifted: kinetic scrolling may follow
            if h == 0.0 {
                frame = frame.stop(Axis::Horizontal);
            }
            if v == 0.0 {
                frame = frame.stop(Axis::Vertical);
            }
        }
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}

/// Holds the pointer while the compositor drags something.
pub struct DragGrab {
    start: GrabStartData<Aleph>,
}

impl PointerGrab<Aleph> for DragGrab {
    fn motion(
        &mut self,
        data: &mut Aleph,
        handle: &mut PointerInnerHandle<'_, Aleph>,
        _focus: Option<(WlSurface, smithay::utils::Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        data.drag_motion(event.location);
    }

    fn relative_motion(
        &mut self,
        data: &mut Aleph,
        handle: &mut PointerInnerHandle<'_, Aleph>,
        _focus: Option<(WlSurface, smithay::utils::Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, None, event);
    }

    fn button(&mut self, data: &mut Aleph, handle: &mut PointerInnerHandle<'_, Aleph>, event: &ButtonEvent) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() || event.state == ButtonState::Released {
            data.input.suppressed_buttons.remove(&event.button);
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(&mut self, data: &mut Aleph, handle: &mut PointerInnerHandle<'_, Aleph>, details: AxisFrame) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut Aleph, handle: &mut PointerInnerHandle<'_, Aleph>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        d: &mut Aleph,
        h: &mut PointerInnerHandle<'_, Aleph>,
        e: &GestureSwipeBeginEvent,
    ) {
        h.gesture_swipe_begin(d, e);
    }
    fn gesture_swipe_update(
        &mut self,
        d: &mut Aleph,
        h: &mut PointerInnerHandle<'_, Aleph>,
        e: &GestureSwipeUpdateEvent,
    ) {
        h.gesture_swipe_update(d, e);
    }
    fn gesture_swipe_end(&mut self, d: &mut Aleph, h: &mut PointerInnerHandle<'_, Aleph>, e: &GestureSwipeEndEvent) {
        h.gesture_swipe_end(d, e);
    }
    fn gesture_pinch_begin(
        &mut self,
        d: &mut Aleph,
        h: &mut PointerInnerHandle<'_, Aleph>,
        e: &GesturePinchBeginEvent,
    ) {
        h.gesture_pinch_begin(d, e);
    }
    fn gesture_pinch_update(
        &mut self,
        d: &mut Aleph,
        h: &mut PointerInnerHandle<'_, Aleph>,
        e: &GesturePinchUpdateEvent,
    ) {
        h.gesture_pinch_update(d, e);
    }
    fn gesture_pinch_end(&mut self, d: &mut Aleph, h: &mut PointerInnerHandle<'_, Aleph>, e: &GesturePinchEndEvent) {
        h.gesture_pinch_end(d, e);
    }
    fn gesture_hold_begin(&mut self, d: &mut Aleph, h: &mut PointerInnerHandle<'_, Aleph>, e: &GestureHoldBeginEvent) {
        h.gesture_hold_begin(d, e);
    }
    fn gesture_hold_end(&mut self, d: &mut Aleph, h: &mut PointerInnerHandle<'_, Aleph>, e: &GestureHoldEndEvent) {
        h.gesture_hold_end(d, e);
    }

    fn start_data(&self) -> &GrabStartData<Aleph> {
        &self.start
    }

    fn unset(&mut self, data: &mut Aleph) {
        data.drag_end();
    }
}

/// One scroll event, from a device or from `alephwm msg debug scroll`.
struct Scroll {
    source: AxisSource,
    h: f64,
    v: f64,
    h120: Option<f64>,
    v120: Option<f64>,
    time: InputTime,
}
