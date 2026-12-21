//! The state of the whole session and every rule that changes it.
//!
//! The compositor tells the [`World`] what happened (a screen was plugged in, a window
//! mapped, a key was pressed) and applies the [`Effect`]s it returns. Time only moves when
//! the compositor calls [`World::advance`], so everything here is deterministic.

mod actions;
mod focus;
mod outputs;
mod scenes;
mod snapshot;
mod windows;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use aleph_config::{Config, DEFAULT_MODE, ModKey};
use aleph_ipc::Event;

use crate::binds::Bindings;
use crate::geom::{Point, Rect, Size};
use crate::model::*;
use crate::view::{View, ViewAnim, Viewport};

/// Something the compositor must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Send a configure: the size to use (`None`: the app chooses) and whether fullscreen.
    Configure {
        window: WindowId,
        size: Option<Size>,
        fullscreen: bool,
    },
    /// Ask the window to close.
    Close(WindowId),
    /// Give the keyboard to this window, or to nothing.
    KeyboardFocus(Option<WindowId>),
    /// Move the pointer to a point of a screen (screen coordinates).
    WarpPointer {
        output: OutputId,
        at: Point,
    },
    /// Run a shell command; windows it opens belong to `launch`.
    Spawn {
        command: String,
        launch: LaunchId,
    },
    Quit,
    ReloadConfig,
    /// Write a scene file (`scene save`). `windows` are the scene's windows, in order:
    /// their commands are filled in where the compositor can find them.
    SaveScene {
        name: String,
        scene: aleph_config::SavedScene,
        windows: Vec<WindowId>,
    },
    /// Turn the screens on or off.
    MonitorsPower(bool),
}

/// A window drawn on a screen right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Visible {
    pub window: WindowId,
    /// Where it is drawn, in screen coordinates.
    pub rect: Rect,
    /// The zoom it is drawn at (1 for fullscreen and pinned windows).
    pub zoom: f64,
    pub kind: VisibleKind,
    /// How opaque it is drawn (below 1 while it opens), on top of its own opacity.
    pub alpha: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibleKind {
    Canvas,
    Fullscreen,
    Pinned,
}

/// A drag in progress.
#[derive(Debug, Clone, Copy)]
enum Grab {
    Move { offset: Point },
    Resize { start: Rect, edges: crate::layout::Edges, pointer: Point },
}

/// What an IPC request asked an action to apply to, instead of the focused ones.
#[derive(Debug, Clone, Copy, Default)]
struct Subject {
    window: Option<WindowId>,
    output: Option<OutputId>,
}

/// The whole session.
pub struct World {
    config: Arc<Config>,
    binds: Bindings,
    nested: bool,
    now: Duration,
    next_id: u64,
    outputs: Vec<Output>,
    desktops: BTreeMap<DesktopId, Desktop>,
    windows: BTreeMap<WindowId, Window>,
    focus: Option<WindowId>,
    active: Option<OutputId>,
    pointer: Option<(OutputId, Point)>,
    mru: Vec<WindowId>,
    /// Alt-Tab in progress: the windows in the order it goes through, where it is, and
    /// the modifiers that keep it going.
    cycle: Option<focus::Cycle>,
    /// The modifiers of the key binding being run, if a key binding is running.
    binding_mods: Option<aleph_config::Mods>,
    mode: String,
    launches: Vec<PendingLaunch>,
    scene_instances: Vec<scenes::SceneInstance>,
    /// Autoloaded scenes may open (the session can start programs).
    scenes_started: bool,
    remembered: HashMap<(String, u8), View>,
    subject: Subject,
    grabs: HashMap<WindowId, Grab>,
    effects: Vec<Effect>,
    events: Vec<Event>,
    /// The session is locked: bindings and pointer focus are off.
    locked: bool,
}

/// How long a `spawn` waits for its window.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);

impl World {
    /// A session with no screen yet. `nested` picks the nested session's main modifier.
    /// Running in a window of another session, or headless.
    pub fn is_nested(&self) -> bool {
        self.nested
    }

    pub fn new(config: Arc<Config>, nested: bool) -> World {
        let mod_key = if nested { config.nested.mod_key } else { config.mod_key };
        World {
            binds: Bindings::compile(&config, mod_key),
            config,
            nested,
            now: Duration::ZERO,
            next_id: 1,
            outputs: Vec::new(),
            desktops: BTreeMap::new(),
            windows: BTreeMap::new(),
            focus: None,
            active: None,
            pointer: None,
            mru: Vec::new(),
            cycle: None,
            binding_mods: None,
            mode: DEFAULT_MODE.to_string(),
            launches: Vec::new(),
            scene_instances: Vec::new(),
            scenes_started: false,
            remembered: HashMap::new(),
            subject: Subject::default(),
            grabs: HashMap::new(),
            effects: Vec::new(),
            events: Vec::new(),
            locked: false,
        }
    }

    /// The session was locked or unlocked.
    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Replaces the configuration (after a reload).
    pub fn set_config(&mut self, config: Arc<Config>) {
        let mod_key: ModKey = if self.nested { config.nested.mod_key } else { config.mod_key };
        self.binds = Bindings::compile(&config, mod_key);
        if !self.binds.has_mode(&self.mode) {
            self.set_mode(DEFAULT_MODE);
        }
        for o in &mut self.outputs {
            o.default_zoom = config.output(&o.identity.connector).map_or(1.0, |c| c.zoom);
        }
        self.config = config;
        self.events.push(Event::ConfigReloaded { error: None });
    }

    pub fn bindings(&self) -> &Bindings {
        &self.binds
    }

    pub fn now(&self) -> Duration {
        self.now
    }

    /// Moves time forward: animations progress, unplugged screens' grace periods end,
    /// old launches are forgotten.
    pub fn advance(&mut self, now: Duration) {
        self.now = now.max(self.now);
        let settled: Vec<DesktopId> =
            self.desktops.values().filter(|d| d.anim.is_some_and(|a| a.done(self.now))).map(|d| d.id).collect();
        for id in settled {
            if let Some(d) = self.desktops.get_mut(&id) {
                d.anim = None;
            }
            self.emit_view_settled(id);
        }
        let now = self.now;
        for w in self.windows.values_mut() {
            if w.anim.is_some_and(|a| a.progress(now) >= 1.0) {
                w.anim = None;
            }
        }
        self.expire_grace_periods();
        let before = self.launches.len();
        self.launches.retain(|l| now.saturating_sub(l.at) < LAUNCH_TIMEOUT);
        if self.launches.len() != before {
            self.scene_launches_expired();
        }
    }

    /// Whether a view is moving (the compositor should keep drawing).
    pub fn is_animating(&self) -> bool {
        self.desktops.values().any(|d| d.anim.is_some()) || self.windows.values().any(|w| w.anim.is_some())
    }

    /// Effects produced since the last call.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// IPC events produced since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    // ------------------------------------------------------------------ queries

    pub fn outputs(&self) -> impl Iterator<Item = &Output> {
        self.outputs.iter()
    }

    pub fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|o| o.id == id)
    }

    pub fn output_by_name(&self, name: &str) -> Option<&Output> {
        self.outputs.iter().find(|o| o.identity.connector == name)
    }

    pub fn desktops(&self) -> impl Iterator<Item = &Desktop> {
        self.desktops.values()
    }

    pub fn desktop(&self, id: DesktopId) -> Option<&Desktop> {
        self.desktops.get(&id)
    }

    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.focus
    }

    /// The screen that keyboard actions apply to: the focused window's, or the one the
    /// pointer last entered.
    pub fn active_output(&self) -> Option<OutputId> {
        self.active
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    /// The screen a window is on: its desktop's host, or the screen it is pinned to.
    pub fn window_output(&self, id: WindowId) -> Option<OutputId> {
        match self.windows.get(&id)?.home {
            Home::Desktop(d) => self.desktops.get(&d).map(|d| d.host),
            Home::Pinned(o) => Some(o),
        }
    }

    pub fn window_desktop(&self, id: WindowId) -> Option<DesktopId> {
        match self.windows.get(&id)?.home {
            Home::Desktop(d) => Some(d),
            Home::Pinned(_) => None,
        }
    }

    /// Whether the desktop is the one a plugged-in screen shows.
    pub fn is_shown(&self, desktop: DesktopId) -> bool {
        self.desktops
            .get(&desktop)
            .and_then(|d| self.output(d.host))
            .is_some_and(|o| o.connected() && o.current == desktop)
    }

    /// The view drawn right now on a desktop (mid-animation if it is moving).
    pub fn displayed_view(&self, desktop: DesktopId) -> Option<View> {
        let d = self.desktops.get(&desktop)?;
        Some(d.anim.map_or(d.view, |a| a.at(self.now)))
    }

    /// The screen's current desktop and its view as drawn right now.
    pub fn viewport(&self, output: OutputId) -> Option<Viewport> {
        let o = self.output(output)?;
        let view = self.displayed_view(o.current)?;
        Some(Viewport::new(view, o.size(), o.insets))
    }

    /// Like [`World::viewport`], with the view where it is going rather than where it is.
    pub fn target_viewport(&self, output: OutputId) -> Option<Viewport> {
        let o = self.output(output)?;
        let d = self.desktops.get(&o.current)?;
        Some(Viewport::new(d.view, o.size(), o.insets))
    }

    fn desktop_viewport(&self, desktop: DesktopId) -> Option<Viewport> {
        let d = self.desktops.get(&desktop)?;
        let o = self.output(d.host)?;
        Some(Viewport::new(d.view, o.size(), o.insets))
    }

    /// Windows drawn on a screen, bottom to top: the current desktop's (or its fullscreen
    /// window), then the pinned ones.
    pub fn visible_windows(&self, output: OutputId) -> Vec<Visible> {
        let Some(o) = self.output(output).filter(|o| o.connected()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let (Some(d), Some(vp)) = (self.desktops.get(&o.current), self.viewport(output)) {
            match d.fullscreen {
                Some(w) => out.push(Visible {
                    window: w,
                    rect: Rect::from_origin_size(Point::default(), o.size()),
                    zoom: 1.0,
                    kind: VisibleKind::Fullscreen,
                    alpha: 1.0,
                }),
                None => {
                    for w in &d.stack {
                        if let Some(win) = self.windows.get(w) {
                            let (rect, alpha) = match win.anim {
                                Some(a) => a.at(self.now, win.rect),
                                None => (win.rect, 1.0),
                            };
                            out.push(Visible {
                                window: *w,
                                rect: vp.rect_to_screen(&rect),
                                zoom: vp.view.zoom * rect.w / win.rect.w.max(1.0),
                                kind: VisibleKind::Canvas,
                                alpha,
                            });
                        }
                    }
                }
            }
        }
        for w in &o.pinned {
            if let Some(win) = self.windows.get(w) {
                out.push(Visible { window: *w, rect: win.rect, zoom: 1.0, kind: VisibleKind::Pinned, alpha: 1.0 });
            }
        }
        out
    }

    /// The window under a screen point, as drawn right now.
    pub fn window_at(&self, output: OutputId, at: Point) -> Option<WindowId> {
        self.visible_windows(output).iter().rev().find(|v| v.rect.contains(at)).map(|v| v.window)
    }

    /// Where a window is drawn, if it is visible.
    pub fn window_on_screen(&self, id: WindowId) -> Option<(OutputId, Rect)> {
        let output = self.window_output(id)?;
        self.visible_windows(output).into_iter().find(|v| v.window == id).map(|v| (output, v.rect))
    }

    // ------------------------------------------------------------------ helpers

    fn alloc(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn output_mut(&mut self, id: OutputId) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|o| o.id == id)
    }

    fn connected(&self) -> impl Iterator<Item = &Output> {
        self.outputs.iter().filter(|o| o.connected())
    }

    /// The output actions apply to.
    fn subject_output(&self) -> Option<OutputId> {
        self.subject
            .output
            .or(self.active)
            .filter(|o| self.output(*o).is_some_and(Output::connected))
            .or_else(|| self.connected().next().map(|o| o.id))
    }

    /// The window actions apply to.
    fn subject_window(&self) -> Option<WindowId> {
        self.subject.window.or(self.focus).filter(|w| self.windows.get(w).is_some_and(|w| w.mapped))
    }

    fn desktop_by_key(&self, owner: OutputId, number: u8) -> Option<DesktopId> {
        self.desktops.values().find(|d| d.owner == owner && d.number == number).map(|d| d.id)
    }

    /// The screen's own desktop `number`, created if needed (attached to the screen).
    fn own_desktop(&mut self, output: OutputId, number: u8) -> DesktopId {
        if let Some(id) = self.desktop_by_key(output, number) {
            return id;
        }
        let id = DesktopId(self.alloc());
        let (key, zoom) = match self.output(output) {
            Some(o) => (o.identity.key(), o.default_zoom),
            None => (String::new(), 1.0),
        };
        let view = self.remembered.get(&(key, number)).copied().unwrap_or(View::new(Point::default(), zoom));
        self.desktops.insert(
            id,
            Desktop {
                id,
                owner: output,
                number,
                host: output,
                view,
                anim: None,
                overview_return: None,
                home_return: None,
                fullscreen: None,
                stack: Vec::new(),
                spiral: Vec::new(),
            },
        );
        self.emit_desktops_changed();
        id
    }

    /// Drops a desktop nobody looks at and that holds no window, remembering its view.
    fn drop_if_unused(&mut self, desktop: DesktopId) {
        let Some(d) = self.desktops.get(&desktop) else { return };
        let in_use = !d.stack.is_empty()
            || self.outputs.iter().any(|o| o.current == desktop)
            || self.windows.values().any(|w| w.home == Home::Desktop(desktop));
        if in_use {
            return;
        }
        if let Some(o) = self.output(d.owner) {
            self.remembered.insert((o.identity.key(), d.number), d.view);
        }
        self.desktops.remove(&desktop);
        self.emit_desktops_changed();
    }

    /// Points a desktop's view somewhere, animated unless `animate` is false or animations
    /// are off. Leaving the overview this way forgets where it would have returned.
    fn set_view(&mut self, desktop: DesktopId, view: View, animate: bool) {
        let duration = Duration::from_millis(self.config.view.animation_ms as u64);
        let (zmin, zmax) = (self.config.view.zoom_min, self.config.view.zoom_max);
        let host = match self.desktops.get(&desktop) {
            Some(d) => d.host,
            None => return,
        };
        let (size, insets, scale) = match self.output(host) {
            Some(o) => (o.size(), o.insets, o.scale),
            None => return,
        };
        let mut view = View::new(view.center, view.zoom.clamp(zmin, zmax));
        view = Viewport::new(view, size, insets).pixel_aligned(scale);
        let now = self.now;
        let displayed = self.displayed_view(desktop).unwrap_or(view);
        let d = self.desktops.get_mut(&desktop).expect("checked above");
        if d.view.approx_eq(&view) && d.anim.is_none() {
            return;
        }
        d.view = view;
        d.anim = (animate && !duration.is_zero() && !displayed.approx_eq(&view)).then_some(ViewAnim {
            from: displayed,
            to: view,
            start: now,
            duration,
        });
        let animating = d.anim.is_some();
        self.emit_view(desktop, false);
        if !animating {
            self.emit_view(desktop, true);
        }
    }

    fn emit_view_settled(&mut self, desktop: DesktopId) {
        self.emit_view(desktop, true);
    }

    fn emit_view(&mut self, desktop: DesktopId, settled: bool) {
        let Some(d) = self.desktops.get(&desktop) else { return };
        let output = self.output(d.host).map(|o| o.name().to_string()).unwrap_or_default();
        let view = aleph_ipc::ViewInfo { center: [d.view.center.x, d.view.center.y], zoom: d.view.zoom };
        self.events.push(if settled {
            Event::ViewSettled { output, desktop: desktop.0, view }
        } else {
            Event::ViewChanged { output, desktop: desktop.0, view }
        });
    }

    fn emit_desktops_changed(&mut self) {
        let desktops = self.desktop_infos();
        self.events.push(Event::DesktopsChanged { desktops });
    }

    fn emit_window_changed(&mut self, id: WindowId) {
        if let Some(info) = self.window_info(id) {
            self.events.push(Event::WindowChanged(info));
        }
    }

    fn set_mode(&mut self, mode: &str) {
        if self.mode != mode {
            self.mode = mode.to_string();
            self.events.push(Event::ModeChanged { mode: mode.to_string() });
        }
    }

    /// Checks that the model is consistent. For tests and debug builds.
    pub fn check_invariants(&self) -> Result<(), String> {
        for w in self.windows.values() {
            let mut places = 0;
            for d in self.desktops.values() {
                places += d.stack.iter().filter(|x| **x == w.id).count();
                if d.stack.contains(&w.id) && w.home != Home::Desktop(d.id) {
                    return Err(format!("window {:?} stacked on a desktop that isn't its home", w.id));
                }
            }
            for o in &self.outputs {
                places += o.pinned.iter().filter(|x| **x == w.id).count();
                if o.pinned.contains(&w.id) && w.home != Home::Pinned(o.id) {
                    return Err(format!("window {:?} pinned to a screen that isn't its home", w.id));
                }
            }
            let expected = usize::from(w.mapped);
            if places != expected {
                return Err(format!("window {:?} (mapped: {}) is in {places} lists", w.id, w.mapped));
            }
            match w.home {
                Home::Desktop(d) if w.mapped && !self.desktops.contains_key(&d) => {
                    return Err(format!("window {:?} lives on a missing desktop", w.id));
                }
                Home::Pinned(o) if self.output(o).is_none() => {
                    return Err(format!("window {:?} is pinned to a missing screen", w.id));
                }
                _ => {}
            }
        }
        for d in self.desktops.values() {
            if self.output(d.host).is_none() || self.output(d.owner).is_none() {
                return Err(format!("desktop {:?} has a missing owner or host", d.id));
            }
            if let Some(f) = d.fullscreen
                && !d.stack.contains(&f)
            {
                return Err(format!("desktop {:?} has a fullscreen window not on it", d.id));
            }
        }
        for o in self.connected() {
            match self.desktops.get(&o.current) {
                Some(d) if d.host == o.id => {}
                _ => return Err(format!("screen {} shows a desktop it doesn't host", o.name())),
            }
        }
        let shown = |d: &DesktopId| self.connected().filter(|o| o.current == *d).count();
        if self.desktops.keys().any(|d| shown(d) > 1) {
            return Err("a desktop is shown on two screens".into());
        }
        if let Some(f) = self.focus
            && !self.windows.get(&f).is_some_and(|w| w.mapped)
        {
            return Err("the focused window isn't mapped".into());
        }
        Ok(())
    }
}
