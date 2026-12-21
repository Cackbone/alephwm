//! Screens plugged in and unplugged, and what happens to their desktops.

use std::time::Duration;

use aleph_config::WhenOutputGone;
use aleph_ipc::Event;

use super::World;
use crate::geom::{Insets, Rect};
use crate::model::*;

impl World {
    /// A screen was plugged in (or is there at start). The same screen coming back gets
    /// its id, desktops and views back.
    pub fn output_connected(&mut self, identity: OutputIdentity, layout: Rect, scale: f64) -> OutputId {
        let default_zoom = self.config.output(&identity.connector).map_or(1.0, |c| c.zoom);
        let known =
            self.outputs.iter().find(|o| !o.connected() && o.identity.same_screen(&identity)).map(|o| (o.id, o.status));
        let id = match known {
            Some((id, status)) => {
                let o = self.output_mut(id).expect("found above");
                o.identity = identity;
                o.layout = layout;
                o.scale = scale;
                o.status = OutputStatus::Connected;
                if status == OutputStatus::Away {
                    self.bring_desktops_home(id);
                }
                id
            }
            None => {
                let id = OutputId(self.alloc());
                self.outputs.push(Output {
                    id,
                    identity,
                    layout,
                    scale,
                    insets: Insets::default(),
                    status: OutputStatus::Connected,
                    current: crate::model::DesktopId(0),
                    previous: None,
                    default_zoom,
                    pinned: Vec::new(),
                });
                let first = self.own_desktop(id, 1);
                self.output_mut(id).expect("just added").current = first;
                id
            }
        };
        if self.active.is_none_or(|a| !self.output(a).is_some_and(Output::connected)) {
            self.active = Some(id);
        }
        if let Some(info) = self.output_info(id) {
            self.events.push(Event::OutputAdded(info));
        }
        self.emit_desktops_changed();
        // screens without a home for their desktops yet may adopt now
        self.expire_grace_periods();
        self.autoload_on(id);
        id
    }

    /// The screen's position, size or scale changed.
    pub fn output_changed(&mut self, id: OutputId, layout: Rect, scale: f64) {
        if let Some(o) = self.output_mut(id) {
            o.layout = layout;
            o.scale = scale;
        }
    }

    /// Bars took (or gave back) space at the screen's edges.
    pub fn set_insets(&mut self, id: OutputId, insets: Insets) {
        if let Some(o) = self.output_mut(id) {
            o.insets = insets;
        }
    }

    /// A screen was unplugged. Nothing else changes during the grace period.
    pub fn output_disconnected(&mut self, id: OutputId) {
        let now = self.now;
        let Some(o) = self.output_mut(id) else { return };
        if !o.connected() {
            return;
        }
        o.status = OutputStatus::Gone { since: now };
        let name = o.name().to_string();
        if self.active == Some(id) {
            self.active = self.nearest_connected(id);
        }
        if self.pointer.is_some_and(|(o, _)| o == id) {
            self.pointer = None;
        }
        self.events.push(Event::OutputRemoved { name });
        self.expire_grace_periods();
    }

    fn nearest_connected(&self, from: OutputId) -> Option<OutputId> {
        let c = self.output(from)?.layout.center();
        self.connected()
            .filter(|o| o.id != from)
            .min_by(|a, b| a.layout.center().distance2(c).total_cmp(&b.layout.center().distance2(c)))
            .map(|o| o.id)
    }

    /// Screens unplugged for longer than the grace period lose their desktops to another
    /// screen, or park them.
    pub(super) fn expire_grace_periods(&mut self) {
        let grace = Duration::from_secs_f64(self.config.hotplug.grace_seconds);
        let now = self.now;
        let expired: Vec<OutputId> = self
            .outputs
            .iter()
            .filter(|o| matches!(o.status, OutputStatus::Gone { since } if now.saturating_sub(since) >= grace))
            .map(|o| o.id)
            .collect();
        for id in expired {
            if self.config.hotplug.when_output_gone == WhenOutputGone::Adopt {
                let Some(host) = self.nearest_connected(id) else {
                    continue; // nothing plugged in to adopt them: wait
                };
                let moving: Vec<DesktopId> = self.desktops.values().filter(|d| d.host == id).map(|d| d.id).collect();
                for d in moving {
                    let empty = self.desktops[&d].stack.is_empty();
                    if empty && self.desktops[&d].owner == id && self.output(id).is_some_and(|o| o.current == d) {
                        continue; // the screen's last view, kept for its return
                    }
                    if empty {
                        self.drop_if_unused(d);
                    } else if let Some(desk) = self.desktops.get_mut(&d) {
                        desk.host = host;
                    }
                }
            }
            if let Some(o) = self.output_mut(id) {
                o.status = OutputStatus::Away;
            }
            self.scenes_output_gone(id);
            self.emit_desktops_changed();
            self.refocus_if_hidden();
        }
    }

    /// The screen is back: its desktops leave the screens that hosted them.
    fn bring_desktops_home(&mut self, id: OutputId) {
        let returning: Vec<DesktopId> =
            self.desktops.values().filter(|d| d.owner == id && d.host != id).map(|d| d.id).collect();
        for d in returning {
            let host = self.desktops[&d].host;
            self.desktops.get_mut(&d).expect("listed above").host = id;
            let shown_on_host = self.output(host).is_some_and(|o| o.current == d);
            if shown_on_host {
                let back = self
                    .output(host)
                    .and_then(|o| o.previous)
                    .and_then(|(owner, n)| self.desktop_by_key(owner, n))
                    .filter(|p| self.desktops.get(p).is_some_and(|p| p.host == host));
                let fallback = match back {
                    Some(p) => p,
                    None => self.own_desktop(host, 1),
                };
                if let Some(h) = self.output_mut(host) {
                    h.current = fallback;
                }
                let name = self.output(host).map(|o| o.name().to_string()).unwrap_or_default();
                self.events.push(Event::DesktopChanged { output: name, desktop: fallback.0 });
            }
        }
        let current_ok = self.output(id).and_then(|o| self.desktops.get(&o.current)).is_some_and(|d| d.host == id);
        if !current_ok {
            let first = self.own_desktop(id, 1);
            if let Some(o) = self.output_mut(id) {
                o.current = first;
            }
        }
    }
}
