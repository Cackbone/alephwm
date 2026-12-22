//! Wayland protocol handlers.

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::delegate_dispatch2;
use smithay::desktop::{
    LayerSurface, PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, WindowSurfaceType,
    find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output,
};
use smithay::input::dnd::{DnDGrab, DndGrabHandler, GrabType, Source};
use smithay::input::pointer::{CursorImageStatus, Focus, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{Rectangle, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface, with_states,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::fractional_scale::{FractionalScaleHandler, with_fractional_scale};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{PointerConstraintsHandler, with_pointer_constraint};
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::wlr_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};

use crate::state::{Aleph, ClientState};

impl CompositorHandler for Aleph {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("every client has ClientState").compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.redraw = true;
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if root == *surface {
                self.toplevel_commit(surface);
            } else if let Some(win) = self.win_by_surface(&root) {
                win.window.on_commit();
            }
            if let Some(id) = self.win_by_surface(&root).map(|w| w.id) {
                self.window_committed_for_capture(id);
            }
        }
        self.popup_commit(surface);
        self.layer_commit(surface);
    }
}

impl BufferHandler for Aleph {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Aleph {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for Aleph {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.renderer().import_dmabuf(&dmabuf, None).is_ok() {
            let _ = notifier.successful::<Aleph>();
        } else {
            notifier.failed();
        }
    }
}

impl SeatHandler for Aleph {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Aleph> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, seat, client.clone());
        set_primary_focus(&self.dh, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = image;
        self.redraw = true;
    }
}

impl smithay::input::tablet::TabletSeatHandler for Aleph {
    type ToolFocus = WlSurface;
}

impl SelectionHandler for Aleph {
    type SelectionUserData = ();
}

impl DataDeviceHandler for Aleph {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DndGrabHandler for Aleph {}

impl WaylandDndGrabHandler for Aleph {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
                let pointer = seat.get_pointer().expect("the seat has a pointer");
                let Some(start) = pointer.grab_start_data() else {
                    source.cancel();
                    return;
                };
                let grab = DnDGrab::new_pointer(&self.dh, start, source, seat);
                pointer.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => source.cancel(),
        }
    }
}

impl PrimarySelectionHandler for Aleph {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl DataControlHandler for Aleph {
    fn data_control_state(&mut self) -> &mut DataControlState {
        &mut self.data_control_state
    }
}

impl OutputHandler for Aleph {}

impl XdgShellHandler for Aleph {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // server-side decorations by default: we draw the borders
        surface.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
        self.pending.push(smithay::desktop::Window::new_wayland_window(surface));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.pending.retain(|w| w.toplevel() != Some(&surface));
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            self.keep_closing_picture(id);
            self.forget_window(id);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Aleph>::from_resource(&seat) else { return };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else { return };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else { return };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial) || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: wl_seat::WlSeat, serial: Serial) {
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            self.start_client_drag(id, serial, None);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge as E;
        let edges = aleph_core::layout::Edges {
            left: matches!(edges, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edges, E::Right | E::TopRight | E::BottomRight),
            top: matches!(edges, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edges, E::Bottom | E::BottomLeft | E::BottomRight),
        };
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            self.start_client_drag(id, serial, Some(edges));
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<wl_output::WlOutput>) {
        match self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            Some(id) => {
                self.world.window_fullscreen_request(id, true);
                self.apply_effects();
            }
            None => surface.with_pending_state(|s| {
                s.states.set(xdg_toplevel::State::Fullscreen);
            }),
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        match self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            Some(id) => {
                self.world.window_fullscreen_request(id, false);
                self.apply_effects();
            }
            None => surface.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Fullscreen);
            }),
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            let target = aleph_ipc::Target { window: Some(id.0), ..Default::default() };
            let _ = self.world.dispatch_on(&aleph_config::Action::Fill, &target);
            self.apply_effects();
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            let app_id = toplevel_string(&surface, |d| d.app_id.clone());
            self.world.window_app_id_changed(id, app_id);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.win_by_surface(surface.wl_surface()).map(|w| w.id) {
            let title = toplevel_string(&surface, |d| d.title.clone());
            self.world.window_title_changed(id, title);
        }
    }
}

fn toplevel_string(
    surface: &ToplevelSurface,
    f: impl Fn(&smithay::wayland::shell::xdg::XdgToplevelSurfaceRoleAttributes) -> Option<String>,
) -> String {
    with_states(surface.wl_surface(), |states| {
        states.data_map.get::<XdgToplevelSurfaceData>().and_then(|d| f(&d.lock().unwrap())).unwrap_or_default()
    })
}

impl Aleph {
    fn popup_commit(&mut self, surface: &WlSurface) {
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(xdg)) = self.popups.find_popup(surface)
            && !xdg.is_initial_configure_sent()
        {
            let _ = xdg.send_configure();
        }
    }

    /// Keeps a popup inside the visible part of its screen.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else { return };
        let offset = get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        // a window's popup: the screen's visible area in the window's coordinates
        if let Some(win) = self.win_by_surface(&root)
            && let Some((output, rect)) = self.world.window_on_screen(win.id)
            && let Some(o) = self.world.output(output)
        {
            let zoom = self.world.visible_windows(output).iter().find(|v| v.window == win.id).map_or(1.0, |v| v.zoom);
            let size = o.size();
            let geo = win.window.geometry();
            let x = -rect.x / zoom + geo.loc.x as f64;
            let y = -rect.y / zoom + geo.loc.y as f64;
            let mut target = Rectangle::new(
                (x.round() as i32, y.round() as i32).into(),
                ((size.w / zoom).round() as i32, (size.h / zoom).round() as i32).into(),
            );
            target.loc -= offset;
            popup.with_pending_state(|s| s.geometry = s.positioner.get_unconstrained_geometry(target));
            return;
        }
        // a panel's popup
        for screen in &self.screens {
            let map = layer_map_for_output(&screen.output);
            if let Some(layer) = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                && let Some(geo) = map.layer_geometry(layer)
            {
                let size =
                    screen.output.current_mode().map(|m| m.size.to_f64().to_logical(screen.scale)).unwrap_or_default();
                let mut target = Rectangle::new((-geo.loc.x, -geo.loc.y).into(), size.to_i32_round());
                target.loc -= offset;
                popup.with_pending_state(|s| s.geometry = s.positioner.get_unconstrained_geometry(target));
                return;
            }
        }
    }

    fn layer_commit(&mut self, surface: &WlSurface) {
        let Some(output) = self
            .screens
            .iter()
            .map(|s| s.output.clone())
            .find(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some())
        else {
            return;
        };
        let initial_sent = with_states(surface, |states| {
            states.data_map.get::<LayerSurfaceData>().map(|d| d.lock().unwrap().initial_configure_sent)
        })
        .unwrap_or(true);
        {
            let mut map = layer_map_for_output(&output);
            map.arrange();
            if !initial_sent && let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
                layer.layer_surface().send_configure();
            }
        }
        self.layers_changed(&output);
        // a launcher asking for the keyboard gets it
        let layer = layer_map_for_output(&output).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).cloned();
        if let Some(layer) = layer {
            self.layer_wants_keyboard(&layer);
        }
    }

    /// The panels of a screen changed: the windows' usable area follows.
    pub fn layers_changed(&mut self, output: &Output) {
        let Some(screen) = self.screen_of_output(output) else { return };
        let id = screen.id;
        let size = (screen.layout.w, screen.layout.h);
        let zone = layer_map_for_output(output).non_exclusive_zone();
        let insets = aleph_core::Insets {
            top: zone.loc.y as f64,
            left: zone.loc.x as f64,
            bottom: (size.1 - (zone.loc.y + zone.size.h) as f64).max(0.0),
            right: (size.0 - (zone.loc.x + zone.size.w) as f64).max(0.0),
        };
        self.world.set_insets(id, insets);
        self.apply_effects();
    }

    fn layer_wants_keyboard(&mut self, layer: &LayerSurface) {
        use smithay::wayland::shell::wlr_layer::KeyboardInteractivity;
        let exclusive = layer.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive;
        let above = matches!(layer.layer(), Layer::Top | Layer::Overlay);
        let surface = layer.wl_surface().clone();
        if exclusive && above && self.layer_focus.as_ref() != Some(&surface) {
            self.layer_focus = Some(surface);
            self.update_keyboard_focus();
        }
    }
}

impl WlrLayerShellHandler for Aleph {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.world.active_output().and_then(|o| self.screen(o)).map(|s| s.output.clone()))
            .or_else(|| self.screens.iter().find(|s| s.plugged()).map(|s| s.output.clone()));
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!("layer surface: {e}");
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.screens.iter().map(|s| s.output.clone()).find_map(|o| {
            let map = layer_map_for_output(&o);
            let layer = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            drop(map);
            layer.map(|l| (o, l))
        });
        if let Some((output, layer)) = found {
            layer_map_for_output(&output).unmap_layer(&layer);
            self.layers_changed(&output);
        }
        if self.layer_focus.as_ref() == Some(surface.wl_surface()) {
            self.layer_focus = None;
            self.update_keyboard_focus();
        }
        self.redraw = true;
    }
}

impl XdgDecorationHandler for Aleph {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        // borders are ours whatever the app prefers
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn decoration_destroyed(&mut self, _toplevel: ToplevelSurface) {}
}

impl XdgActivationHandler for Aleph {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // a token made by the focused app (a link clicked in it) is honoured at once
        let Some((serial, seat)) = data.serial else { return false };
        if Seat::<Aleph>::from_resource(&seat).as_ref() != Some(&self.seat) {
            return false;
        }
        let keyboard = self.seat.get_keyboard().and_then(|k| k.last_enter());
        let pointer = self.seat.get_pointer().and_then(|p| p.last_enter());
        [keyboard, pointer].into_iter().flatten().any(|last| serial.is_no_older_than(&last))
    }

    fn request_activation(&mut self, token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        let Some(id) = self.win_by_surface(&surface).map(|w| w.id) else { return };
        if self.spawner.is_launch_token(&token) {
            // a window we launched presenting itself: it already opened where it should
            return;
        }
        let from_focused = data.serial.is_some() && data.timestamp.elapsed().as_secs() < 10;
        self.world.window_activation_request(id, from_focused);
        self.apply_effects();
    }
}

impl FractionalScaleHandler for Aleph {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let scale = self
            .win_by_surface(&root)
            .and_then(|w| self.world.window_output(w.id))
            .or(self.world.active_output())
            .and_then(|o| self.screen(o))
            .map_or(1.0, |s| s.scale);
        with_states(&surface, |states| with_fractional_scale(states, |fs| fs.set_preferred_scale(scale)));
    }
}

impl KeyboardShortcutsInhibitHandler for Aleph {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, _inhibitor: KeyboardShortcutsInhibitor) {
        // never granted: the compositor's bindings always win
    }
}

impl PointerConstraintsHandler for Aleph {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if pointer.current_focus().as_ref() == Some(surface) {
            with_pointer_constraint(surface, pointer, |c| {
                if let Some(c) = c {
                    c.activate();
                }
            });
        }
    }

    fn cursor_position_hint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
    }
}

delegate_dispatch2!(Aleph);
