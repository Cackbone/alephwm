//! Starting and stopping the session, and the work done between events.

use crate::ipc::IpcServer;
use crate::state::Aleph;

impl Aleph {
    /// IPC, X11 apps and autostart programs, once the screens exist.
    pub fn start_session(&mut self) {
        if let Err(e) = IpcServer::start(self) {
            tracing::warn!("no IPC: {e}");
        }
        let env = self.child_env();
        self.spawner.start_xwayland(&env);
        if let Some(display) = self.spawner.x_display.clone() {
            let (tx, rx) = smithay::reexports::calloop::channel::channel();
            let source = self.handle.insert_source(rx, |event, _, state: &mut Aleph| {
                if let smithay::reexports::calloop::channel::Event::Msg((window, pid)) = event {
                    let launch = state.spawner.launch_for_pid(pid);
                    state.launch_found(window, launch);
                }
            });
            if source.is_ok() {
                self.x11_pids = crate::x11::start(display, tx);
            }
        }
        let env = self.child_env();
        let config = self.config();
        let autostart = if self.world.is_nested() { &config.nested.autostart } else { &config.autostart };
        for command in autostart.clone() {
            self.spawner.spawn(&command, None, &env, &mut self.xdg_activation_state);
        }
        self.world.autoload_scenes();
        self.apply_effects();
    }

    pub fn stop_session(&mut self) {
        self.ipc = None;
        self.spawner.stop();
    }

    /// After each batch of events: time moves on, effects and events go out, and a frame
    /// is asked for if anything changed.
    pub fn idle(&mut self) {
        if std::mem::take(&mut self.frame_prepared) {
            self.lock_after_frame();
            self.update_idle_inhibit();
            self.capture_after_frame();
            self.refresh_toplevels();
            self.refresh_workspaces();
        }
        self.capture_windows();
        self.world.advance(self.start.elapsed());
        self.apply_effects();
        self.spawner.reap();
        let events = self.world.take_events();
        if !events.is_empty() {
            self.redraw = true;
            let hooks = self.config().hooks.clone();
            let env = self.child_env();
            for event in &events {
                if let Some(ipc) = &mut self.ipc {
                    ipc.broadcast(event);
                }
                let Some(kind) = event.kind() else { continue };
                for hook in hooks.iter().filter(|h| h.on == kind) {
                    let mut env = env.clone();
                    if let Ok(json) = serde_json::to_string(event) {
                        env.push(("ALEPHWM_EVENT".into(), json));
                    }
                    self.spawner.spawn(&hook.run, None, &env, &mut self.xdg_activation_state);
                }
            }
        }
        self.ipc_flush();
        self.refresh_outputs();
        self.popups.cleanup();
        if self.redraw || self.animating() {
            self.backend.request_redraw();
        }
        let _ = self.dh.flush_clients();
    }
}
