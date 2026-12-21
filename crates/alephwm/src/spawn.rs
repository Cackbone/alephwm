//! Starting programs, and telling which windows they opened.

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use aleph_core::LaunchId;
use smithay::wayland::xdg_activation::{XdgActivationState, XdgActivationToken};

/// How long a launch is remembered for its window to show up.
const LAUNCH_MEMORY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Spawner {
    /// The X display xwayland-satellite serves, once started.
    pub x_display: Option<String>,
    /// Its process: every X11 window comes from it.
    pub x_pid: Option<u32>,
    children: Vec<Child>,
    launches: HashMap<u32, (LaunchId, Instant)>,
    tokens: HashMap<String, Instant>,
}

impl Spawner {
    /// Runs a shell command. With `launch`, windows it opens belong to that launch.
    pub fn spawn(
        &mut self,
        command: &str,
        launch: Option<LaunchId>,
        env: &[(String, String)],
        activation: &mut XdgActivationState,
    ) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command).stdin(Stdio::null()).process_group(0);
        clean_env(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        if launch.is_some() {
            let (token, _) = activation.create_external_token(None);
            let token = token.to_string();
            cmd.env("XDG_ACTIVATION_TOKEN", &token).env("DESKTOP_STARTUP_ID", &token);
            self.tokens.insert(token, Instant::now());
        }
        match cmd.spawn() {
            Ok(child) => {
                if let Some(l) = launch {
                    self.launches.insert(child.id(), (l, Instant::now()));
                }
                self.children.push(child);
            }
            Err(e) => tracing::warn!("can't run `{command}`: {e}"),
        }
    }

    /// Collects finished children and forgets old launches.
    pub fn reap(&mut self) {
        self.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        self.launches.retain(|_, (_, at)| at.elapsed() < LAUNCH_MEMORY);
        self.tokens.retain(|_, at| at.elapsed() < LAUNCH_MEMORY);
    }

    /// The launch a process belongs to: its own, or one of its parents'.
    pub fn launch_for_pid(&self, pid: u32) -> Option<LaunchId> {
        let mut p = pid;
        for _ in 0..16 {
            if let Some((l, _)) = self.launches.get(&p) {
                return Some(*l);
            }
            p = parent_pid(p)?;
            if p <= 1 {
                return None;
            }
        }
        None
    }

    pub fn is_launch_token(&self, token: &XdgActivationToken) -> bool {
        self.tokens.contains_key(token.as_str())
    }

    /// Starts xwayland-satellite on a free X display, if it is installed.
    pub fn start_xwayland(&mut self, env: &[(String, String)]) {
        if !in_path("xwayland-satellite") {
            tracing::info!("xwayland-satellite not found: no X11 apps");
            return;
        }
        let Some(n) = (1..64).find(|n| {
            !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
        }) else {
            return;
        };
        let display = format!(":{n}");
        let mut cmd = Command::new("xwayland-satellite");
        cmd.arg(&display).stdin(Stdio::null()).env_remove("DISPLAY").process_group(0);
        clean_env(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        match cmd.spawn() {
            Ok(child) => {
                self.x_pid = Some(child.id());
                self.children.push(child);
                self.x_display = Some(display);
            }
            Err(e) => tracing::warn!("xwayland-satellite: {e}"),
        }
    }

    /// Stops the children that serve the session (xwayland-satellite).
    pub fn stop(&mut self) {
        for c in &mut self.children {
            let _ = c.try_wait();
        }
    }
}

/// What the compositor inherited but its children must not.
fn clean_env(cmd: &mut Command) {
    for var in [
        "WAYLAND_SOCKET",
        "NOTIFY_SOCKET",
        "ALEPHWM_SOCKET",
        "XDG_ACTIVATION_TOKEN",
        "DESKTOP_STARTUP_ID",
        // set for the compositor's own GPU only
        "__EGL_VENDOR_LIBRARY_FILENAMES",
    ] {
        cmd.env_remove(var);
    }
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the command name may contain spaces: fields resume after the last ')'
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split(' ').nth(1)?.parse().ok()
}

fn in_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|p| p.join(program).is_file()))
}
