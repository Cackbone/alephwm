//! Desktops for bars (ext-workspace): one group per screen, one workspace per desktop the
//! screen lists, named as everywhere else (`2`, or `DP-1·2` while hosted elsewhere), with
//! active and urgent states. A bar activates a desktop to show it. The lists are brought up
//! to date after each frame.

use std::collections::BTreeMap;

use aleph_core::{DesktopId, OutputId};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1, GroupCapabilities},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1, State, WorkspaceCapabilities},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::Aleph;

const VERSION: u32 = 1;

pub struct WorkspacesState {
    #[allow(dead_code)] // holds its protocol global
    global: GlobalId,
    managers: Vec<Manager>,
    /// Activations asked for, applied on the client's commit.
    pending: Vec<(ClientId, DesktopId)>,
}

impl WorkspacesState {
    pub fn new(dh: &DisplayHandle) -> WorkspacesState {
        let global = dh.create_global::<Aleph, ExtWorkspaceManagerV1, _>(VERSION, ManagerGlobal);
        WorkspacesState { global, managers: Vec::new(), pending: Vec::new() }
    }
}

/// One client's manager and what it was told.
struct Manager {
    manager: ExtWorkspaceManagerV1,
    groups: BTreeMap<OutputId, Group>,
    workspaces: BTreeMap<DesktopId, Workspace>,
}

struct Group {
    handle: ExtWorkspaceGroupHandleV1,
    entered: Vec<WlOutput>,
}

struct Workspace {
    handle: ExtWorkspaceHandleV1,
    shown: Shown,
}

#[derive(Clone, PartialEq)]
struct Shown {
    host: OutputId,
    name: String,
    position: u32,
    active: bool,
    urgent: bool,
}

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct GroupData;
pub struct WorkspaceData(DesktopId);

impl GlobalDispatch2<ExtWorkspaceManagerV1, Aleph> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut Aleph,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        data_init: &mut DataInit<'_, Aleph>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        let mut m = Manager { manager, groups: BTreeMap::new(), workspaces: BTreeMap::new() };
        let (groups, workspaces) = state.wanted_workspaces();
        if m.update(dh, &groups, &workspaces, &state.world) {
            m.manager.done();
        }
        state.workspaces.managers.push(m);
    }
}

impl Dispatch2<ExtWorkspaceManagerV1, Aleph> for ManagerData {
    fn request(
        &self,
        state: &mut Aleph,
        client: &Client,
        manager: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {
                let id = client.id();
                let (mine, rest) =
                    std::mem::take(&mut state.workspaces.pending).into_iter().partition(|(c, _)| *c == id);
                state.workspaces.pending = rest;
                for (_, desktop) in mine {
                    state.world.activate_desktop(desktop);
                }
                state.apply_effects();
            }
            ext_workspace_manager_v1::Request::Stop => {
                state.workspaces.managers.retain(|m| m.manager != *manager);
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut Aleph, _client: ClientId, manager: &ExtWorkspaceManagerV1) {
        state.workspaces.managers.retain(|m| m.manager != *manager);
    }
}

impl Dispatch2<ExtWorkspaceGroupHandleV1, Aleph> for GroupData {
    fn request(
        &self,
        _state: &mut Aleph,
        _client: &Client,
        _group: &ExtWorkspaceGroupHandleV1,
        _request: ext_workspace_group_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        // desktops are made by going to them; creating one from a bar isn't offered
    }
}

impl Dispatch2<ExtWorkspaceHandleV1, Aleph> for WorkspaceData {
    fn request(
        &self,
        state: &mut Aleph,
        client: &Client,
        _workspace: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Aleph>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = request {
            state.workspaces.pending.push((client.id(), self.0));
        }
    }
}

impl Manager {
    /// Tells this client what changed since last time. Returns whether anything was sent.
    fn update(
        &mut self,
        dh: &DisplayHandle,
        groups: &BTreeMap<OutputId, Output>,
        workspaces: &BTreeMap<DesktopId, Shown>,
        world: &aleph_core::World,
    ) -> bool {
        let Some(client) = self.manager.client() else { return false };
        let mut sent = false;
        // workspaces gone, and groups gone with what they held
        let gone: Vec<DesktopId> = self.workspaces.keys().filter(|d| !workspaces.contains_key(d)).copied().collect();
        for d in gone {
            let ws = self.workspaces.remove(&d).expect("listed");
            if let Some(g) = self.groups.get(&ws.shown.host) {
                g.handle.workspace_leave(&ws.handle);
            }
            ws.handle.removed();
            sent = true;
        }
        let gone: Vec<OutputId> = self.groups.keys().filter(|o| !groups.contains_key(o)).copied().collect();
        for o in gone {
            let g = self.groups.remove(&o).expect("listed");
            for ws in self.workspaces.values().filter(|w| w.shown.host == o) {
                g.handle.workspace_leave(&ws.handle);
            }
            g.handle.removed();
            sent = true;
        }
        // groups, and the screens the client has bound since
        for (id, output) in groups {
            if !self.groups.contains_key(id) {
                let Ok(handle) = client.create_resource::<ExtWorkspaceGroupHandleV1, _, Aleph>(
                    dh,
                    self.manager.version(),
                    GroupData,
                ) else {
                    continue;
                };
                self.manager.workspace_group(&handle);
                handle.capabilities(GroupCapabilities::empty());
                for ws in self.workspaces.values().filter(|w| w.shown.host == *id) {
                    handle.workspace_enter(&ws.handle);
                }
                self.groups.insert(*id, Group { handle, entered: Vec::new() });
                sent = true;
            }
            let group = self.groups.get_mut(id).expect("inserted above");
            group.entered.retain(|o| o.is_alive());
            for wl in output.client_outputs(&client) {
                if !group.entered.contains(&wl) {
                    group.handle.output_enter(&wl);
                    group.entered.push(wl);
                    sent = true;
                }
            }
        }
        // new and changed workspaces
        for (d, shown) in workspaces {
            match self.workspaces.get_mut(d) {
                Some(ws) if ws.shown == *shown => {}
                Some(ws) => {
                    send_changes(&ws.handle, Some(&ws.shown), shown);
                    if ws.shown.host != shown.host {
                        if let Some(g) = self.groups.get(&ws.shown.host) {
                            g.handle.workspace_leave(&ws.handle);
                        }
                        if let Some(g) = self.groups.get(&shown.host) {
                            g.handle.workspace_enter(&ws.handle);
                        }
                    }
                    ws.shown = shown.clone();
                    sent = true;
                }
                None => {
                    let Ok(handle) = client.create_resource::<ExtWorkspaceHandleV1, _, Aleph>(
                        dh,
                        self.manager.version(),
                        WorkspaceData(*d),
                    ) else {
                        continue;
                    };
                    self.manager.workspace(&handle);
                    if let Some(desktop) = world.desktop(*d) {
                        let owner = world.output(desktop.owner).map(|o| o.name()).unwrap_or("?");
                        handle.id(format!("{owner}:{}", desktop.number));
                    }
                    handle.capabilities(WorkspaceCapabilities::Activate);
                    send_changes(&handle, None, shown);
                    if let Some(g) = self.groups.get(&shown.host) {
                        g.handle.workspace_enter(&handle);
                    }
                    self.workspaces.insert(*d, Workspace { handle, shown: shown.clone() });
                    sent = true;
                }
            }
        }
        sent
    }
}

/// Tells a workspace handle what changed since `old` (everything without it).
fn send_changes(handle: &ExtWorkspaceHandleV1, old: Option<&Shown>, new: &Shown) {
    if old.is_none_or(|o| o.name != new.name) {
        handle.name(new.name.clone());
    }
    if old.is_none_or(|o| o.position != new.position) {
        handle.coordinates(new.position.to_ne_bytes().to_vec());
    }
    if old.is_none_or(|o| (o.active, o.urgent) != (new.active, new.urgent)) {
        let mut state = State::empty();
        if new.active {
            state |= State::Active;
        }
        if new.urgent {
            state |= State::Urgent;
        }
        handle.state(state);
    }
}

impl Aleph {
    /// The groups (plugged screens) and workspaces (their desktops) as they are now.
    fn wanted_workspaces(&self) -> (BTreeMap<OutputId, Output>, BTreeMap<DesktopId, Shown>) {
        let mut groups = BTreeMap::new();
        let mut workspaces = BTreeMap::new();
        for screen in self.screens.iter().filter(|s| s.plugged()) {
            groups.insert(screen.id, screen.output.clone());
            let current = self.world.output(screen.id).map(|o| o.current);
            for (i, d) in self.world.desktop_list(screen.id).into_iter().enumerate() {
                let Some(desktop) = self.world.desktop(d) else { continue };
                let urgent = desktop.stack.iter().any(|w| self.world.window(*w).is_some_and(|w| w.urgent));
                workspaces.insert(
                    d,
                    Shown {
                        host: screen.id,
                        name: self.world.desktop_name(desktop),
                        position: i as u32 + 1,
                        active: current == Some(d),
                        urgent,
                    },
                );
            }
        }
        (groups, workspaces)
    }

    /// Brings the bars' desktop lists up to date.
    pub fn refresh_workspaces(&mut self) {
        if self.workspaces.managers.is_empty() {
            return;
        }
        let (groups, workspaces) = self.wanted_workspaces();
        for m in &mut self.workspaces.managers {
            if m.update(&self.dh, &groups, &workspaces, &self.world) {
                m.manager.done();
            }
        }
    }
}
