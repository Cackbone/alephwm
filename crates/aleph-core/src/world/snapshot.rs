//! The state as IPC clients see it.

use aleph_ipc::{BindInfo, DesktopInfo, OutputInfo, State, ViewInfo, WindowInfo};

use super::World;
use crate::model::*;
use crate::view::Viewport;

impl World {
    /// Everything, for `state` requests and new subscribers.
    pub fn snapshot(&self) -> State {
        State {
            outputs: self.outputs.iter().filter_map(|o| self.output_info(o.id)).collect(),
            desktops: self.desktop_infos(),
            windows: self.windows.values().filter(|w| w.mapped).filter_map(|w| self.window_info(w.id)).collect(),
            focused: self.focus.map(|w| w.0),
            active_output: self.active.and_then(|o| self.output(o)).map(|o| o.name().to_string()),
            mode: self.mode.clone(),
        }
    }

    pub fn output_info(&self, id: OutputId) -> Option<OutputInfo> {
        let o = self.output(id)?;
        let usable = Viewport::new(crate::view::View::new(Default::default(), 1.0), o.size(), o.insets).usable_screen();
        Some(OutputInfo {
            name: o.name().to_string(),
            make: o.identity.make.clone(),
            model: o.identity.model.clone(),
            serial: o.identity.serial.clone(),
            connected: o.connected(),
            layout: o.layout.to_array(),
            scale: o.scale,
            usable: usable.to_array(),
            current_desktop: o.connected().then_some(o.current.0),
        })
    }

    /// Display name of a desktop: its number on its own screen, `DP-1·2` elsewhere.
    pub fn desktop_name(&self, d: &Desktop) -> String {
        if d.host == d.owner {
            d.number.to_string()
        } else {
            let owner = self.output(d.owner).map(|o| o.name()).unwrap_or("?");
            format!("{owner}·{}", d.number)
        }
    }

    pub fn desktop_infos(&self) -> Vec<DesktopInfo> {
        let mut list: Vec<&Desktop> = self.desktops.values().collect();
        list.sort_by_key(|d| (d.host, d.owner != d.host, d.owner, d.number));
        list.into_iter()
            .map(|d| DesktopInfo {
                id: d.id.0,
                output: self.output(d.owner).map(|o| o.name().to_string()).unwrap_or_default(),
                number: d.number,
                host: self.output(d.host).map(|o| o.name().to_string()).unwrap_or_default(),
                name: self.desktop_name(d),
                shown: self.is_shown(d.id),
                windows: d.stack.len(),
                urgent: d.stack.iter().any(|w| self.windows.get(w).is_some_and(|w| w.urgent)),
                view: ViewInfo { center: [d.view.center.x, d.view.center.y], zoom: d.view.zoom },
            })
            .collect()
    }

    pub fn window_info(&self, id: WindowId) -> Option<WindowInfo> {
        let w = self.windows.get(&id)?;
        let desktop = self.window_desktop(id);
        let visible = match w.home {
            Home::Desktop(d) => self.is_shown(d),
            Home::Pinned(o) => self.output(o).is_some_and(Output::connected),
        };
        let output = self.window_output(id);
        let on_screen = output.filter(|_| visible).and_then(|o| {
            let layout = self.output(o)?.layout;
            let v = self.visible_windows(o).into_iter().find(|v| v.window == id)?;
            Some([layout.x + v.rect.x, layout.y + v.rect.y, v.rect.w, v.rect.h])
        });
        Some(WindowInfo {
            id: id.0,
            app_id: w.app_id.clone(),
            title: w.title.clone(),
            output: output.and_then(|o| self.output(o)).map(|o| o.name().to_string()),
            desktop: desktop.map(|d| d.0),
            rect: w.rect.to_array(),
            focused: self.focus == Some(id),
            urgent: w.urgent,
            pinned: matches!(w.home, Home::Pinned(_)),
            fullscreen: desktop.and_then(|d| self.desktops.get(&d)).is_some_and(|d| d.fullscreen == Some(id)),
            visible,
            on_screen,
            identifier: None,
        })
    }

    pub fn bind_infos(&self) -> Vec<BindInfo> {
        self.binds.infos()
    }
}
