//! The window list for taskbars (wlr-foreign-toplevel-management): waybar's
//! `wlr/taskbar` lists the windows with their title, app id, screen and state, and can
//! focus, close or fullscreen them. The list is brought up to date after each frame.

use std::collections::BTreeMap;

use aleph_core::WindowId;
use smithay::output::Output;
use smithay::reexports::wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::Aleph;

const VERSION: u32 = 3;

pub struct ToplevelsState {
    #[allow(dead_code)] // holds its protocol global
    global: GlobalId,
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    toplevels: BTreeMap<WindowId, Toplevel>,
    /// The windows as listed for capture tools.
    pub listed: BTreeMap<WindowId, ForeignToplevelHandle>,
}

/// What the clients were last told about a window, and their handles for it.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    title: String,
    app_id: String,
    activated: bool,
    fullscreen: bool,
    output: Option<Output>,
}

struct Toplevel {
    shown: Shown,
    handles: Vec<ZwlrForeignToplevelHandleV1>,
}

impl ToplevelsState {
    pub fn new(dh: &DisplayHandle) -> ToplevelsState {
        let global = dh.create_global::<Aleph, ZwlrForeignToplevelManagerV1, _>(VERSION, ManagerGlobal);
        ToplevelsState { global, managers: Vec::new(), toplevels: BTreeMap::new(), listed: BTreeMap::new() }
    }
}

impl ForeignToplevelListHandler for Aleph {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list
    }
}

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct HandleData(WindowId);

impl GlobalDispatch2<ZwlrForeignToplevelManagerV1, Aleph> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut Aleph,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, Aleph>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        let windows: Vec<WindowId> = state.toplevels.toplevels.keys().copied().collect();
        for id in windows {
            let shown = state.toplevels.toplevels[&id].shown.clone();
            if let Some(handle) = new_handle(dh, client, &manager, id, &shown)
                && let Some(t) = state.toplevels.toplevels.get_mut(&id)
            {
                t.handles.push(handle);
            }
        }
        state.toplevels.managers.push(manager);
    }
}

impl Dispatch2<ZwlrForeignToplevelManagerV1, Aleph> for ManagerData {
    fn request(
        &self,
        state: &mut Aleph,
        _client: &Client,
        manager: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            state.toplevels.managers.retain(|m| m != manager);
            manager.finished();
        }
    }

    fn destroyed(&self, state: &mut Aleph, _client: ClientId, manager: &ZwlrForeignToplevelManagerV1) {
        state.toplevels.managers.retain(|m| m != manager);
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, Aleph> for HandleData {
    fn request(
        &self,
        state: &mut Aleph,
        _client: &Client,
        _handle: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request;
        let id = self.0;
        let target = aleph_ipc::Target { window: Some(id.0), ..Default::default() };
        match request {
            Request::Activate { .. } => {
                let _ = state.world.focus_window(id);
            }
            Request::Close => {
                let _ = state.world.dispatch_on(&aleph_config::Action::Close, &target);
            }
            Request::SetFullscreen { .. } => state.world.window_fullscreen_request(id, true),
            Request::UnsetFullscreen => state.world.window_fullscreen_request(id, false),
            Request::SetMaximized => {
                let _ = state.world.dispatch_on(&aleph_config::Action::Fill, &target);
            }
            // no minimizing on a canvas; the rectangle is for minimize animations
            _ => {}
        }
        state.apply_effects();
    }

    fn destroyed(&self, state: &mut Aleph, _client: ClientId, handle: &ZwlrForeignToplevelHandleV1) {
        if let Some(t) = state.toplevels.toplevels.get_mut(&self.0) {
            t.handles.retain(|h| h != handle);
        }
    }
}

/// A new handle for a window, on one client's manager, with everything about it.
fn new_handle(
    dh: &DisplayHandle,
    client: &Client,
    manager: &ZwlrForeignToplevelManagerV1,
    id: WindowId,
    shown: &Shown,
) -> Option<ZwlrForeignToplevelHandleV1> {
    let handle =
        client.create_resource::<ZwlrForeignToplevelHandleV1, _, Aleph>(dh, manager.version(), HandleData(id)).ok()?;
    manager.toplevel(&handle);
    send_changes(&handle, None, shown);
    Some(handle)
}

/// Tells a handle what changed since `old` (everything without it), then `done`.
fn send_changes(handle: &ZwlrForeignToplevelHandleV1, old: Option<&Shown>, new: &Shown) {
    let old_output = old.and_then(|o| o.output.as_ref());
    if old.is_none_or(|o| o.title != new.title) {
        handle.title(new.title.clone());
    }
    if old.is_none_or(|o| o.app_id != new.app_id) {
        handle.app_id(new.app_id.clone());
    }
    if (old.is_none() || old_output != new.output.as_ref())
        && let Some(client) = handle.client()
    {
        if let Some(o) = old_output {
            for wl in o.client_outputs(&client) {
                handle.output_leave(&wl);
            }
        }
        if let Some(o) = &new.output {
            for wl in o.client_outputs(&client) {
                handle.output_enter(&wl);
            }
        }
    }
    let mut states: Vec<u8> = Vec::new();
    if new.activated {
        states.extend((zwlr_foreign_toplevel_handle_v1::State::Activated as u32).to_ne_bytes());
    }
    if new.fullscreen {
        states.extend((zwlr_foreign_toplevel_handle_v1::State::Fullscreen as u32).to_ne_bytes());
    }
    handle.state(states);
    handle.done();
}

impl Aleph {
    /// The state for IPC clients, with what only the compositor knows: each window's
    /// identifier for capture tools.
    pub fn snapshot(&self) -> aleph_ipc::State {
        let mut state = self.world.snapshot();
        for w in &mut state.windows {
            w.identifier = self.toplevels.listed.get(&WindowId(w.id)).map(|h| h.identifier());
        }
        state
    }

    /// One window for IPC clients, with its identifier for capture tools.
    pub fn window_info(&self, id: WindowId) -> Option<aleph_ipc::WindowInfo> {
        let mut info = self.world.window_info(id)?;
        info.identifier = self.toplevels.listed.get(&id).map(|h| h.identifier());
        Some(info)
    }

    /// Brings the window list for capture tools (ext-foreign-toplevel-list) up to date.
    fn refresh_listed(&mut self) {
        let mut now: BTreeMap<WindowId, (String, String)> = BTreeMap::new();
        for w in self.world.windows().filter(|w| w.mapped) {
            now.insert(w.id, (w.title.clone(), w.app_id.clone()));
        }
        let gone: Vec<WindowId> = self.toplevels.listed.keys().filter(|id| !now.contains_key(id)).copied().collect();
        for id in gone {
            if let Some(h) = self.toplevels.listed.remove(&id) {
                self.foreign_toplevel_list.remove_toplevel(&h);
            }
            self.stop_window_captures(id);
        }
        for (id, (title, app_id)) in now {
            match self.toplevels.listed.get(&id) {
                Some(h) => {
                    let changed = h.title() != title || h.app_id() != app_id;
                    if h.title() != title {
                        h.send_title(&title);
                    }
                    if h.app_id() != app_id {
                        h.send_app_id(&app_id);
                    }
                    if changed {
                        h.send_done();
                    }
                }
                None => {
                    let h = self.foreign_toplevel_list.new_toplevel::<Aleph>(&title, &app_id);
                    h.user_data().insert_if_missing(|| id);
                    self.toplevels.listed.insert(id, h);
                }
            }
        }
    }

    /// Brings the taskbars' window lists up to date with the windows.
    pub fn refresh_toplevels(&mut self) {
        self.refresh_listed();
        let focused = self.world.focused();
        let mut now: BTreeMap<WindowId, Shown> = BTreeMap::new();
        for w in self.world.windows().filter(|w| w.mapped) {
            let output = self
                .world
                .window_output(w.id)
                .and_then(|o| self.screen(o))
                .filter(|s| s.plugged())
                .map(|s| s.output.clone());
            let fullscreen = self.world.desktops().any(|d| d.fullscreen == Some(w.id));
            now.insert(
                w.id,
                Shown {
                    title: w.title.clone(),
                    app_id: w.app_id.clone(),
                    activated: focused == Some(w.id),
                    fullscreen,
                    output,
                },
            );
        }
        // closed windows
        let gone: Vec<WindowId> = self.toplevels.toplevels.keys().filter(|id| !now.contains_key(id)).copied().collect();
        for id in gone {
            if let Some(t) = self.toplevels.toplevels.remove(&id) {
                for h in t.handles {
                    h.closed();
                }
            }
        }
        for (id, shown) in now {
            match self.toplevels.toplevels.get_mut(&id) {
                Some(t) if t.shown == shown => {}
                Some(t) => {
                    for h in &t.handles {
                        send_changes(h, Some(&t.shown), &shown);
                    }
                    t.shown = shown;
                }
                None => {
                    let mut handles = Vec::new();
                    for m in &self.toplevels.managers {
                        if let Some(client) = m.client()
                            && let Some(h) = new_handle(&self.dh, &client, m, id, &shown)
                        {
                            handles.push(h);
                        }
                    }
                    self.toplevels.toplevels.insert(id, Toplevel { shown, handles });
                }
            }
        }
    }
}
