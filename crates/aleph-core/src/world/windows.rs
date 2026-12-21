//! Windows opening, closing, moving and changing size.

use aleph_ipc::{Anchor, Event};

use super::{Effect, Grab, World};
use crate::geom::{Point, Rect, Size};
use crate::layout::{self, Edges};
use crate::model::*;
use crate::view::Viewport;

impl World {
    /// A window was created; it hasn't mapped yet. Decides where it will live and the
    /// size to ask for (sent as a [`Effect::Configure`]).
    pub fn window_created(&mut self, new: NewWindow) -> WindowId {
        let id = WindowId(self.alloc());
        let props = WindowProps::from_rules(&self.config.window_rules, &new.app_id, &new.title);
        let home = self.home_for(&new, &props);
        let from = new.launch.and_then(|l| self.launches.iter().find(|p| p.id == l));
        let slot = from.and_then(|p| p.slot);
        let command = from.map(|p| p.command.clone());
        if let Some(l) = new.launch {
            self.launches.retain(|p| p.id != l);
        }
        let size = props.size.unwrap_or_default();
        self.windows.insert(
            id,
            Window {
                id,
                app_id: new.app_id,
                title: new.title,
                pid: new.pid,
                command: None,
                home,
                rect: Rect::from_origin_size(Point::default(), size),
                mapped: false,
                sizing: Sizing::Normal,
                fullscreen_restore: None,
                urgent: false,
                props: props.clone(),
                min_size: new.min_size,
                max_size: new.max_size,
                parent: new.parent,
                pending_position: None,
                shrinking_on_open: false,
                anchor: None,
                scene: None,
                anim: None,
            },
        );
        self.windows.get_mut(&id).expect("just added").command = command;
        if let Some(slot) = slot {
            self.attach_slot(id, slot);
        }
        let props = self.windows[&id].props.clone();
        let full = props.fullscreen && matches!(home, Home::Desktop(_));
        let size =
            if full { self.window_output(id).and_then(|o| self.output(o)).map(|o| o.size()) } else { props.size };
        self.effects.push(Effect::Configure { window: id, size, fullscreen: full });
        id
    }

    /// The launch of a window was found after it was created (an X11 app, through its
    /// process id): it opens where that launch was made, if it hasn't opened yet.
    pub fn window_launched(&mut self, id: WindowId, launch: LaunchId) {
        let Some(w) = self.windows.get(&id).filter(|w| !w.mapped) else { return };
        let new = NewWindow {
            app_id: w.app_id.clone(),
            title: w.title.clone(),
            pid: w.pid,
            launch: Some(launch),
            min_size: w.min_size,
            max_size: w.max_size,
            parent: w.parent,
        };
        let props = w.props.clone();
        let home = self.home_for(&new, &props);
        let from = self.launches.iter().find(|p| p.id == launch);
        let slot = from.and_then(|p| p.slot);
        let command = from.map(|p| p.command.clone());
        self.launches.retain(|p| p.id != launch);
        if let Some(w) = self.windows.get_mut(&id) {
            w.home = home;
            w.command = command;
        }
        if let Some(slot) = slot {
            self.attach_slot(id, slot);
            if let Some(size) = self.windows[&id].props.size {
                self.effects.push(Effect::Configure { window: id, size: Some(size), fullscreen: false });
            }
        }
    }

    fn home_for(&mut self, new: &NewWindow, props: &WindowProps) -> Home {
        let from_launch = new.launch.and_then(|l| self.launches.iter().find(|p| p.id == l).cloned());
        let rule_output =
            props.output.as_deref().and_then(|name| self.output_by_name(name)).filter(|o| o.connected()).map(|o| o.id);
        let parent_home = new.parent.and_then(|p| self.windows.get(&p)).map(|p| p.home);
        let output = rule_output.or(self.subject_output());
        if props.pinned
            && let Some(o) = output
        {
            return Home::Pinned(o);
        }
        if let Some(p) = from_launch
            && rule_output.is_none()
            && props.desktop.is_none()
        {
            if let Some(d) = self.desktop_by_key(p.desktop.0, p.desktop.1) {
                return Home::Desktop(d);
            }
            if self.output(p.desktop.0).is_some_and(Output::connected) {
                return Home::Desktop(self.own_desktop(p.desktop.0, p.desktop.1));
            }
        }
        if let (Some(home), None, None) = (parent_home, rule_output, props.desktop) {
            return home;
        }
        let Some(output) = output else {
            // no screen at all: a desktop is made when one appears; keep it on a
            // placeholder that the first screen's desktop 1 replaces
            return Home::Desktop(DesktopId(0));
        };
        match props.desktop {
            Some(n) => Home::Desktop(self.own_desktop(output, n)),
            None => Home::Desktop(self.output(output).expect("subject exists").current),
        }
    }

    /// The window's first buffer arrived, at `size`: it is placed and shown.
    pub fn window_mapped(&mut self, id: WindowId, size: Size) {
        let Some(w) = self.windows.get(&id) else { return };
        if w.mapped {
            return;
        }
        let mut home = w.home;
        if let Home::Desktop(d) = home
            && !self.desktops.contains_key(&d)
        {
            match self.subject_output().and_then(|o| self.output(o)).map(|o| o.current) {
                Some(current) => home = Home::Desktop(current),
                None => return, // still no screen; it maps once one appears
            }
        }
        // a window opening bigger than the screen is brought down to fit
        let mut size = size;
        if let Home::Desktop(d) = home
            && let Some(vp) = self.desktop_viewport(d)
            && !self.windows[&id].props.fullscreen
        {
            let usable = vp.usable_canvas();
            let margin = self.config.view.margin / vp.view.zoom;
            let fit = Size::new(size.w.min(usable.w - 2.0 * margin), size.h.min(usable.h - 2.0 * margin));
            let fit = self.clamp_size(&self.windows[&id], fit);
            if (fit.w - size.w).abs() > 0.5 || (fit.h - size.h).abs() > 0.5 {
                size = fit;
                self.windows.get_mut(&id).expect("checked above").shrinking_on_open = true;
                self.effects.push(Effect::Configure { window: id, size: Some(fit), fullscreen: false });
            }
        }
        if let Some(origin) = self.scene_origin_at_map(id, size) {
            self.windows.get_mut(&id).expect("checked above").pending_position = Some(origin);
        }
        let spiral = match home {
            Home::Desktop(d)
                if self.config.windows.placement == aleph_config::Placement::Spiral
                    && self.windows[&id].parent.is_none()
                    && self.windows[&id].pending_position.is_none()
                    && self.windows[&id].props.position.is_none() =>
            {
                Some((d, self.spiral_spot(d, id, size)))
            }
            _ => None,
        };
        let origin = match spiral {
            Some((_, (origin, _))) => origin,
            None => self.initial_position(id, home, size),
        };
        let w = self.windows.get_mut(&id).expect("checked above");
        w.home = home;
        w.rect = Rect::from_origin_size(origin, size);
        w.mapped = true;
        let duration = std::time::Duration::from_millis(self.config.view.animation_ms as u64);
        if !duration.is_zero() {
            w.anim = Some(WinAnim { from: origin, opening: true, start: self.now, duration });
        }
        let fullscreen = w.props.fullscreen;
        let focus_on_open = w.props.focus_on_open;
        match home {
            Home::Desktop(d) => {
                let desk = self.desktops.get_mut(&d).expect("checked above");
                desk.stack.push(id);
                if let Some((_, (origin, cell))) = spiral {
                    desk.spiral.push((id, cell, origin));
                }
            }
            Home::Pinned(o) => {
                if let Some(o) = self.output_mut(o) {
                    o.pinned.push(id);
                }
            }
        }
        if let Some(info) = self.window_info(id) {
            self.events.push(Event::WindowOpened(info));
        }
        self.emit_desktops_changed();
        if fullscreen && let Home::Desktop(_) = home {
            self.set_fullscreen(id, true);
        }
        let visible = match home {
            Home::Desktop(d) => self.is_shown(d),
            Home::Pinned(o) => self.output(o).is_some_and(Output::connected),
        };
        if focus_on_open && visible {
            self.focus_window_by_action(id);
        }
        self.scene_window_mapped(id);
    }

    /// The next spot of desktop `d`'s spiral for a window of `size`, and its cell. Windows
    /// that left the desktop, closed, or were moved from their spot leave the spiral first.
    pub(super) fn spiral_spot(&mut self, d: DesktopId, id: WindowId, size: Size) -> (Point, (i32, i32)) {
        let windows = &self.windows;
        let desk = self.desktops.get_mut(&d).expect("the window's desktop");
        desk.spiral.retain(|(w, _, origin)| {
            *w != id
                && windows.get(w).is_some_and(|w| w.mapped && w.home == Home::Desktop(d) && w.rect.origin() == *origin)
        });
        let slots: Vec<((i32, i32), Rect)> = desk.spiral.iter().map(|(w, cell, _)| (*cell, windows[w].rect)).collect();
        let others: Vec<Rect> = desk
            .stack
            .iter()
            .filter(|o| **o != id)
            .filter_map(|o| windows.get(o))
            .filter(|o| o.parent.is_none())
            .map(|o| o.rect)
            .collect();
        layout::place_in_square_spiral(size, &slots, &others, self.config.snap.gap)
    }

    fn initial_position(&self, id: WindowId, home: Home, size: Size) -> Point {
        let w = &self.windows[&id];
        if let Some(p) = w.pending_position {
            return p;
        }
        match home {
            Home::Pinned(o) => {
                let Some(o) = self.output(o) else { return Point::default() };
                let vp = Viewport::new(crate::view::View::new(Point::default(), 1.0), o.size(), o.insets);
                let c = vp.usable_screen().center() + w.props.position.unwrap_or_default();
                Rect::centered(c, size).origin()
            }
            Home::Desktop(d) => {
                let Some(vp) = self.desktop_viewport(d) else { return Point::default() };
                if let Some(off) = w.props.position {
                    let c = vp.to_canvas(vp.usable_screen().center() + off);
                    return Rect::centered(c, size).origin();
                }
                if let Some(parent) = w.parent.and_then(|p| self.windows.get(&p)).filter(|p| p.mapped && p.home == home)
                {
                    return Rect::centered(parent.rect.center(), size).origin();
                }
                let usable = vp.usable_canvas();
                match self.config.windows.placement {
                    // placed by `spiral_spot` when it applies
                    aleph_config::Placement::Spiral => Rect::centered(usable.center(), size).origin(),
                    aleph_config::Placement::Center => Rect::centered(usable.center(), size).origin(),
                    aleph_config::Placement::Cursor => {
                        let host = self.desktops[&d].host;
                        let c = match self.pointer {
                            Some((o, p)) if o == host => vp.to_canvas(p),
                            _ => usable.center(),
                        };
                        let r = Rect::centered(c, size);
                        let x = r.x.clamp(usable.x, (usable.right() - size.w).max(usable.x));
                        let y = r.y.clamp(usable.y, (usable.bottom() - size.h).max(usable.y));
                        Point::new(x, y)
                    }
                    aleph_config::Placement::NearFocus => {
                        let others: Vec<Rect> = self.desktops[&d]
                            .stack
                            .iter()
                            .filter_map(|o| self.windows.get(o))
                            .map(|o| o.rect)
                            .collect();
                        let focused =
                            self.focus.and_then(|f| self.windows.get(&f)).filter(|f| f.home == home).map(|f| f.rect);
                        layout::place_near_focus(size, focused.as_ref(), &others, &usable, self.config.snap.gap)
                    }
                }
            }
        }
    }

    /// The app drew at a new size.
    pub fn window_resized(&mut self, id: WindowId, size: Size) {
        let Some(w) = self.windows.get_mut(&id) else { return };
        w.shrinking_on_open = false;
        if w.rect.size() == size {
            w.anchor = None;
            return;
        }
        if let Some((anchor, point)) = w.anchor.take() {
            let (fx, fy) = anchor.fractions();
            w.rect = Rect::new(point.x - fx * size.w, point.y - fy * size.h, size.w, size.h);
        } else {
            w.rect.w = size.w;
            w.rect.h = size.h;
        }
        let mapped = w.mapped;
        if mapped {
            self.emit_window_changed(id);
        }
    }

    /// The window is gone.
    pub fn window_closed(&mut self, id: WindowId) {
        let Some(w) = self.windows.remove(&id) else { return };
        if w.scene.is_some() {
            self.scene_window_gone(id);
        }
        self.grabs.remove(&id);
        self.mru.retain(|m| *m != id);
        let mut desktop = None;
        match w.home {
            Home::Desktop(d) => {
                if let Some(desk) = self.desktops.get_mut(&d) {
                    desk.stack.retain(|x| *x != id);
                    if desk.fullscreen == Some(id) {
                        desk.fullscreen = None;
                    }
                }
                desktop = Some(d);
            }
            Home::Pinned(o) => {
                if let Some(o) = self.output_mut(o) {
                    o.pinned.retain(|x| *x != id);
                }
            }
        }
        if w.mapped {
            self.events.push(Event::WindowClosed { id: id.0 });
        }
        if self.focus == Some(id) {
            self.focus = None;
            self.refocus_after_leaving(w.home, w.rect.center(), true);
        }
        if let Some(d) = desktop {
            self.drop_if_unused(d);
            self.emit_desktops_changed();
        }
    }

    pub fn window_title_changed(&mut self, id: WindowId, title: String) {
        if let Some(w) = self.windows.get_mut(&id)
            && w.title != title
        {
            w.title = title;
            if w.mapped {
                self.emit_window_changed(id);
            }
        }
    }

    pub fn window_app_id_changed(&mut self, id: WindowId, app_id: String) {
        if let Some(w) = self.windows.get_mut(&id)
            && w.app_id != app_id
        {
            w.app_id = app_id;
            if w.mapped {
                self.emit_window_changed(id);
            }
        }
    }

    /// The window wants (or no longer wants) to be fullscreen.
    pub fn window_fullscreen_request(&mut self, id: WindowId, on: bool) {
        self.set_fullscreen(id, on);
    }

    // ------------------------------------------------------------------ geometry

    fn zoom_of(&self, id: WindowId) -> f64 {
        match self.windows.get(&id).map(|w| w.home) {
            Some(Home::Desktop(d)) => self.desktops.get(&d).map_or(1.0, |d| d.view.zoom),
            _ => 1.0,
        }
    }

    fn clamp_size(&self, w: &Window, size: Size) -> Size {
        let min = self.config.windows.min_size;
        let mut s = Size::new(size.w.max(min).max(w.min_size.w), size.h.max(min).max(w.min_size.h));
        if w.max_size.w > 0.0 {
            s.w = s.w.min(w.max_size.w);
        }
        if w.max_size.h > 0.0 {
            s.h = s.h.min(w.max_size.h);
        }
        s
    }

    /// Asks a window for a size, keeping `anchor` where it is.
    pub(super) fn request_size(&mut self, id: WindowId, size: Size, anchor: Anchor) {
        let Some(w) = self.windows.get(&id) else { return };
        let size = self.clamp_size(w, size);
        let (fx, fy) = anchor.fractions();
        let point = Point::new(w.rect.x + fx * w.rect.w, w.rect.y + fy * w.rect.h);
        let w = self.windows.get_mut(&id).expect("checked above");
        w.anchor = Some((anchor, point));
        self.effects.push(Effect::Configure { window: id, size: Some(size), fullscreen: false });
    }

    /// Moves a window's top-left corner (canvas coordinates; screen ones when pinned).
    /// Before it maps, the move waits for the map.
    pub fn move_window(&mut self, id: WindowId, to: Point) {
        let Some(w) = self.windows.get_mut(&id) else { return };
        if !w.mapped {
            w.pending_position = Some(to);
            return;
        }
        w.rect.x = to.x;
        w.rect.y = to.y;
        w.sizing = Sizing::Normal;
        // a glide stops where it is; an opening window opens where it now is
        match &mut w.anim {
            Some(a) if a.opening => a.from = to,
            _ => w.anim = None,
        }
        self.emit_window_changed(id);
    }

    /// Resizes a window to `size`, keeping `anchor` in place.
    pub fn resize_window(&mut self, id: WindowId, size: Size, anchor: Anchor) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.sizing = Sizing::Normal;
            self.request_size(id, size, anchor);
        }
    }

    /// Moves a window by screen pixels.
    pub(super) fn nudge(&mut self, id: WindowId, dx: f64, dy: f64) {
        let z = self.zoom_of(id);
        if let Some(w) = self.windows.get(&id) {
            let to = Point::new(w.rect.x + dx / z, w.rect.y + dy / z);
            self.glide_window(id, to);
        }
    }

    /// Moves a window, drawn gliding there from where it is drawn now.
    pub(super) fn glide_window(&mut self, id: WindowId, to: Point) {
        let duration = std::time::Duration::from_millis(self.config.view.animation_ms as u64);
        let now = self.now;
        let from = self.windows.get(&id).filter(|w| w.mapped).map(|w| match w.anim {
            Some(a) if !a.opening => a.at(now, w.rect).0.origin(),
            _ => w.rect.origin(),
        });
        self.move_window(id, to);
        if let (Some(from), false) = (from, duration.is_zero())
            && let Some(w) = self.windows.get_mut(&id)
            && from != to
        {
            w.anim = Some(WinAnim { from, opening: false, start: now, duration });
        }
    }

    /// Starts dragging a window, grabbed at a screen point of `output`.
    pub fn begin_move(&mut self, id: WindowId, output: OutputId, at: Point) {
        let Some(vp) = self.viewport(output) else { return };
        let Some(w) = self.windows.get(&id) else { return };
        let offset = match w.home {
            Home::Pinned(_) => at - w.rect.origin(),
            Home::Desktop(_) => {
                let p = vp.to_canvas(at);
                Point::new((p.x - w.rect.x) * vp.view.zoom, (p.y - w.rect.y) * vp.view.zoom)
            }
        };
        self.end_fullscreen_of(id);
        self.grabs.insert(id, Grab::Move { offset });
    }

    /// The pointer dragging a window is at a screen point of `output`. Crossing onto
    /// another screen hands the window to that screen's desktop.
    pub fn update_move(&mut self, id: WindowId, output: OutputId, at: Point) {
        let Some(Grab::Move { offset }) = self.grabs.get(&id).copied() else { return };
        let Some(w) = self.windows.get(&id) else { return };
        match w.home {
            Home::Pinned(o) => {
                if o != output {
                    self.repin(id, output);
                }
                self.move_window(id, at - offset);
            }
            Home::Desktop(d) => {
                let Some(target) = self.output(output).filter(|o| o.connected()).map(|o| o.current) else {
                    return;
                };
                if target != d {
                    self.transfer(id, target);
                    self.active = Some(output);
                }
                let Some(vp) = self.viewport(output) else { return };
                let p = vp.to_canvas(at);
                let size = self.windows[&id].rect.size();
                let mut r = Rect::new(p.x - offset.x / vp.view.zoom, p.y - offset.y / vp.view.zoom, size.w, size.h);
                if self.config.snap.enabled {
                    let others = self.others_on(target, id);
                    r = layout::snap(
                        r,
                        &others,
                        self.config.snap.gap,
                        self.config.snap.distance / vp.view.zoom,
                        Edges::ALL,
                    );
                }
                self.move_window(id, r.origin());
            }
        }
    }

    /// Starts resizing a window from the given edges, grabbed at a screen point.
    pub fn begin_resize(&mut self, id: WindowId, edges: Edges, at: Point) {
        if let Some(w) = self.windows.get(&id) {
            let start = w.rect;
            self.end_fullscreen_of(id);
            self.grabs.insert(id, Grab::Resize { start, edges, pointer: at });
        }
    }

    /// The edges nearest to a screen point of a visible window, for a resize drag.
    pub fn edges_near(&self, id: WindowId, at: Point) -> Edges {
        let Some((_, r)) = self.window_on_screen(id) else {
            return Edges { right: true, bottom: true, ..Edges::default() };
        };
        let c = r.center();
        Edges { left: at.x < c.x, right: at.x >= c.x, top: at.y < c.y, bottom: at.y >= c.y }
    }

    /// The pointer resizing a window is at a screen point.
    pub fn update_resize(&mut self, id: WindowId, at: Point) {
        let Some(Grab::Resize { start, edges, pointer }) = self.grabs.get(&id).copied() else { return };
        let z = self.zoom_of(id);
        let (dx, dy) = ((at.x - pointer.x) / z, (at.y - pointer.y) / z);
        let mut r = start;
        if edges.left {
            r.x += dx;
            r.w -= dx;
        } else if edges.right {
            r.w += dx;
        }
        if edges.top {
            r.y += dy;
            r.h -= dy;
        } else if edges.bottom {
            r.h += dy;
        }
        if self.config.snap.enabled
            && let Some(d) = self.window_desktop(id)
        {
            let others = self.others_on(d, id);
            r = layout::snap(r, &others, self.config.snap.gap, self.config.snap.distance / z, edges);
        }
        let anchor = match (edges.left, edges.top) {
            (true, true) => Anchor::BottomRight,
            (true, false) => Anchor::TopRight,
            (false, true) => Anchor::BottomLeft,
            (false, false) => Anchor::TopLeft,
        };
        let Some(w) = self.windows.get(&id) else { return };
        let size = self.clamp_size(w, r.size());
        let (fx, fy) = anchor.fractions();
        let point = Point::new(start.x + fx * start.w, start.y + fy * start.h);
        let w = self.windows.get_mut(&id).expect("checked above");
        w.sizing = Sizing::Normal;
        w.anchor = Some((anchor, point));
        self.effects.push(Effect::Configure { window: id, size: Some(size), fullscreen: false });
    }

    /// The drag is over.
    pub fn end_grab(&mut self, id: WindowId) {
        self.grabs.remove(&id);
    }

    pub(super) fn others_on(&self, desktop: DesktopId, except: WindowId) -> Vec<Rect> {
        self.desktops
            .get(&desktop)
            .map(|d| {
                d.stack.iter().filter(|w| **w != except).filter_map(|w| self.windows.get(w)).map(|w| w.rect).collect()
            })
            .unwrap_or_default()
    }

    /// Moves a canvas window to another desktop, keeping its canvas position.
    pub(super) fn transfer(&mut self, id: WindowId, to: DesktopId) {
        let Some(w) = self.windows.get(&id) else { return };
        let Home::Desktop(from) = w.home else { return };
        if from == to {
            return;
        }
        self.end_fullscreen_of(id);
        if let Some(d) = self.desktops.get_mut(&from) {
            d.stack.retain(|x| *x != id);
        }
        if let Some(d) = self.desktops.get_mut(&to) {
            d.stack.push(id);
        }
        self.windows.get_mut(&id).expect("checked above").home = Home::Desktop(to);
        self.emit_window_changed(id);
        self.drop_if_unused(from);
        self.emit_desktops_changed();
    }

    /// Pins a pinned window to another screen, at the same relative place.
    fn repin(&mut self, id: WindowId, to: OutputId) {
        let Some(Home::Pinned(from)) = self.windows.get(&id).map(|w| w.home) else { return };
        let (Some(a), Some(b)) = (self.output(from).map(|o| o.size()), self.output(to).map(|o| o.size())) else {
            return;
        };
        if let Some(o) = self.output_mut(from) {
            o.pinned.retain(|x| *x != id);
        }
        if let Some(o) = self.output_mut(to) {
            o.pinned.push(id);
        }
        let w = self.windows.get_mut(&id).expect("checked above");
        w.home = Home::Pinned(to);
        let c = w.rect.center();
        let c = Point::new(c.x / a.w * b.w, c.y / a.h * b.h);
        w.rect = Rect::centered(c, w.rect.size());
    }

    /// Sends a window to another screen's current desktop, at the same place relative to
    /// the view, still inside the usable area when it fits.
    pub(super) fn send_to_output_of(&mut self, id: WindowId, to: OutputId) {
        let Some(w) = self.windows.get(&id) else { return };
        if let Home::Pinned(_) = w.home {
            self.repin(id, to);
            return;
        }
        let Some(from) = self.window_output(id) else { return };
        if from == to {
            return;
        }
        let (Some(a), Some(b)) = (self.target_viewport(from), self.target_viewport(to)) else { return };
        let center = a.to_screen(w.rect.center());
        let ua = a.usable_screen();
        let ub = b.usable_screen();
        let frac = Point::new((center.x - ua.x) / ua.w, (center.y - ua.y) / ua.h);
        let landing = b.to_canvas(Point::new(ub.x + frac.x * ub.w, ub.y + frac.y * ub.h));
        let mut r = Rect::centered(landing, w.rect.size());
        let usable = b.usable_canvas();
        if r.w <= usable.w {
            r.x = r.x.clamp(usable.x, usable.right() - r.w);
        }
        if r.h <= usable.h {
            r.y = r.y.clamp(usable.y, usable.bottom() - r.h);
        }
        let target = self.output(to).map(|o| o.current).expect("viewport exists");
        self.transfer(id, target);
        self.move_window(id, r.origin());
    }

    // ------------------------------------------------------------------ sizes

    /// Fullscreen on or off. A fullscreen window covers its screen while its desktop is
    /// shown; focusing another window of that desktop ends it.
    pub(super) fn set_fullscreen(&mut self, id: WindowId, on: bool) {
        let Some(Home::Desktop(d)) = self.windows.get(&id).filter(|w| w.mapped).map(|w| w.home) else { return };
        let is_on = self.desktops.get(&d).is_some_and(|d| d.fullscreen == Some(id));
        if on == is_on {
            return;
        }
        if on {
            if let Some(other) = self.desktops.get(&d).and_then(|d| d.fullscreen) {
                self.set_fullscreen(other, false);
            }
            let size = self.desktops.get(&d).and_then(|d| self.output(d.host)).map(|o| o.size());
            let w = self.windows.get_mut(&id).expect("checked above");
            w.fullscreen_restore = Some(w.rect);
            self.desktops.get_mut(&d).expect("checked above").fullscreen = Some(id);
            self.effects.push(Effect::Configure { window: id, size, fullscreen: true });
        } else {
            self.desktops.get_mut(&d).expect("checked above").fullscreen = None;
            let w = self.windows.get_mut(&id).expect("checked above");
            let restore = w.fullscreen_restore.take().unwrap_or(w.rect);
            w.rect = restore;
            self.effects.push(Effect::Configure { window: id, size: Some(restore.size()), fullscreen: false });
        }
        self.emit_window_changed(id);
    }

    pub(super) fn end_fullscreen_of(&mut self, id: WindowId) {
        self.set_fullscreen(id, false);
    }

    /// Ends the fullscreen window of a desktop, if any.
    pub(super) fn end_fullscreen_on(&mut self, desktop: DesktopId) {
        if let Some(f) = self.desktops.get(&desktop).and_then(|d| d.fullscreen) {
            self.set_fullscreen(f, false);
        }
    }

    /// Toggle: the window fills the usable area at zoom 1, centred.
    pub(super) fn toggle_fit(&mut self, id: WindowId) {
        let Some(w) = self.windows.get(&id) else { return };
        let Home::Desktop(d) = w.home else { return };
        if let Sizing::Fit { restore } = w.sizing {
            self.windows.get_mut(&id).expect("checked").sizing = Sizing::Normal;
            self.move_window(id, restore.origin());
            self.request_size(id, restore.size(), Anchor::TopLeft);
            return;
        }
        let restore = w.rect;
        let Some(vp) = self.desktop_viewport(d) else { return };
        let view = vp.centered_on_zoom(restore.center(), 1.0);
        self.set_view(d, view, true);
        let Some(vp) = self.desktop_viewport(d) else { return };
        let r = vp.usable_canvas().expand(-self.config.snap.gap);
        self.end_fullscreen_of(id);
        self.move_window(id, r.origin());
        self.request_size(id, r.size(), Anchor::TopLeft);
        self.windows.get_mut(&id).expect("checked").sizing = Sizing::Fit { restore };
    }

    /// Toggle: the window grows into the free space around it, inside the view.
    pub(super) fn toggle_fill(&mut self, id: WindowId) {
        let Some(w) = self.windows.get(&id) else { return };
        let Home::Desktop(d) = w.home else { return };
        if let Sizing::Fill { restore } = w.sizing {
            self.windows.get_mut(&id).expect("checked").sizing = Sizing::Normal;
            self.move_window(id, restore.origin());
            self.request_size(id, restore.size(), Anchor::TopLeft);
            return;
        }
        let restore = w.rect;
        let Some(vp) = self.desktop_viewport(d) else { return };
        let gap = self.config.snap.gap;
        let bounds = vp.usable_canvas().expand(-gap);
        let r = layout::fill(restore, &self.others_on(d, id), &bounds, gap);
        self.move_window(id, r.origin());
        self.request_size(id, r.size(), Anchor::TopLeft);
        self.windows.get_mut(&id).expect("checked").sizing = Sizing::Fill { restore };
    }

    /// Toggle: pinned to the screen (shown on every desktop, unaffected by pan and zoom).
    pub(super) fn toggle_pin(&mut self, id: WindowId) {
        let Some(w) = self.windows.get(&id) else { return };
        match w.home {
            Home::Desktop(d) => {
                let Some(output) = self.desktops.get(&d).map(|d| d.host) else { return };
                let Some(vp) = self.desktop_viewport(d) else { return };
                self.end_fullscreen_of(id);
                let w = &self.windows[&id];
                let screen = vp.rect_to_screen(&w.rect);
                let size = w.rect.size();
                let bounds = vp.screen_rect();
                let x = screen.x.clamp(0.0, (bounds.w - size.w).max(0.0));
                let y = screen.y.clamp(0.0, (bounds.h - size.h).max(0.0));
                if let Some(desk) = self.desktops.get_mut(&d) {
                    desk.stack.retain(|x| *x != id);
                }
                if let Some(o) = self.output_mut(output) {
                    o.pinned.push(id);
                }
                let w = self.windows.get_mut(&id).expect("checked");
                w.home = Home::Pinned(output);
                w.rect = Rect::new(x, y, size.w, size.h);
                self.drop_if_unused(d);
            }
            Home::Pinned(o) => {
                let Some(current) = self.output(o).map(|o| o.current) else { return };
                let Some(vp) = self.desktop_viewport(current) else { return };
                if let Some(out) = self.output_mut(o) {
                    out.pinned.retain(|x| *x != id);
                }
                if let Some(desk) = self.desktops.get_mut(&current) {
                    desk.stack.push(id);
                }
                let w = self.windows.get_mut(&id).expect("checked");
                w.home = Home::Desktop(current);
                let origin = vp.to_canvas(w.rect.origin());
                w.rect = Rect::from_origin_size(origin, w.rect.size());
            }
        }
        self.emit_window_changed(id);
        self.emit_desktops_changed();
    }
}
