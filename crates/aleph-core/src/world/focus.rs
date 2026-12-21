//! Keyboard focus, the pointer, and moving between windows and screens.

use aleph_config::{Direction, FocusView, OnActivation, OnClose, Scope};
use aleph_ipc::Event;

use super::{Effect, World};
use crate::geom::{Point, Rect};
use crate::layout;
use crate::model::*;

/// Why the focus changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cause {
    /// A binding, IPC, a bar click, a new window: the view shows the window and the
    /// pointer follows.
    Action,
    /// The pointer moved onto the window.
    Hover,
    /// A click on the window.
    Click,
    /// The focused window went away; the view follows but the pointer stays.
    Refocus,
}

/// An Alt-Tab in progress.
#[derive(Debug, Clone)]
pub(crate) struct Cycle {
    list: Vec<WindowId>,
    index: usize,
    pub(super) mods: aleph_config::Mods,
    /// Set while the cycle itself moves the focus.
    stepping: bool,
}

impl World {
    /// Gives the focus to a window (or to nothing), raising it unless hovered.
    pub(super) fn set_focus(&mut self, id: Option<WindowId>, cause: Cause) {
        // any other focus change ends a cycle
        if self.cycle.as_ref().is_some_and(|c| !c.stepping) {
            self.cycle = None;
        }
        let stepping = self.cycle.is_some();
        let id = id.filter(|w| self.windows.get(w).is_some_and(|w| w.mapped));
        if let Some(w) = id {
            // focusing another window of a desktop ends its fullscreen
            if let Some(d) = self.window_desktop(w)
                && let Some(f) = self.desktops.get(&d).and_then(|d| d.fullscreen)
                && f != w
            {
                self.set_fullscreen(f, false);
            }
            if cause != Cause::Hover || self.config.focus.raise_on_hover {
                self.raise(w);
            }
            if let Some(o) = self.window_output(w) {
                self.active = Some(o);
            }
            if self.windows.get(&w).is_some_and(|w| w.urgent) {
                self.windows.get_mut(&w).expect("checked").urgent = false;
                self.events.push(Event::UrgentChanged { id: w.0, urgent: false });
            }
            if !stepping {
                self.mru.retain(|m| *m != w);
                self.mru.insert(0, w);
            }
        }
        if self.focus != id {
            self.focus = id;
            self.effects.push(Effect::KeyboardFocus(id));
            self.events.push(Event::FocusChanged { id: id.map(|w| w.0) });
        }
    }

    fn raise(&mut self, id: WindowId) {
        let Some(w) = self.windows.get(&id) else { return };
        match w.home {
            Home::Desktop(d) => {
                if let Some(d) = self.desktops.get_mut(&d)
                    && d.stack.last() != Some(&id)
                {
                    d.stack.retain(|x| *x != id);
                    d.stack.push(id);
                }
            }
            Home::Pinned(o) => {
                if let Some(o) = self.output_mut(o)
                    && o.pinned.last() != Some(&id)
                {
                    o.pinned.retain(|x| *x != id);
                    o.pinned.push(id);
                }
            }
        }
    }

    /// Focus a window on purpose (binding, IPC, bar, Alt-Tab): its screen shows its
    /// desktop, the view moves to it, the pointer follows. No other screen moves.
    pub(super) fn focus_window_by_action(&mut self, id: WindowId) -> bool {
        if !self.show_window(id, true) {
            return false;
        }
        self.set_focus(Some(id), Cause::Action);
        self.warp_to(id);
        true
    }

    /// Makes a window visible on its own screen: switches that screen to its desktop and
    /// moves the view as the focus policy says. `explicit` asks for at least enough
    /// movement to see it. False when its screen is unplugged.
    pub(super) fn show_window(&mut self, id: WindowId, explicit: bool) -> bool {
        let Some(w) = self.windows.get(&id).filter(|w| w.mapped) else { return false };
        let home = w.home;
        let rect = w.rect;
        let Some(output) = self.window_output(id) else { return false };
        if !self.output(output).is_some_and(|o| o.connected()) {
            return false;
        }
        let Home::Desktop(d) = home else { return true };
        if self.output(output).is_some_and(|o| o.current != d) {
            self.switch_desktop(output, d);
        }
        if self.desktops.get(&d).is_some_and(|d| d.fullscreen == Some(id)) {
            return true;
        }
        let Some(vp) = self.desktop_viewport(d) else { return true };
        if let Some(back) = self.desktops.get(&d).and_then(|d| d.overview_return) {
            // choosing a window in the overview returns, centred on it
            let view = vp.centered_on_zoom(rect.center(), back.zoom);
            self.desktops.get_mut(&d).expect("checked").overview_return = None;
            self.set_view(d, view, true);
            return true;
        }
        let margin = self.config.view.margin;
        let view = match self.config.focus.view {
            FocusView::Center => vp.centered_on(rect.center()),
            FocusView::Minimal => vp.reveal(&rect, margin),
            FocusView::None => {
                let visible = vp.usable_canvas().overlaps(&rect);
                if explicit && !visible { vp.reveal(&rect, margin) } else { vp.view }
            }
        };
        self.set_view(d, view, true);
        true
    }

    /// Moves the pointer onto a focused window when it isn't over it already.
    fn warp_to(&mut self, id: WindowId) {
        if !self.config.focus.warp_cursor {
            return;
        }
        let Some(output) = self.window_output(id) else { return };
        let Some(o) = self.output(output) else { return };
        let screen = Rect::from_origin_size(Point::default(), o.size());
        let rect = match self.windows.get(&id).map(|w| w.home) {
            Some(Home::Pinned(_)) => self.windows[&id].rect,
            Some(Home::Desktop(d)) => {
                if self.desktops.get(&d).is_some_and(|d| d.fullscreen == Some(id)) {
                    screen
                } else {
                    match self.target_viewport(output) {
                        Some(vp) => vp.rect_to_screen(&self.windows[&id].rect),
                        None => return,
                    }
                }
            }
            None => return,
        };
        if let Some((po, pp)) = self.pointer
            && po == output
            && rect.contains(pp)
        {
            return;
        }
        let at = rect.intersection(&screen).unwrap_or(screen).center();
        self.pointer = Some((output, at));
        self.effects.push(Effect::WarpPointer { output, at });
    }

    fn warp_to_output(&mut self, output: OutputId) {
        if !self.config.focus.warp_cursor {
            return;
        }
        if self.pointer.is_some_and(|(o, _)| o == output) {
            return;
        }
        let Some(vp) = self.target_viewport(output) else { return };
        let at = vp.usable_screen().center();
        self.pointer = Some((output, at));
        self.effects.push(Effect::WarpPointer { output, at });
    }

    /// After the focused window closed or left: the next focus on the same desktop.
    pub(super) fn refocus_after_leaving(&mut self, home: Home, from: Point, move_view: bool) {
        let candidates: Vec<WindowId> = match home {
            Home::Desktop(d) => match self.desktops.get(&d) {
                Some(desk) if self.is_shown(d) => desk.stack.clone(),
                _ => return,
            },
            Home::Pinned(o) => match self.output(o) {
                Some(out) if out.connected() => {
                    self.desktops.get(&out.current).map(|d| d.stack.clone()).unwrap_or_default()
                }
                _ => return,
            },
        };
        let candidates: Vec<WindowId> = candidates
            .into_iter()
            .filter(|w| self.windows.get(w).is_some_and(|w| w.mapped && !w.props.skip_nav))
            .collect();
        let next = match self.config.focus.on_close {
            OnClose::None => None,
            OnClose::Previous => self.mru.iter().copied().find(|m| candidates.contains(m)),
            OnClose::Nearest => candidates.iter().copied().min_by(|a, b| {
                let da = self.windows[a].rect.center().distance2(from);
                let db = self.windows[b].rect.center().distance2(from);
                da.total_cmp(&db)
            }),
        };
        if let Some(n) = next {
            if move_view {
                self.show_window(n, false);
            }
            self.set_focus(Some(n), Cause::Refocus);
        }
    }

    /// When the focused window is no longer visible (its screen went away), the focus
    /// moves to the active screen.
    pub(super) fn refocus_if_hidden(&mut self) {
        let Some(f) = self.focus else { return };
        let visible = match self.windows.get(&f).map(|w| w.home) {
            Some(Home::Desktop(d)) => self.is_shown(d),
            Some(Home::Pinned(o)) => self.output(o).is_some_and(Output::connected),
            None => false,
        };
        if visible {
            return;
        }
        let next = self.subject_output().and_then(|o| self.mru_on_output(o));
        self.set_focus(next, Cause::Refocus);
    }

    /// The most recently focused visible window of a screen's current desktop.
    fn mru_on_output(&self, output: OutputId) -> Option<WindowId> {
        let o = self.output(output)?;
        let d = self.desktops.get(&o.current)?;
        self.mru.iter().copied().find(|w| d.stack.contains(w))
    }

    // ------------------------------------------------------------------ pointer

    /// The pointer really moved, to a point of `output` (screen coordinates). Windows
    /// that slide under a still pointer never take the focus: only this does.
    pub fn pointer_motion(&mut self, output: OutputId, at: Point) {
        let over = self.window_at(output, at);
        self.pointer_motion_over(output, at, over);
    }

    /// Like [`World::pointer_motion`], when the compositor knows better what is under the
    /// pointer (a popup sticking out of its window, a panel above the windows).
    pub fn pointer_motion_over(&mut self, output: OutputId, at: Point, over: Option<WindowId>) {
        if self.pointer.is_none_or(|(o, _)| o != output) {
            self.active = Some(output);
        }
        self.pointer = Some((output, at));
        if !self.config.focus.follows_mouse || self.locked {
            return;
        }
        if let Some(w) = over
            && self.focus != Some(w)
        {
            self.set_focus(Some(w), Cause::Hover);
        }
    }

    /// The pointer moved while something holds it (a selection drag in an app, a pan, a
    /// window being moved): it is drawn there and later moves start from there, but focus
    /// stays where it is.
    pub fn pointer_dragged(&mut self, output: OutputId, at: Point) {
        self.pointer = Some((output, at));
    }

    /// A button was pressed over a point of `output` and no binding took it.
    pub fn pointer_click(&mut self, output: OutputId, at: Point) {
        let over = self.window_at(output, at);
        self.pointer_click_over(output, at, over);
    }

    pub fn pointer_click_over(&mut self, output: OutputId, at: Point, over: Option<WindowId>) {
        self.pointer = Some((output, at));
        self.active = Some(output);
        if let Some(w) = over
            && !self.locked
        {
            self.set_focus(Some(w), Cause::Click);
        }
    }

    /// Where the pointer is, as last reported or warped.
    pub fn pointer(&self) -> Option<(OutputId, Point)> {
        self.pointer
    }

    // ------------------------------------------------------------------ navigation

    /// Focus the nearest window towards `dir` on this desktop; with none that way, carry
    /// on to the next screen, to its window nearest the edge we came through.
    pub(super) fn focus_direction(&mut self, dir: Direction) {
        let Some(output) = self.subject_output() else { return };
        let Some(o) = self.output(output) else { return };
        let current = o.current;
        let layout_origin = o.layout.origin();
        let Some(vp) = self.target_viewport(output) else { return };
        let focused = self.subject_window().filter(|f| self.window_output(*f) == Some(output));
        let origin = match focused.and_then(|f| self.windows.get(&f)) {
            Some(w) => match w.home {
                Home::Desktop(_) => w.rect.center(),
                Home::Pinned(_) => vp.to_canvas(w.rect.center()),
            },
            None => vp.view.center,
        };
        let best = self
            .desktops
            .get(&current)
            .map(|d| d.stack.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|w| Some(*w) != focused)
            .filter_map(|w| self.windows.get(&w))
            .filter(|w| w.mapped && !w.props.skip_nav)
            .filter_map(|w| layout::direction_score(origin, w.rect.center(), dir).map(|s| (s, w.id)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id);
        if let Some(w) = best {
            self.focus_window_by_action(w);
            return;
        }
        // the edge of this screen: on to the neighbour
        let others: Vec<(OutputId, Rect)> =
            self.connected().filter(|x| x.id != output).map(|x| (x.id, x.layout)).collect();
        let Some(next) = layout::neighbour(&self.output(output).expect("exists").layout, &others, dir) else {
            return;
        };
        let from = layout_origin + vp.to_screen(origin);
        self.enter_output(next, dir, from);
    }

    /// Focus moves onto another screen, coming from layout point `from` towards `dir`.
    fn enter_output(&mut self, output: OutputId, dir: Direction, from: Point) {
        let Some(o) = self.output(output) else { return };
        let Some(vp) = self.target_viewport(output) else { return };
        let layout = o.layout;
        let usable = vp.usable_screen();
        let candidates: Vec<WindowId> = self
            .desktops
            .get(&o.current)
            .map(|d| d.stack.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|w| self.windows.get(w).is_some_and(|w| w.mapped && !w.props.skip_nav))
            .collect();
        let edge = match dir {
            Direction::Right => layout.x + usable.x,
            Direction::Left => layout.x + usable.right(),
            Direction::Down => layout.y + usable.y,
            Direction::Up => layout.y + usable.bottom(),
        };
        let pick = candidates
            .iter()
            .map(|w| {
                let screen = vp.rect_to_screen(&self.windows[w].rect);
                let c = layout.origin() + screen.center();
                let on_screen = screen.overlaps(&usable);
                let score = match dir {
                    Direction::Left | Direction::Right => (c.x - edge).abs() + 2.0 * (c.y - from.y).abs(),
                    Direction::Up | Direction::Down => (c.y - edge).abs() + 2.0 * (c.x - from.x).abs(),
                };
                (!on_screen, score, *w)
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, _, w)| w);
        match pick {
            Some(w) => {
                self.focus_window_by_action(w);
            }
            None => {
                self.active = Some(output);
                self.set_focus(None, Cause::Action);
                self.warp_to_output(output);
            }
        }
    }

    /// Focus moves to another screen: its most recently focused window, or nothing.
    pub(super) fn focus_output(&mut self, output: OutputId) {
        if !self.output(output).is_some_and(Output::connected) {
            return;
        }
        match self.mru_on_output(output) {
            Some(w) => {
                self.focus_window_by_action(w);
            }
            None => {
                self.active = Some(output);
                self.set_focus(None, Cause::Action);
                self.warp_to_output(output);
            }
        }
    }

    /// Focus the previously focused window (within the Alt-Tab scope). From a key binding
    /// with modifiers, a cycle starts: more presses while they are held go further back
    /// in the order the cycle started with, and the order only changes when they are let
    /// go (`modifiers_changed`).
    pub(super) fn focus_last(&mut self, back: bool) {
        if let Some(c) = &mut self.cycle {
            let n = c.list.len();
            c.index = if back { (c.index + n - 1) % n } else { (c.index + 1) % n };
            let w = c.list[c.index];
            self.step_cycle(w);
            return;
        }
        let current = self.focus;
        let output = self.subject_output();
        let desktop = current.and_then(|c| self.window_desktop(c));
        let scope = self.config.focus.alt_tab;
        let mut list: Vec<WindowId> = current.into_iter().collect();
        list.extend(self.mru.iter().copied().filter(|w| {
            Some(*w) != current
                && self.windows.get(w).is_some_and(|x| x.mapped && !x.props.skip_nav)
                && self.window_output(*w).and_then(|o| self.output(o)).is_some_and(Output::connected)
                && match scope {
                    Scope::All => true,
                    Scope::Output => self.window_output(*w) == output,
                    Scope::Desktop => self.window_desktop(*w) == desktop,
                }
        }));
        let first = current.is_some() as usize;
        if list.len() <= first {
            return;
        }
        let index = if back && list.len() > first + 1 { list.len() - 1 } else { first };
        let w = list[index];
        match self.binding_mods.filter(|m| *m != aleph_config::Mods::NONE) {
            Some(mods) => {
                self.cycle = Some(Cycle { list, index, mods, stepping: false });
                self.step_cycle(w);
            }
            None => {
                self.focus_window_by_action(w);
            }
        }
    }

    fn step_cycle(&mut self, w: WindowId) {
        if let Some(c) = &mut self.cycle {
            c.stepping = true;
        }
        self.focus_window_by_action(w);
        if let Some(c) = &mut self.cycle {
            c.stepping = false;
        }
    }

    /// The cycle settles: the window it reached comes first in the order.
    pub(super) fn end_cycle(&mut self) {
        if self.cycle.take().is_some()
            && let Some(f) = self.focus
        {
            self.mru.retain(|m| *m != f);
            self.mru.insert(0, f);
        }
    }

    /// An app asks for its window to be activated. `from_focused` is true when the request
    /// carries a token from the focused app (a link clicked in it, say): that is always
    /// honoured.
    pub fn window_activation_request(&mut self, id: WindowId, from_focused: bool) {
        if !self.windows.get(&id).is_some_and(|w| w.mapped) || self.focus == Some(id) {
            return;
        }
        if from_focused || self.config.focus.on_activation == OnActivation::Focus {
            self.focus_window_by_action(id);
        } else if let Some(w) = self.windows.get_mut(&id)
            && !w.urgent
        {
            w.urgent = true;
            self.events.push(Event::UrgentChanged { id: id.0, urgent: true });
        }
    }

    /// Focus a window as an IPC client or a bar asks.
    pub fn focus_window(&mut self, id: WindowId) -> Result<(), String> {
        if !self.windows.get(&id).is_some_and(|w| w.mapped) {
            return Err(format!("no window {}", id.0));
        }
        if self.focus_window_by_action(id) { Ok(()) } else { Err("its screen is unplugged".into()) }
    }

    // ------------------------------------------------------------------ desktops

    /// Shows another desktop on a screen, remembering the one it leaves.
    pub(super) fn switch_desktop(&mut self, output: OutputId, to: DesktopId) {
        let Some(o) = self.output(output) else { return };
        let from = o.current;
        if from == to || !self.desktops.get(&to).is_some_and(|d| d.host == output) {
            return;
        }
        let key = self.desktops.get(&from).map(|d| (d.owner, d.number));
        let o = self.output_mut(output).expect("checked");
        o.previous = key;
        o.current = to;
        let name = o.name().to_string();
        self.events.push(Event::DesktopChanged { output: name, desktop: to.0 });
        self.drop_if_unused(from);
        self.emit_desktops_changed();
    }

    /// Goes to a desktop of the active screen and focuses its last window.
    pub(super) fn go_to_desktop(&mut self, output: OutputId, to: DesktopId) {
        self.switch_desktop(output, to);
        let next = self.mru_on_output(output);
        self.set_focus(next, Cause::Action);
        match next {
            Some(w) => self.warp_to(w),
            None => self.active = Some(output),
        }
    }
}
