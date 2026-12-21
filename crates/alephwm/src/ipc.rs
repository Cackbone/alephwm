//! The IPC socket: JSON requests and replies, one per line, and event streams.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use aleph_config::Action;
use aleph_core::{Point, Size, WindowId};
use aleph_ipc::{DebugRequest, Event, EventKind, PROTOCOL_VERSION, Reply, Request, Response};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

use crate::state::Aleph;

/// A client sending more than this without reading is dropped.
const MAX_PENDING: usize = 4 << 20;

pub struct IpcServer {
    pub path: PathBuf,
    clients: Vec<IpcClient>,
    next: u64,
}

struct IpcClient {
    id: u64,
    stream: UnixStream,
    token: Option<RegistrationToken>,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    /// Event kinds it subscribed to (empty: all); `None` while not subscribed.
    subscribed: Option<Vec<EventKind>>,
    /// Replies held until the views stop moving.
    waiting: Vec<Reply>,
    dead: bool,
}

impl IpcServer {
    pub fn start(state: &mut Aleph) -> anyhow::Result<()> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path = dir.join(aleph_ipc::socket_name(&state.socket_name.to_string_lossy()));
        // sockets left by sessions that ended without cleaning up (killed) answer no one
        for stale in
            crate::msg::sockets_in(&dir).into_iter().filter(|p| std::os::unix::net::UnixStream::connect(p).is_err())
        {
            let _ = std::fs::remove_file(stale);
        }
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        state
            .handle
            .insert_source(Generic::new(listener, Interest::READ, Mode::Level), |_, listener, state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.ipc_accept(stream),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) => {
                            tracing::warn!("ipc accept: {e}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| anyhow::anyhow!("ipc socket: {e}"))?;
        state.ipc = Some(IpcServer { path, clients: Vec::new(), next: 1 });
        Ok(())
    }

    /// Queues an event for the subscribers that want it.
    pub fn broadcast(&mut self, event: &Event) {
        let kind = event.kind();
        let Ok(mut line) = serde_json::to_string(event) else { return };
        line.push('\n');
        for c in &mut self.clients {
            if let Some(kinds) = &c.subscribed
                && (kinds.is_empty() || kind.is_some_and(|k| kinds.contains(&k)))
            {
                c.outbuf.extend_from_slice(line.as_bytes());
            }
        }
    }

    /// Writes what can be written; returns the clients to drop.
    fn flush(&mut self, views_still: bool) -> Vec<RegistrationToken> {
        for c in &mut self.clients {
            if views_still {
                for reply in c.waiting.drain(..) {
                    if let Ok(mut line) = serde_json::to_string(&reply) {
                        line.push('\n');
                        c.outbuf.extend_from_slice(line.as_bytes());
                    }
                }
            }
            while !c.outbuf.is_empty() {
                match c.stream.write(&c.outbuf) {
                    Ok(0) => {
                        c.dead = true;
                        break;
                    }
                    Ok(n) => {
                        c.outbuf.drain(..n);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        c.dead = true;
                        break;
                    }
                }
            }
            if c.outbuf.len() > MAX_PENDING {
                c.dead = true;
            }
        }
        let mut gone = Vec::new();
        self.clients.retain(|c| {
            if c.dead {
                gone.extend(c.token);
            }
            !c.dead
        });
        gone
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Aleph {
    fn ipc_accept(&mut self, stream: UnixStream) {
        let Some(ipc) = &mut self.ipc else { return };
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let id = ipc.next;
        ipc.next += 1;
        let Ok(watch) = stream.try_clone() else { return };
        let token = self
            .handle
            .insert_source(Generic::new(watch, Interest::READ, Mode::Level), move |_, _, state| {
                state.ipc_readable(id);
                Ok(PostAction::Continue)
            })
            .ok();
        ipc.clients.push(IpcClient {
            id,
            stream,
            token,
            inbuf: Vec::new(),
            outbuf: Vec::new(),
            subscribed: None,
            waiting: Vec::new(),
            dead: false,
        });
    }

    fn ipc_readable(&mut self, id: u64) {
        let mut lines = Vec::new();
        {
            let Some(c) = self.ipc.as_mut().and_then(|i| i.clients.iter_mut().find(|c| c.id == id)) else { return };
            let mut buf = [0u8; 4096];
            loop {
                match c.stream.read(&mut buf) {
                    Ok(0) => {
                        c.dead = true;
                        break;
                    }
                    Ok(n) => c.inbuf.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        c.dead = true;
                        break;
                    }
                }
            }
            while let Some(pos) = c.inbuf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = c.inbuf.drain(..=pos).collect();
                lines.push(line);
            }
        }
        for line in lines {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let (reply, wait) = match serde_json::from_str::<Request>(text) {
                Ok(request) => match self.ipc_request(id, request) {
                    Some(r) => r,
                    None => continue,
                },
                Err(e) => (Reply::Error(format!("bad request: {e}")), false),
            };
            let Some(c) = self.ipc.as_mut().and_then(|i| i.clients.iter_mut().find(|c| c.id == id)) else { return };
            if wait && self.world.is_animating() {
                c.waiting.push(reply);
            } else if let Ok(mut out) = serde_json::to_string(&reply) {
                out.push('\n');
                c.outbuf.extend_from_slice(out.as_bytes());
            }
        }
        self.ipc_flush();
    }

    /// Answers a request; the flag asks to hold the reply until the views stop moving.
    /// `None`: already answered.
    fn ipc_request(&mut self, client: u64, request: Request) -> Option<(Reply, bool)> {
        let done = |r: Result<(), String>| match r {
            Ok(()) => Reply::Ok(Response::Done),
            Err(e) => Reply::Error(e),
        };
        let focused_or = |w: Option<u64>, world: &aleph_core::World| {
            w.map(WindowId).or(world.focused()).ok_or_else(|| "no focused window".to_string())
        };
        let (reply, wait) = match request {
            Request::Version => (
                Reply::Ok(Response::Version {
                    compositor: env!("CARGO_PKG_VERSION").to_string(),
                    protocol: PROTOCOL_VERSION,
                }),
                false,
            ),
            Request::State => (Reply::Ok(Response::State(self.world.snapshot())), false),
            Request::Focused => {
                let info = self.world.focused().and_then(|id| self.world.window_info(id));
                (Reply::Ok(Response::Focused(info)), false)
            }
            Request::Binds => (Reply::Ok(Response::Binds(self.world.bind_infos())), false),
            Request::Action { action, target, wait } => {
                let r = action
                    .parse::<Action>()
                    .map_err(|e| e.to_string())
                    .and_then(|a| self.world.dispatch_on(&a, &target));
                (done(r), wait)
            }
            Request::SetView { output, center, zoom, wait } => {
                let o = match output.as_deref() {
                    None | Some("focused") => self.world.active_output().ok_or("no screen".to_string()),
                    Some(name) => self.world.output_by_name(name).map(|o| o.id).ok_or(format!("no output {name}")),
                };
                let r = o.and_then(|o| {
                    self.world.set_output_view(o, center.map(|c| Point::new(c[0], c[1])), zoom).map(|_| ())
                });
                (done(r), wait)
            }
            Request::MoveWindow { window, x, y } => {
                let r = focused_or(window, &self.world).map(|id| self.world.move_window(id, Point::new(x, y)));
                (done(r), false)
            }
            Request::ResizeWindow { window, width, height, anchor } => {
                let r = focused_or(window, &self.world)
                    .map(|id| self.world.resize_window(id, Size::new(width, height), anchor));
                (done(r), false)
            }
            Request::FocusWindow { window } => (done(self.world.focus_window(WindowId(window))), false),
            Request::Subscribe { events } => {
                let snapshot = Event::Snapshot(self.world.snapshot());
                if let Some(c) = self.ipc.as_mut().and_then(|i| i.clients.iter_mut().find(|c| c.id == client)) {
                    c.subscribed = Some(events);
                    if let Ok(mut reply) = serde_json::to_string(&Reply::Ok(Response::Subscribed)) {
                        reply.push('\n');
                        c.outbuf.extend_from_slice(reply.as_bytes());
                    }
                    if let Ok(mut line) = serde_json::to_string(&snapshot) {
                        line.push('\n');
                        c.outbuf.extend_from_slice(line.as_bytes());
                    }
                }
                // answered above, before the snapshot
                return None;
            }
            Request::Debug(DebugRequest::Unplug { output }) => (done(self.unplug(&output)), false),
            Request::Debug(DebugRequest::Plug { output }) => (done(self.plug(&output)), false),
            Request::Debug(DebugRequest::Pointer { output, x, y }) => {
                let r = match self.world.output_by_name(&output).map(|o| o.id) {
                    Some(o) => {
                        self.pointer_moved_to(o, Point::new(x, y), smithay::backend::input::InputTime::now());
                        Ok(())
                    }
                    None => Err(format!("no output {output}")),
                };
                (done(r), false)
            }
            Request::Debug(DebugRequest::Click { button }) => (done(self.debug_click(&button)), false),
            Request::Debug(DebugRequest::Press { button }) => (done(self.debug_button(&button, true)), false),
            Request::Debug(DebugRequest::Release { button }) => (done(self.debug_button(&button, false)), false),
            Request::Debug(DebugRequest::Key { combo }) => (done(self.debug_key(&combo)), false),
            Request::Debug(DebugRequest::Scroll { dx, dy, touchpad }) => {
                self.debug_scroll(dx, dy, touchpad);
                (done(Ok(())), false)
            }
            Request::Debug(DebugRequest::Pinch { scale }) => {
                self.gesture_begin(aleph_config::MouseInput::Pinch, 2);
                self.gesture_update(Some(scale), 0.0, 0.0);
                self.gesture_end();
                self.apply_effects();
                (done(Ok(())), false)
            }
            Request::Debug(DebugRequest::Swipe { dx, dy, fingers }) => {
                self.gesture_begin(aleph_config::MouseInput::Swipe, fingers);
                self.gesture_update(None, dx, dy);
                self.gesture_end();
                self.apply_effects();
                (done(Ok(())), false)
            }
            Request::Debug(DebugRequest::Screenshot { path }) => {
                (done(self.screenshot(std::path::Path::new(&path))), false)
            }
        };
        self.apply_effects();
        Some((reply, wait))
    }

    pub fn ipc_flush(&mut self) {
        let still = !self.world.is_animating();
        let Some(ipc) = &mut self.ipc else { return };
        for token in ipc.flush(still) {
            self.handle.remove(token);
        }
    }
}
