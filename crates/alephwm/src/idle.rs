//! Idle (ext-idle-notify): clients like swayidle are told when nothing happened for a
//! while. Any input counts as activity. A surface with an idle inhibitor (a video
//! playing) holds idle off while it is on screen.

use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::get_parent;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};

use crate::state::Aleph;

impl IdleNotifierHandler for Aleph {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Aleph> {
        &mut self.idle_notifier_state
    }
}

impl IdleInhibitHandler for Aleph {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.push(surface);
        self.update_idle_inhibit();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.retain(|s| s != &surface);
        self.update_idle_inhibit();
    }
}

impl Aleph {
    /// The user did something: idle starts over.
    pub fn activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
    }

    /// Idle is held off while a surface with an inhibitor is on screen.
    pub fn update_idle_inhibit(&mut self) {
        self.idle_inhibitors.retain(|s| s.is_alive());
        let inhibited = self.idle_inhibitors.iter().any(|s| self.on_screen(s));
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }

    /// Whether a surface is shown: part of a window on a screen, of a panel, or of the lock
    /// screen.
    fn on_screen(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if self.world.is_locked() {
            return self.screens.iter().any(|s| crate::lock::lock_surface(&s.output).as_ref() == Some(&root));
        }
        if let Some(win) = self.win_by_surface(&root) {
            return self.world.window_on_screen(win.id).is_some();
        }
        self.screens.iter().any(|s| {
            smithay::desktop::layer_map_for_output(&s.output)
                .layer_for_surface(&root, smithay::desktop::WindowSurfaceType::TOPLEVEL)
                .is_some()
        })
    }
}
