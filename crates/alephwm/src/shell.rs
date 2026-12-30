//! Between Wayland windows and the World: lifecycle, configures, focus, effects.

use std::sync::Arc;

use aleph_core::{Effect, NewWindow, Size, WindowId};
use smithay::backend::renderer::element::solid::SolidColorBuffer;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::space::SpaceElement;
use smithay::input::pointer::MotionEvent;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::compositor::{send_surface_state, with_states};
use smithay::wayland::fractional_scale::with_fractional_scale;
use smithay::wayland::shell::xdg::{SurfaceCachedState, XdgToplevelSurfaceData};

use crate::state::{Aleph, Win};

impl Aleph {
    /// The launch of an X11 window is known (or the wait for it is over): it is shown,
    /// where that launch was made.
    pub fn launch_found(&mut self, id: WindowId, launch: Option<aleph_core::LaunchId>) {
        let Some(win) = self.windows.iter_mut().find(|w| w.id == id && w.awaiting_launch) else { return };
        win.awaiting_launch = false;
        if let Some(launch) = launch {
            self.world.window_launched(id, launch);
        }
        let Some(surface) = win.window.toplevel().map(|t| t.wl_surface().clone()) else { return };
        let has_buffer = with_renderer_surface_state(&surface, |s| s.buffer().is_some()).unwrap_or(false);
        if !win.mapped && has_buffer {
            win.mapped = true;
            let geo = win.window.geometry().size;
            self.world.window_mapped(id, Size::new(geo.w as f64, geo.h as f64));
        }
        self.apply_effects();
    }

    /// A commit on a toplevel's root surface.
    pub fn toplevel_commit(&mut self, surface: &WlSurface) {
        if let Some(i) = self.pending.iter().position(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface)) {
            // first commit: the World learns about the window and sizes it
            let window = self.pending.remove(i);
            let toplevel = window.toplevel().expect("wayland window").clone();
            let (app_id, title, parent) = with_states(surface, |states| {
                let d = states.data_map.get::<XdgToplevelSurfaceData>().expect("xdg toplevel").lock().unwrap();
                (d.app_id.clone().unwrap_or_default(), d.title.clone().unwrap_or_default(), d.parent.clone())
            });
            let (min, max) = with_states(surface, |states| {
                let mut cached = states.cached_state.get::<SurfaceCachedState>();
                let c = cached.current();
                (c.min_size, c.max_size)
            });
            let pid = self
                .dh
                .get_client(surface.id())
                .ok()
                .and_then(|c| c.get_credentials(&self.dh).ok())
                .map(|c| c.pid as u32);
            let launch = pid.and_then(|p| self.spawner.launch_for_pid(p));
            let parent = parent.and_then(|p| self.win_by_surface(&p).map(|w| w.id));
            let from_x11 = launch.is_none() && pid.is_some() && pid == self.spawner.x_pid;
            let query = from_x11.then(|| (app_id.clone(), title.clone()));
            let id = self.world.window_created(NewWindow {
                app_id,
                title,
                pid,
                launch,
                min_size: Size::new(min.w as f64, min.h as f64),
                max_size: Size::new(max.w as f64, max.h as f64),
                parent,
            });
            if let Some((app_id, title)) = query.clone()
                && let Some(tx) = &self.x11_pids
            {
                let _ = tx.send(crate::x11::Query { window: id, app_id, title });
                // shown without its launch if the answer is slow
                let _ = self.handle.insert_source(
                    Timer::from_duration(std::time::Duration::from_millis(250)),
                    move |_, _, state: &mut Aleph| {
                        state.launch_found(id, None);
                        TimeoutAction::Drop
                    },
                );
            }
            self.windows.push(Win {
                id,
                window,
                mapped: false,
                awaiting_launch: query.is_some() && self.x11_pids.is_some(),
                shown_on: None,
                borders: std::array::from_fn(|_| SolidColorBuffer::default()),
            });
            self.apply_effects();
            toplevel.send_configure();
            return;
        }
        let Some(win) = self.windows.iter().find(|w| w.window.toplevel().is_some_and(|t| t.wl_surface() == surface))
        else {
            return;
        };
        win.window.on_commit();
        let id = win.id;
        let has_buffer = with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false);
        let geo = win.window.geometry().size;
        let size = Size::new(geo.w as f64, geo.h as f64);
        if !win.mapped && has_buffer && !win.awaiting_launch {
            self.windows.iter_mut().find(|w| w.id == id).expect("found above").mapped = true;
            self.world.window_mapped(id, size);
            self.apply_effects();
        } else if win.mapped && !has_buffer {
            // unmapped: it starts over as a new window when it maps again
            let window = win.window.clone();
            self.forget_window(id);
            if let Some(t) = window.toplevel() {
                t.with_pending_state(|s| s.size = None);
            }
            self.pending.push(window);
        } else if win.mapped
            && let Some(w) = self.world.window(id)
            && ((w.rect.w - size.w).abs() > 0.5 || (w.rect.h - size.h).abs() > 0.5)
            && !(w.shrinking_on_open && resize_on_the_way(surface))
        {
            self.world.window_resized(id, size);
            self.apply_effects();
        }
    }

    /// The window is gone (destroyed or unmapped).
    pub fn forget_window(&mut self, id: WindowId) {
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(i);
            if let Some(o) = &win.shown_on {
                win.window.output_leave(o);
            }
        }
        if self.drag.as_ref().is_some_and(|d| d.window == Some(id)) {
            self.drag = None;
        }
        self.world.window_closed(id);
        self.apply_effects();
        self.redraw = true;
    }

    /// Carries out what the World asked for.
    pub fn apply_effects(&mut self) {
        loop {
            let effects = self.world.take_effects();
            if effects.is_empty() {
                break;
            }
            self.redraw = true;
            for effect in effects {
                match effect {
                    Effect::Configure { window, size, fullscreen } => {
                        let Some(t) = self.win(window).and_then(|w| w.window.toplevel()).cloned() else { continue };
                        t.with_pending_state(|s| {
                            s.size = size.map(|z| (z.w.round().max(1.0) as i32, z.h.round().max(1.0) as i32).into());
                            if fullscreen {
                                s.states.set(xdg_toplevel::State::Fullscreen);
                            } else {
                                s.states.unset(xdg_toplevel::State::Fullscreen);
                            }
                        });
                        if t.is_initial_configure_sent() {
                            t.send_pending_configure();
                        }
                    }
                    Effect::Close(window) => {
                        if let Some(t) = self.win(window).and_then(|w| w.window.toplevel()) {
                            t.send_close();
                        }
                    }
                    Effect::KeyboardFocus(_) => self.update_keyboard_focus(),
                    Effect::WarpPointer { output, at } => self.warp_pointer(output, at),
                    Effect::Spawn { command, launch } => {
                        let env = self.child_env();
                        self.spawner.spawn(&command, Some(launch), &env, &mut self.xdg_activation_state);
                    }
                    Effect::Quit => self.signal.stop(),
                    Effect::ReloadConfig => self.reload_config(),
                    Effect::MonitorsPower(on) => self.monitors_power(on),
                    Effect::SaveScene { name, scene, windows } => self.save_scene(&name, scene, &windows),
                }
            }
        }
    }

    /// The environment for programs started from the compositor.
    pub fn child_env(&self) -> Vec<(String, String)> {
        let mut env = vec![("WAYLAND_DISPLAY".to_string(), self.socket_name.to_string_lossy().into_owned())];
        if let Some(ipc) = &self.ipc {
            env.push((aleph_ipc::SOCKET_ENV.to_string(), ipc.path.to_string_lossy().into_owned()));
        }
        if let Some(display) = &self.spawner.x_display {
            env.push(("DISPLAY".to_string(), display.clone()));
        }
        if let Some(path) = path_with_own_dir() {
            env.push(("PATH".to_string(), path));
        }
        env
    }

    /// Gives the keyboard to the panel holding it, or the World's focused window.
    pub fn update_keyboard_focus(&mut self) {
        if let Some(l) = &self.layer_focus
            && !l.is_alive()
        {
            self.layer_focus = None;
        }
        let focused = self.world.focused();
        let target = if self.world.is_locked() {
            self.lock_focus()
        } else {
            self.layer_focus.clone().or_else(|| {
                focused.and_then(|id| self.win(id)).and_then(|w| w.window.toplevel()).map(|t| t.wl_surface().clone())
            })
        };
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        if keyboard.current_focus() != target && !keyboard.is_grabbed() {
            keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
        for win in &self.windows {
            if win.window.set_activated(Some(win.id) == focused)
                && let Some(t) = win.window.toplevel()
                && t.is_initial_configure_sent()
            {
                t.send_pending_configure();
            }
        }
        self.redraw = true;
    }

    /// Moves the pointer to a screen point, as the World asked.
    pub fn warp_pointer(&mut self, output: aleph_core::OutputId, at: aleph_core::Point) {
        let Some(location) = self.to_global(output, at) else { return };
        let under = self.surface_under(output, at).map(|u| (u.surface, u.origin));
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let time = smithay::backend::input::InputTime::now();
        pointer.motion(self, under, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
        pointer.frame(self);
        let place = self.screen(output).map(|s| (s.region.loc, s.draw));
        if let Some((origin, scale)) = place {
            self.backend.warp_host_cursor(origin, scale, at);
        }
    }

    /// Writes `scenes/NAME.toml` next to the configuration (the previous one is kept as
    /// `NAME.toml.old`), then reloads so the scene can be loaded at once.
    fn save_scene(&mut self, name: &str, mut scene: aleph_config::SavedScene, windows: &[WindowId]) {
        for (saved, id) in scene.windows.iter_mut().zip(windows) {
            if saved.command.is_none()
                && let Some(pid) = self.world.window(*id).and_then(|w| w.pid)
                && Some(pid) != self.spawner.x_pid
            {
                saved.command = command_line(pid);
            }
        }
        // a window with neither can't be found nor started again
        scene.windows.retain(|w| w.command.is_some() || !w.app_id.is_empty());
        let dir = self.config_path.parent().unwrap_or(std::path::Path::new(".")).join("scenes");
        let path = dir.join(format!("{name}.toml"));
        let written = std::fs::create_dir_all(&dir).and_then(|()| {
            let text = match std::fs::read_to_string(&path) {
                Ok(old) => {
                    std::fs::rename(&path, path.with_extension("toml.old"))?;
                    scene.to_toml_over(&old)
                }
                Err(_) => scene.to_toml(),
            };
            std::fs::write(&path, text)
        });
        match written {
            Ok(()) => {
                tracing::info!(path = %path.display(), "scene saved");
                self.reload_config();
            }
            Err(e) => tracing::warn!(path = %path.display(), "scene not saved: {e}"),
        }
    }

    /// Hands a changed layout or key repeat to the keyboard (apps get them at once).
    fn reconfigure_keyboard(&mut self, old: &aleph_config::Keyboard) {
        let kb = self.config().input.keyboard.clone();
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        if (kb.repeat_rate, kb.repeat_delay) != (old.repeat_rate, old.repeat_delay) {
            keyboard.change_repeat_info(kb.repeat_rate as i32, kb.repeat_delay as i32);
        }
        if (&kb.layout, &kb.variant, &kb.model, &kb.options) != (&old.layout, &old.variant, &old.model, &old.options) {
            let xkb = smithay::input::keyboard::XkbConfig {
                rules: "",
                model: &kb.model,
                layout: &kb.layout,
                variant: &kb.variant,
                options: if kb.options.is_empty() { None } else { Some(kb.options.clone()) },
            };
            if let Err(e) = keyboard.set_xkb_config(self, xkb) {
                tracing::warn!("keyboard layout not changed: {e:?}");
            }
        }
    }

    pub fn reload_config(&mut self) {
        match aleph_config::Config::load(&self.config_path) {
            Ok(config) => {
                let old = self.config().input.keyboard.clone();
                self.world.set_config(Arc::new(config));
                self.apply_screen_settings();
                self.reconfigure_devices();
                self.reconfigure_keyboard(&old);
                self.world_event(aleph_ipc::Event::ConfigReloaded { error: None });
                tracing::info!("configuration reloaded");
            }
            Err(e) => {
                tracing::warn!("configuration not reloaded: {e}");
                self.world_event(aleph_ipc::Event::ConfigReloaded { error: Some(e.to_string()) });
            }
        }
        self.apply_effects();
    }

    fn world_event(&mut self, event: aleph_ipc::Event) {
        if let Some(ipc) = &mut self.ipc {
            ipc.broadcast(&event);
        }
    }

    /// Tells surfaces which screen shows them, at which scale.
    pub fn refresh_outputs(&mut self) {
        for i in 0..self.windows.len() {
            let id = self.windows[i].id;
            let now = self
                .world
                .window_on_screen(id)
                .and_then(|(o, _)| self.screen(o))
                .filter(|s| s.plugged())
                .map(|s| (s.output.clone(), s.scale));
            let win = &mut self.windows[i];
            let before = win.shown_on.clone();
            match (&before, &now) {
                (Some(b), Some((n, _))) if b == n => continue,
                (None, None) => continue,
                _ => {}
            }
            if let Some(b) = &before {
                win.window.output_leave(b);
            }
            win.shown_on = now.as_ref().map(|(o, _)| o.clone());
            if let Some((o, scale)) = now {
                let size = win.window.geometry().size;
                win.window.output_enter(&o, smithay::utils::Rectangle::from_size(size));
                let int_scale = scale.ceil() as i32;
                win.window.with_surfaces(|surface, states| {
                    with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
                    send_surface_state(surface, states, int_scale, smithay::utils::Transform::Normal);
                });
            }
        }
    }
}

/// Whether the client still has a configure with a size to acknowledge: until then its
/// frames are at the size it had. A window asked to shrink as it opens keeps the size it
/// was asked for meanwhile, so windows opening just after are placed around that one.
fn resize_on_the_way(surface: &WlSurface) -> bool {
    smithay::wayland::compositor::with_states(surface, |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .and_then(|d| d.lock().ok().map(|d| d.pending_configures().iter().any(|c| c.state.size.is_some())))
            .unwrap_or(false)
    })
}

/// A process's command line, quoted for `sh -c`.
fn command_line(pid: u32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let words: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|w| !w.is_empty())
        .map(|w| {
            let w = String::from_utf8_lossy(w);
            let plain = w.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
            if plain { w.into_owned() } else { format!("'{}'", w.replace('\'', "'\\''")) }
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// `PATH` for programs started here, with this executable's directory at the end when no
/// `alephwm` is found on it: `alephwm msg` then works in scripts and bindings even when
/// running from a build directory, and an installed copy still comes first.
fn path_with_own_dir() -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|d| d.join("alephwm").is_file()) {
        return None;
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let joined = std::env::join_paths(std::env::split_paths(&path).chain([dir])).ok()?;
    Some(joined.to_string_lossy().into_owned())
}
