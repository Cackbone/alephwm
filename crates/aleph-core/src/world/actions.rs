//! Running actions: from bindings, IPC requests and hooks.

use aleph_config::{
    Action, DEFAULT_MODE, DesktopRef, Direction, Mods, MouseAction, MouseContext, MouseInput, OutputRef, SceneCommand,
    Zoom,
};
use aleph_ipc::Target;

use super::{Effect, Subject, World};
use crate::geom::{Point, Size};
use crate::layout;
use crate::model::*;
use crate::view::View;

impl World {
    /// A key was pressed (or is repeating, with `repeat`). `None` when no binding took it
    /// (the app gets it); otherwise whether the binding repeats while the key is held.
    /// `raw` is the key's symbol on the layout's first level, `modified` the symbol typed.
    pub fn key_pressed(
        &mut self,
        mods: Mods,
        raw: Option<u32>,
        modified: u32,
        repeat: bool,
        locked: bool,
    ) -> Option<bool> {
        let bind = self.binds.key(&self.mode, mods, raw, modified).cloned()?;
        if locked && !bind.allow_when_locked {
            return None;
        }
        if repeat && !bind.repeat {
            return Some(false);
        }
        self.binding_mods = Some(mods);
        let _ = self.dispatch(&bind.action);
        self.binding_mods = None;
        Some(bind.repeat)
    }

    /// The modifiers held changed: letting go of the ones a window cycle started with
    /// settles on the window it reached.
    pub fn modifiers_changed(&mut self, mods: Mods) {
        let Some(c) = &self.cycle else { return };
        let main = if c.mods.without(Mods::SHIFT) == Mods::NONE { c.mods } else { c.mods.without(Mods::SHIFT) };
        if !mods.contains(main) {
            self.end_cycle();
        }
    }

    /// The mouse binding for a button, scroll or gesture with these modifiers, the pointer
    /// being on the empty canvas or over a window (or a panel), if any.
    pub fn mouse_binding(&self, mods: Mods, input: MouseInput, on: MouseContext) -> Option<MouseAction> {
        if self.mode != DEFAULT_MODE || self.locked {
            return None;
        }
        self.binds.button(on, mods, input).cloned()
    }

    /// Zooms a screen by a factor around a point of it, following the wheel or fingers
    /// (no animation).
    pub fn zoom_by(&mut self, output: OutputId, factor: f64, at: Point) {
        let Some(d) = self.output(output).map(|o| o.current) else { return };
        let Some(view) = self.displayed_view(d) else { return };
        self.zoom(output, Zoom::To(view.zoom * factor), Some((output, at)));
    }

    /// Runs an action on the focused window and active screen.
    pub fn dispatch(&mut self, action: &Action) -> Result<(), String> {
        self.run(action, None)
    }

    /// Runs an action started by the pointer at a point of `output` (zooming happens
    /// around the pointer).
    pub fn dispatch_at_pointer(&mut self, action: &Action, output: OutputId, at: Point) -> Result<(), String> {
        self.run(action, Some((output, at)))
    }

    /// Runs an action on the targets an IPC request named.
    pub fn dispatch_on(&mut self, action: &Action, target: &Target) -> Result<(), String> {
        let output = match target.output.as_deref() {
            None | Some("focused") => None,
            Some("cursor") => self.pointer.map(|(o, _)| o),
            Some(name) => Some(self.output_by_name(name).ok_or_else(|| format!("no output {name}"))?.id),
        };
        let window = match target.window {
            None => None,
            Some(id) => {
                let id = WindowId(id);
                if !self.windows.get(&id).is_some_and(|w| w.mapped) {
                    return Err(format!("no window {}", id.0));
                }
                Some(id)
            }
        };
        if let (Some(n), Some(o)) = (target.desktop, output.or(self.subject_output())) {
            // a desktop target: show it first, then act there
            let d = self.own_desktop(o, n);
            self.go_to_desktop(o, d);
        }
        self.subject = Subject { window, output: output.or_else(|| window.and_then(|w| self.window_output(w))) };
        let result = self.run(action, None);
        self.subject = Subject::default();
        result
    }

    fn run(&mut self, action: &Action, pointer: Option<(OutputId, Point)>) -> Result<(), String> {
        let output = self.subject_output();
        let window = self.subject_window();
        let need_window = || window.ok_or_else(|| "no focused window".to_string());
        let need_output = || output.ok_or_else(|| "no screen".to_string());
        match action {
            Action::None => {}
            Action::Spawn(command) => {
                let launch = LaunchId(self.alloc());
                if let Some(o) = output.and_then(|o| self.output(o))
                    && let Some(d) = self.desktops.get(&o.current)
                {
                    self.launches.push(PendingLaunch {
                        id: launch,
                        desktop: (d.owner, d.number),
                        at: self.now,
                        slot: None,
                        command: command.clone(),
                    });
                }
                self.effects.push(Effect::Spawn { command: command.clone(), launch });
            }
            Action::Close => {
                let w = need_window()?;
                self.effects.push(Effect::Close(w));
            }
            Action::Quit => self.effects.push(Effect::Quit),
            Action::ReloadConfig => self.effects.push(Effect::ReloadConfig),
            Action::PowerOffMonitors => self.effects.push(Effect::MonitorsPower(false)),
            Action::PowerOnMonitors => self.effects.push(Effect::MonitorsPower(true)),
            Action::Focus(dir) => self.focus_direction(*dir),
            Action::FocusLast { back } => self.focus_last(*back),
            Action::FocusOutput(r) => {
                let to = self.resolve_output(need_output()?, r)?;
                self.focus_output(to);
            }
            Action::Move(dir, step) => {
                let w = need_window()?;
                let step = step.unwrap_or(self.config.windows.nudge);
                let (x, y) = dir.vector();
                self.nudge(w, x * step, y * step);
            }
            Action::Resize { dw, dh, anchor } => {
                let w = need_window()?;
                self.end_fullscreen_of(w);
                let r = self.windows[&w].rect;
                self.resize_window(w, Size::new(r.w + dw, r.h + dh), *anchor);
            }
            Action::SetSize { w: width, h, anchor } => {
                let w = need_window()?;
                self.end_fullscreen_of(w);
                self.resize_window(w, Size::new(*width, *h), *anchor);
            }
            Action::Fit => self.toggle_fit(need_window()?),
            Action::Fill => self.toggle_fill(need_window()?),
            Action::Fullscreen => {
                let w = need_window()?;
                let on =
                    self.window_desktop(w).and_then(|d| self.desktops.get(&d)).is_some_and(|d| d.fullscreen == Some(w));
                self.set_fullscreen(w, !on);
            }
            Action::Pin => self.toggle_pin(need_window()?),
            Action::Center => {
                let w = need_window()?;
                if let Some(d) = self.window_desktop(w)
                    && let Some(vp) = self.desktop_viewport(d)
                {
                    let view = vp.centered_on(self.windows[&w].rect.center());
                    self.end_fullscreen_on(d);
                    self.set_view(d, view, true);
                }
            }
            Action::Desktop(r) => self.desktop_action(need_output()?, *r),
            Action::SendToDesktop(n) => {
                let w = need_window()?;
                let output = self.window_output(w).ok_or("the window has no screen")?;
                if let Some(Home::Desktop(from)) = self.windows.get(&w).map(|x| x.home) {
                    let to = self.own_desktop(output, *n);
                    if to != from {
                        let center = self.windows[&w].rect.center();
                        self.transfer(w, to);
                        if self.focus == Some(w) {
                            self.focus = None;
                            self.effects.push(Effect::KeyboardFocus(None));
                            self.events.push(aleph_ipc::Event::FocusChanged { id: None });
                            self.refocus_after_leaving(Home::Desktop(from), center, false);
                        }
                    }
                }
            }
            Action::SendToOutput(r) => {
                let w = need_window()?;
                let from = self.window_output(w).ok_or("the window has no screen")?;
                let to = self.resolve_output(from, r)?;
                self.send_to_output_of(w, to);
                if self.focus == Some(w) || self.subject.window.is_none() {
                    self.focus_window_by_action(w);
                }
            }
            Action::Overview => self.toggle_overview(need_output()?),
            Action::Home => self.toggle_home(need_output()?),
            Action::Zoom(z) => self.zoom(need_output()?, *z, pointer),
            Action::Pan(dir, step) => {
                let o = need_output()?;
                let step = step.unwrap_or(self.config.view.pan_step);
                self.pan(o, *dir, step);
            }
            Action::Scene(SceneCommand::Load { name, vars }) => self.load_scene(name, vars, output)?,
            Action::Scene(SceneCommand::Close { name }) => self.close_scene(name)?,
            Action::Scene(SceneCommand::Save { name, relative }) => self.save_scene(name, *relative, output)?,
            Action::Mode(name) => {
                if name != DEFAULT_MODE && !self.binds.has_mode(name) {
                    return Err(format!("no mode named {name}"));
                }
                self.set_mode(name);
            }
        }
        Ok(())
    }

    fn resolve_output(&self, from: OutputId, r: &OutputRef) -> Result<OutputId, String> {
        match r {
            OutputRef::Name(name) => self
                .output_by_name(name)
                .filter(|o| o.connected())
                .map(|o| o.id)
                .ok_or_else(|| format!("no output {name}")),
            OutputRef::Dir(dir) => {
                let here = self.output(from).ok_or("no screen")?.layout;
                let others: Vec<_> = self.connected().filter(|o| o.id != from).map(|o| (o.id, o.layout)).collect();
                layout::neighbour(&here, &others, *dir).ok_or_else(|| format!("no screen to the {}", dir.name()))
            }
        }
    }

    fn desktop_action(&mut self, output: OutputId, r: DesktopRef) {
        let Some(o) = self.output(output) else { return };
        let current = o.current;
        let previous = o.previous;
        let target = match r {
            DesktopRef::Number(n) => {
                let own = self.desktop_by_key(output, n).filter(|d| self.desktops[d].host == output);
                if own == Some(current) {
                    // the same key again: back to the previous desktop
                    match self.previous_desktop(output, previous) {
                        Some(p) => p,
                        None => return,
                    }
                } else {
                    match own {
                        Some(d) => d,
                        None => self.own_desktop(output, n),
                    }
                }
            }
            DesktopRef::Back => match self.previous_desktop(output, previous) {
                Some(p) => p,
                None => return,
            },
            DesktopRef::Next | DesktopRef::Prev => {
                let list = self.desktop_list(output);
                let Some(i) = list.iter().position(|d| *d == current) else { return };
                let n = list.len();
                let j = if r == DesktopRef::Next { (i + 1) % n } else { (i + n - 1) % n };
                list[j]
            }
        };
        if self.desktops.get(&target).is_some_and(|d| d.host == output) {
            self.go_to_desktop(output, target);
        }
    }

    /// The screen's previous desktop: its own (made again if it was dropped), or a hosted
    /// one still there.
    fn previous_desktop(&mut self, output: OutputId, previous: Option<(OutputId, u8)>) -> Option<DesktopId> {
        let (owner, n) = previous?;
        if owner == output {
            return Some(self.own_desktop(output, n));
        }
        self.desktop_by_key(owner, n).filter(|d| self.desktops[d].host == output)
    }

    /// Shows a desktop on the screen it is on and focuses there, as a bar asks.
    pub fn activate_desktop(&mut self, id: DesktopId) {
        let Some(host) = self.desktops.get(&id).map(|d| d.host) else { return };
        if self.output(host).is_some_and(|o| o.status == OutputStatus::Connected && o.current != id) {
            self.go_to_desktop(host, id);
        }
    }

    /// The desktops a screen lists: its own by number, then hosted ones.
    pub fn desktop_list(&self, output: OutputId) -> Vec<DesktopId> {
        let mut list: Vec<&Desktop> = self.desktops.values().filter(|d| d.host == output).collect();
        list.sort_by_key(|d| (d.owner != output, d.owner, d.number));
        list.into_iter().map(|d| d.id).collect()
    }

    fn toggle_overview(&mut self, output: OutputId) {
        let Some(d) = self.output(output).map(|o| o.current) else { return };
        if let Some(back) = self.desktops.get(&d).and_then(|d| d.overview_return) {
            self.desktops.get_mut(&d).expect("checked").overview_return = None;
            self.set_view(d, back, true);
            return;
        }
        let rects: Vec<_> =
            self.desktops[&d].stack.iter().filter_map(|w| self.windows.get(w)).map(|w| w.rect).collect();
        let Some(bbox) = layout::bounding_box(&rects) else { return };
        let Some(vp) = self.desktop_viewport(d) else { return };
        let cfg = &self.config.view;
        let view = vp.framing(&bbox, cfg.overview_padding, 1.0, cfg.zoom_min);
        let current = vp.view;
        self.end_fullscreen_on(d);
        self.set_view(d, view, true);
        self.desktops.get_mut(&d).expect("checked").overview_return = Some(current);
    }

    /// Shows the canvas origin at the current zoom; again while it's still shown, back to
    /// the view from before.
    fn toggle_home(&mut self, output: OutputId) {
        let Some(d) = self.output(output).map(|o| o.current) else { return };
        let Some(vp) = self.desktop_viewport(d) else { return };
        let current = self.desktops[&d].view;
        if let Some((home, back)) = self.desktops[&d].home_return
            && home == current
        {
            self.desktops.get_mut(&d).expect("checked").home_return = None;
            self.set_view(d, back, true);
            return;
        }
        let home = vp.centered_on(Point::new(0.0, 0.0));
        self.end_fullscreen_on(d);
        let desk = self.desktops.get_mut(&d).expect("checked");
        desk.overview_return = None;
        desk.home_return = Some((home, current));
        self.set_view(d, home, true);
    }

    /// How far out zooming goes on a desktop: down to where all its windows fit on the
    /// screen (never stopping above 50%), or `zoom_min`.
    fn zoom_floor(&self, d: DesktopId) -> f64 {
        let cfg = &self.config.view;
        if !cfg.zoom_out_to_fit {
            return cfg.zoom_min;
        }
        let rects: Vec<_> =
            self.desktops[&d].stack.iter().filter_map(|w| self.windows.get(w)).map(|w| w.rect).collect();
        let fit = match (layout::bounding_box(&rects), self.desktop_viewport(d)) {
            (Some(bbox), Some(vp)) => vp.framing(&bbox, cfg.overview_padding, 1.0, cfg.zoom_min).zoom,
            _ => 1.0,
        };
        fit.min(0.5).max(cfg.zoom_min)
    }

    fn zoom(&mut self, output: OutputId, z: Zoom, pointer: Option<(OutputId, Point)>) {
        let Some(o) = self.output(output) else { return };
        let d = o.current;
        let default_zoom = o.default_zoom;
        let Some(vp) = self.desktop_viewport(d) else { return };
        let step = self.config.view.zoom_step;
        let level = match z {
            Zoom::In => vp.view.zoom * step,
            Zoom::Out => vp.view.zoom / step,
            Zoom::Reset => default_zoom,
            Zoom::To(level) => level,
        };
        // the limits never push the zoom the other way than asked
        let level = match z {
            Zoom::Reset => level,
            _ => level.clamp(self.zoom_floor(d).min(vp.view.zoom), self.config.view.zoom_max.max(vp.view.zoom)),
        };
        let anchor = match pointer {
            Some((o, at)) if o == output => at,
            _ => vp.usable_screen().center(),
        };
        let view = vp.zoomed_at(anchor, level);
        self.end_fullscreen_on(d);
        if let Some(desk) = self.desktops.get_mut(&d) {
            desk.overview_return = None;
        }
        // zooming by the pointer follows the wheel: no animation
        self.set_view(d, view, pointer.is_none());
    }

    fn pan(&mut self, output: OutputId, dir: Direction, step: f64) {
        let Some(d) = self.output(output).map(|o| o.current) else { return };
        let Some(view) = self.desktops.get(&d).map(|d| d.view) else { return };
        let (x, y) = dir.vector();
        let center = Point::new(view.center.x + x * step / view.zoom, view.center.y + y * step / view.zoom);
        self.end_fullscreen_on(d);
        if let Some(desk) = self.desktops.get_mut(&d) {
            desk.overview_return = None;
        }
        self.set_view(d, View::new(center, view.zoom), true);
    }

    /// Drags the canvas of a screen by screen pixels (follows the pointer: no animation).
    pub fn pan_by(&mut self, output: OutputId, dx: f64, dy: f64) {
        let Some(d) = self.output(output).map(|o| o.current) else { return };
        let Some(view) = self.displayed_view(d) else { return };
        let center = Point::new(view.center.x - dx / view.zoom, view.center.y - dy / view.zoom);
        self.end_fullscreen_on(d);
        if let Some(desk) = self.desktops.get_mut(&d) {
            desk.overview_return = None;
        }
        self.set_view(d, View::new(center, view.zoom), false);
    }

    /// Sets the view of a screen's current desktop (IPC). Unset parts stay as they are.
    pub fn set_output_view(
        &mut self,
        output: OutputId,
        center: Option<Point>,
        zoom: Option<f64>,
    ) -> Result<DesktopId, String> {
        let d = self.output(output).filter(|o| o.connected()).map(|o| o.current).ok_or("that screen is unplugged")?;
        let view = self.desktops[&d].view;
        let target = View::new(center.unwrap_or(view.center), zoom.unwrap_or(view.zoom));
        if let Some(desk) = self.desktops.get_mut(&d) {
            desk.overview_return = None;
        }
        self.set_view(d, target, true);
        Ok(d)
    }

    /// Whether the view of a desktop is still moving (for IPC requests that wait).
    pub fn view_moving(&self, desktop: DesktopId) -> bool {
        self.desktops.get(&desktop).is_some_and(|d| d.anim.is_some())
    }
}
