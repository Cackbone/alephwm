//! Scenes: groups of windows opened together, each straight into its place. A load
//! resolves where the group goes, then each window either is an open one moved into its
//! place (reuse) or comes from a launch that carries its slot: the window gets its size
//! before its first frame and its position when it maps, so nothing opens elsewhere and
//! jumps.

use aleph_config::{
    Align, Scene, SceneAnchor, SceneDesktop, SceneOutput, SceneOutputGone, SceneViewMode, SceneWindow, Side,
    WhenOccupied,
};

use super::{Effect, World};
use crate::geom::{Point, Rect, Size};
use crate::layout;
use crate::model::*;
use crate::view::View;

/// A scene that was loaded, and the windows of its slots.
#[derive(Debug, Clone)]
pub(crate) struct SceneInstance {
    pub id: u64,
    pub name: String,
    pub desktop: DesktopId,
    /// The canvas point the scene's positions are relative to.
    pub offset: Point,
    pub slots: Vec<SlotState>,
    /// `view = "fit"` waits for the windows whose size the apps pick.
    pub fit_pending: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SlotState {
    pub window: Option<WindowId>,
    pub launch: Option<LaunchId>,
    /// Where it was put: a window still there follows the window it is placed beside.
    pub placed: Option<Point>,
}

impl World {
    /// `scene load NAME`: opens a scene on the subject screen (or the one it names).
    pub(super) fn load_scene(
        &mut self,
        name: &str,
        vars: &[(String, String)],
        subject: Option<OutputId>,
    ) -> Result<(), String> {
        let scene = self.config.scenes.get(name).cloned().ok_or_else(|| format!("no scene named {name}"))?;
        let output = match &scene.output {
            SceneOutput::Focused => subject.ok_or("no screen")?,
            SceneOutput::Cursor => self.pointer.map(|(o, _)| o).or(subject).ok_or("no screen")?,
            SceneOutput::Named(n) => self
                .output_by_name(n)
                .filter(|o| o.connected())
                .map(|o| o.id)
                .ok_or_else(|| format!("screen {n} isn't connected"))?,
        };
        let current = self.output(output).ok_or("no screen")?.current;
        let mut desktop = match scene.desktop {
            SceneDesktop::Current => current,
            SceneDesktop::Number(n) => self.own_desktop(output, n),
            SceneDesktop::Empty => self.empty_desktop(output),
        };
        let gap = self.config.snap.gap;
        let declared = declared_rects(&scene, gap);
        let group = layout::bounding_box(declared.iter().flatten());
        let reusable = self.reusable_windows(name, &scene);
        let mut offset = self.scene_offset(&scene, desktop, group);
        // windows already where the group goes
        if let Some(group) = group
            && scene.anchor != SceneAnchor::Free
        {
            let placed = group.translate(offset);
            let in_the_way: Vec<(WindowId, Rect)> = self
                .desktops
                .get(&desktop)
                .map(|d| d.stack.clone())
                .unwrap_or_default()
                .into_iter()
                .filter(|w| !reusable.contains(w))
                .filter_map(|w| self.windows.get(&w).map(|x| (w, x.rect)))
                .filter(|(_, r)| r.overlaps(&placed))
                .collect();
            if !in_the_way.is_empty() {
                match scene.when_occupied {
                    WhenOccupied::Overlap => {}
                    WhenOccupied::Beside => {
                        let others: Vec<Rect> = self
                            .desktops
                            .get(&desktop)
                            .map(|d| d.stack.clone())
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|w| !reusable.contains(w))
                            .filter_map(|w| self.windows.get(&w).map(|x| x.rect))
                            .collect();
                        if let Some(all) = layout::bounding_box(&others) {
                            offset.x += all.right() + gap - placed.x;
                        }
                    }
                    WhenOccupied::MoveAside => {
                        for (w, r) in in_the_way {
                            self.move_window(w, Point::new(placed.right() + gap + (r.x - placed.x).max(0.0), r.y));
                        }
                    }
                    WhenOccupied::EmptyDesktop => {
                        desktop = self.empty_desktop(output);
                        offset = self.scene_offset(&scene, desktop, Some(group));
                    }
                }
            }
        }
        if self.output(output).is_some_and(|o| o.current != desktop) {
            self.switch_desktop(output, desktop);
        }

        let id = self.alloc();
        let (owner, number) = {
            let d = &self.desktops[&desktop];
            (d.owner, d.number)
        };
        self.scene_instances.push(SceneInstance {
            id,
            name: name.to_string(),
            desktop,
            offset,
            slots: vec![SlotState::default(); scene.windows.len()],
            fit_pending: false,
        });
        let mut claimed: Vec<WindowId> = Vec::new();
        for (index, slot) in scene.windows.iter().enumerate() {
            let at = SlotRef { instance: id, index };
            if scene.reuse
                && let Some(w) = self.find_reusable(name, slot, &claimed)
            {
                claimed.push(w);
                // taken from an earlier load of this scene
                if let Some(old) = self.windows[&w].scene
                    && let Some(i) = self.instance_mut(old.instance)
                {
                    i.slots[old.index].window = None;
                    i.slots[old.index].launch = None;
                }
                if self.windows[&w].home != Home::Desktop(desktop) {
                    self.transfer(w, desktop);
                }
                if let Some(size) = slot_size(slot) {
                    self.request_size(w, size, aleph_ipc::Anchor::TopLeft);
                }
                let win = self.windows.get_mut(&w).expect("found above");
                win.scene = Some(at);
                self.instance_mut(id).expect("just added").slots[index].window = Some(w);
                continue;
            }
            let Some(command) = &slot.command else { continue };
            let launch = LaunchId(self.alloc());
            let command = expand(command, vars);
            self.launches.push(PendingLaunch {
                id: launch,
                desktop: (owner, number),
                at: self.now,
                slot: Some(at),
                command: command.clone(),
            });
            self.instance_mut(id).expect("just added").slots[index].launch = Some(launch);
            self.effects.push(Effect::Spawn { command, launch });
        }
        // windows reused are placed now, in order (a window beside another follows it)
        for index in 0..scene.windows.len() {
            let Some(w) = self.instance(id).and_then(|i| i.slots[index].window) else { continue };
            let size = self.windows[&w].rect.size();
            let size = slot_size(&scene.windows[index]).unwrap_or(size);
            if let Some(origin) = self.slot_origin(id, index, Some(size)) {
                self.glide_window(w, origin);
                self.instance_mut(id).expect("exists").slots[index].placed = Some(origin);
            }
        }
        match scene.view {
            SceneViewMode::Keep => {}
            SceneViewMode::Exact { center, zoom } => {
                let center = Point::new(center[0] + offset.x, center[1] + offset.y);
                self.set_view(desktop, View::new(center, zoom), true);
            }
            SceneViewMode::Fit => {
                let all_known = declared.iter().all(Option::is_some);
                match group.filter(|_| all_known) {
                    Some(group) => self.frame(desktop, group.translate(offset)),
                    None => self.instance_mut(id).expect("exists").fit_pending = true,
                }
            }
        }
        self.drop_finished_instances();
        Ok(())
    }

    /// `scene close NAME`: closes the windows of the scene's loads.
    pub(super) fn close_scene(&mut self, name: &str) -> Result<(), String> {
        let (closing, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.scene_instances).into_iter().partition(|i| i.name == name);
        self.scene_instances = kept;
        if closing.is_empty() {
            return Err(format!("scene {name} isn't open"));
        }
        for slot in closing.iter().flat_map(|i| &i.slots) {
            if let Some(w) = slot.window {
                if let Some(win) = self.windows.get_mut(&w) {
                    win.scene = None;
                }
                self.effects.push(Effect::Close(w));
            }
            if let Some(l) = slot.launch {
                self.launches.retain(|p| p.id != l);
            }
        }
        Ok(())
    }

    /// `scene save NAME`: the subject screen's current desktop as a scene, for the
    /// compositor to write (it fills in the commands it can find).
    pub(super) fn save_scene(&mut self, name: &str, relative: bool, subject: Option<OutputId>) -> Result<(), String> {
        let output = subject.ok_or("no screen")?;
        let o = self.output(output).ok_or("no screen")?;
        let desktop = o.current;
        let connector = o.identity.connector.clone();
        let d = self.desktops.get(&desktop).ok_or("no desktop")?;
        let view = d.view;
        let origin = if relative { view.center } else { Point::default() };
        let mut windows = Vec::new();
        let mut ids = Vec::new();
        for w in d.stack.iter().filter_map(|w| self.windows.get(w)) {
            if !w.mapped || w.parent.is_some() || (w.app_id.is_empty() && w.command.is_none() && w.pid.is_none()) {
                continue;
            }
            let r = w.rect;
            windows.push(aleph_config::SavedWindow {
                app_id: w.app_id.clone(),
                command: w.command.clone(),
                rect: [r.x - origin.x, r.y - origin.y, r.w, r.h],
            });
            ids.push(w.id);
        }
        if windows.is_empty() {
            return Err("nothing to save: the desktop has no windows".into());
        }
        let scene = aleph_config::SavedScene {
            output: (!relative).then_some(connector),
            desktop: (!relative).then_some(d.number),
            relative,
            view: (!relative).then_some(([view.center.x, view.center.y], view.zoom)),
            windows,
        };
        self.effects.push(Effect::SaveScene { name: name.to_string(), scene, windows: ids });
        Ok(())
    }

    /// Opens the scenes that open by themselves, once the session can start programs;
    /// later, when their screen comes back.
    pub fn autoload_scenes(&mut self) {
        self.scenes_started = true;
        let names: Vec<String> =
            self.config.scenes.iter().filter(|(_, s)| s.autoload).map(|(n, _)| n.clone()).collect();
        for name in names {
            self.autoload(&name);
        }
    }

    pub(super) fn autoload_on(&mut self, output: OutputId) {
        if !self.scenes_started {
            return;
        }
        let Some(connector) = self.output(output).map(|o| o.identity.connector.clone()) else { return };
        let names: Vec<String> = self
            .config
            .scenes
            .iter()
            .filter(|(_, s)| s.autoload && s.output == SceneOutput::Named(connector.clone()))
            .map(|(n, _)| n.clone())
            .collect();
        for name in names {
            self.autoload(&name);
        }
    }

    fn autoload(&mut self, name: &str) {
        if self.scene_instances.iter().any(|i| i.name == name) {
            return;
        }
        let subject = self.subject_output();
        // a scene that can't open now (its screen isn't there) opens when it comes back
        let _ = self.load_scene(name, &[], subject);
    }

    /// A screen stayed unplugged past its grace period: scenes that close with it do.
    pub(super) fn scenes_output_gone(&mut self, output: OutputId) {
        let names: Vec<String> = self
            .scene_instances
            .iter()
            .filter(|i| self.desktops.get(&i.desktop).is_none_or(|d| d.owner == output))
            .filter(|i| self.config.scenes.get(&i.name).is_some_and(|s| s.when_output_gone == SceneOutputGone::Close))
            .map(|i| i.name.clone())
            .collect();
        for name in names {
            let _ = self.close_scene(&name);
        }
    }

    /// A launch's window was created: it belongs to its slot, and gets the slot's size
    /// (and its position, when already known) before its first frame.
    pub(super) fn attach_slot(&mut self, id: WindowId, at: SlotRef) {
        let Some(slot) = self.slot_spec(at) else { return };
        let focus =
            self.instance(at.instance).and_then(|i| self.config.scenes.get(&i.name)).and_then(|s| s.focus.clone());
        let size = slot_size(&slot);
        let origin = self.slot_origin(at.instance, at.index, size);
        if let Some(i) = self.instance_mut(at.instance) {
            i.slots[at.index].window = Some(id);
        }
        let Some(w) = self.windows.get_mut(&id) else { return };
        w.scene = Some(at);
        w.props.focus_on_open = focus.is_some() && focus == slot.name;
        w.props.position = None;
        if let Some(size) = size {
            w.props.size = Some(size);
            w.rect = Rect::from_origin_size(w.rect.origin(), size);
        }
        w.pending_position = origin;
    }

    /// A scene window maps at `size`: where it goes, when that depends on the window it
    /// is beside or on its own size.
    pub(super) fn scene_origin_at_map(&self, id: WindowId, size: Size) -> Option<Point> {
        let at = self.windows.get(&id)?.scene?;
        self.slot_origin(at.instance, at.index, Some(size))
    }

    /// After a scene window mapped: windows placed beside it follow it, and the view
    /// frames the scene once every window is there.
    pub(super) fn scene_window_mapped(&mut self, id: WindowId) {
        let Some(at) = self.windows.get(&id).and_then(|w| w.scene) else { return };
        let origin = self.windows[&id].rect.origin();
        if let Some(i) = self.instance_mut(at.instance) {
            i.slots[at.index].placed = Some(origin);
        }
        let Some(scene) = self.instance(at.instance).and_then(|i| self.config.scenes.get(&i.name)).cloned() else {
            return;
        };
        let name = scene.windows[at.index].name.clone();
        for (j, slot) in scene.windows.iter().enumerate() {
            if name.is_none() || slot.beside.as_ref().map(|b| &b.of) != name.as_ref() {
                continue;
            }
            let Some(state) = self.instance(at.instance).map(|i| i.slots[j].clone()) else { continue };
            let Some(w) = state.window.filter(|w| self.windows.get(w).is_some_and(|w| w.mapped)) else { continue };
            if Some(self.windows[&w].rect.origin()) != state.placed {
                continue; // moved by hand since
            }
            let size = self.windows[&w].rect.size();
            if let Some(origin) = self.slot_origin(at.instance, j, Some(size)) {
                self.move_window(w, origin);
                if let Some(i) = self.instance_mut(at.instance) {
                    i.slots[j].placed = Some(origin);
                }
            }
        }
        self.finish_fit(at.instance);
    }

    /// A scene window closed, or a launch was given up: its slot is free.
    pub(super) fn scene_window_gone(&mut self, id: WindowId) {
        for i in &mut self.scene_instances {
            for s in &mut i.slots {
                if s.window == Some(id) {
                    s.window = None;
                    s.launch = None;
                }
            }
        }
        self.drop_finished_instances();
    }

    /// Launches given up (their window never came) no longer hold a fitting view.
    pub(super) fn scene_launches_expired(&mut self) {
        let live: Vec<LaunchId> = self.launches.iter().map(|l| l.id).collect();
        let mut changed = Vec::new();
        for i in &mut self.scene_instances {
            for s in &mut i.slots {
                if s.window.is_none() && s.launch.is_some_and(|l| !live.contains(&l)) {
                    s.launch = None;
                    changed.push(i.id);
                }
            }
        }
        for id in changed {
            self.finish_fit(id);
        }
        self.drop_finished_instances();
    }

    fn finish_fit(&mut self, instance: u64) {
        let Some(i) = self.instance(instance) else { return };
        if !i.fit_pending {
            return;
        }
        let waiting = i
            .slots
            .iter()
            .any(|s| s.launch.is_some() && !s.window.is_some_and(|w| self.windows.get(&w).is_some_and(|w| w.mapped)));
        if waiting {
            return;
        }
        let rects: Vec<Rect> =
            i.slots.iter().filter_map(|s| s.window).filter_map(|w| self.windows.get(&w)).map(|w| w.rect).collect();
        let desktop = i.desktop;
        if let Some(i) = self.instance_mut(instance) {
            i.fit_pending = false;
        }
        if let Some(bbox) = layout::bounding_box(&rects) {
            self.frame(desktop, bbox);
        }
    }

    fn frame(&mut self, desktop: DesktopId, r: Rect) {
        let Some(vp) = self.desktop_viewport(desktop) else { return };
        let cfg = &self.config.view;
        let view = vp.framing(&r, cfg.overview_padding, cfg.zoom_max, cfg.zoom_min);
        self.set_view(desktop, view, true);
    }

    /// Loads with nothing left: no window and no launch on the way.
    fn drop_finished_instances(&mut self) {
        self.scene_instances.retain(|i| i.slots.iter().any(|s| s.window.is_some() || s.launch.is_some()));
    }

    fn instance(&self, id: u64) -> Option<&SceneInstance> {
        self.scene_instances.iter().find(|i| i.id == id)
    }

    fn instance_mut(&mut self, id: u64) -> Option<&mut SceneInstance> {
        self.scene_instances.iter_mut().find(|i| i.id == id)
    }

    fn slot_spec(&self, at: SlotRef) -> Option<SceneWindow> {
        let i = self.instance(at.instance)?;
        self.config.scenes.get(&i.name)?.windows.get(at.index).cloned()
    }

    /// Where a slot's window goes on the canvas, given its size (when known): `None` when
    /// it depends on something not known yet.
    fn slot_origin(&self, instance: u64, index: usize, size: Option<Size>) -> Option<Point> {
        let i = self.instance(instance)?;
        let scene = self.config.scenes.get(&i.name)?;
        let slot = scene.windows.get(index)?;
        let o = i.offset;
        if let Some(r) = slot.rect {
            return Some(Point::new(o.x + r[0], o.y + r[1]));
        }
        if let Some(a) = slot.at {
            return Some(Point::new(o.x + a[0], o.y + a[1]));
        }
        let Some(beside) = &slot.beside else { return Some(o) };
        let of = scene.windows.iter().position(|w| w.name.as_deref() == Some(beside.of.as_str()))?;
        // the other window as it is when open, otherwise as written
        let other = match i.slots[of].window.and_then(|w| self.windows.get(&w)).filter(|w| w.mapped) {
            Some(w) => w.rect,
            None => {
                let size = slot_size(&scene.windows[of])?;
                Rect::from_origin_size(self.slot_origin(instance, of, Some(size))?, size)
            }
        };
        beside_origin(&other, size, beside.side, beside.align, self.config.snap.gap)
    }

    /// The canvas point a scene's positions are relative to, on `desktop`.
    fn scene_offset(&mut self, scene: &Scene, desktop: DesktopId, group: Option<Rect>) -> Point {
        let Some(vp) = self.desktop_viewport(desktop) else { return Point::default() };
        let center = vp.usable_canvas().center();
        match scene.anchor {
            SceneAnchor::Canvas => Point::default(),
            SceneAnchor::View => center,
            SceneAnchor::Focused => self
                .focus
                .filter(|f| self.window_desktop(*f) == Some(desktop))
                .and_then(|f| self.windows.get(&f))
                .map_or(center, |w| w.rect.center()),
            SceneAnchor::Free => {
                let group = group.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
                let (spot, _) = self.spiral_spot(desktop, WindowId(u64::MAX), group.size());
                Point::new(spot.x - group.x, spot.y - group.y)
            }
        }
    }

    /// The screen's first desktop with no window (made if needed).
    fn empty_desktop(&mut self, output: OutputId) -> DesktopId {
        let n = (1..=9)
            .find(|n| self.desktop_by_key(output, *n).is_none_or(|d| self.desktops[&d].stack.is_empty()))
            .unwrap_or(9);
        self.own_desktop(output, n)
    }

    /// Open windows a scene could take for its slots.
    fn reusable_windows(&self, name: &str, scene: &Scene) -> Vec<WindowId> {
        if !scene.reuse {
            return Vec::new();
        }
        let mut claimed = Vec::new();
        for slot in &scene.windows {
            if let Some(w) = self.find_reusable(name, slot, &claimed) {
                claimed.push(w);
            }
        }
        claimed
    }

    /// An open window for `slot`: one no scene holds, or one this same scene holds
    /// (loading it again puts its windows back in place).
    fn find_reusable(&self, name: &str, slot: &SceneWindow, claimed: &[WindowId]) -> Option<WindowId> {
        let app_id = slot.app_id.as_ref()?;
        let free = |w: &Window| w.scene.is_none_or(|s| self.instance(s.instance).is_none_or(|i| i.name == name));
        self.windows
            .values()
            .filter(|w| w.mapped && w.parent.is_none() && free(w) && !claimed.contains(&w.id))
            .filter(|w| app_id.matches(&w.app_id) && slot.title.as_ref().is_none_or(|t| t.matches(&w.title)))
            .map(|w| w.id)
            .min()
    }
}

/// The slots' rectangles as written, relative to the anchor, where size and place are
/// both known.
fn declared_rects(scene: &Scene, gap: f64) -> Vec<Option<Rect>> {
    let mut out: Vec<Option<Rect>> = vec![None; scene.windows.len()];
    // `beside` may name a later window: settle in a few passes
    for _ in 0..scene.windows.len().max(1) {
        for (i, slot) in scene.windows.iter().enumerate() {
            if out[i].is_some() {
                continue;
            }
            let size = slot_size(slot);
            out[i] = match (&slot.rect, &slot.at, &slot.beside, size) {
                (Some(r), _, _, _) => Some(Rect::new(r[0], r[1], r[2], r[3])),
                (None, Some(a), _, Some(s)) => Some(Rect::from_origin_size(Point::new(a[0], a[1]), s)),
                (None, None, Some(b), Some(s)) => scene
                    .windows
                    .iter()
                    .position(|w| w.name.as_deref() == Some(b.of.as_str()))
                    .and_then(|of| out[of])
                    .and_then(|other| beside_origin(&other, Some(s), b.side, b.align, gap))
                    .map(|p| Rect::from_origin_size(p, s)),
                (None, None, None, Some(s)) => Some(Rect::from_origin_size(Point::default(), s)),
                _ => None,
            };
        }
    }
    out
}

fn slot_size(slot: &SceneWindow) -> Option<Size> {
    match (slot.rect, slot.size) {
        (Some(r), _) => Some(Size::new(r[2], r[3])),
        (None, Some(s)) => Some(Size::new(s[0], s[1])),
        _ => None,
    }
}

/// The top-left corner of a window of `size` placed on `side` of `other`, lined up by
/// `align`, with the gap between them. Needs the size only when the side or alignment
/// depends on it.
fn beside_origin(other: &Rect, size: Option<Size>, side: Side, align: Align, gap: f64) -> Option<Point> {
    let along = |start: f64, len: f64, own: Option<f64>| -> Option<f64> {
        match align {
            Align::Start => Some(start),
            Align::Center => Some(start + (len - own?) / 2.0),
            Align::End => Some(start + len - own?),
        }
    };
    let (w, h) = (size.map(|s| s.w), size.map(|s| s.h));
    Some(match side {
        Side::Right => Point::new(other.right() + gap, along(other.y, other.h, h)?),
        Side::Left => Point::new(other.x - gap - w?, along(other.y, other.h, h)?),
        Side::Below => Point::new(along(other.x, other.w, w)?, other.bottom() + gap),
        Side::Above => Point::new(along(other.x, other.w, w)?, other.y - gap - h?),
    })
}

/// `{name}` in a command becomes the value given to `scene load`.
fn expand(command: &str, vars: &[(String, String)]) -> String {
    let mut out = command.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}
