//! Which process an X11 window comes from. xwayland-satellite presents every X11 window
//! as its own, so the launch a window belongs to is found from the `_NET_WM_PID` the app
//! sets on the X side. The X server is asked on a thread: the compositor never waits on it.

use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Duration;

use aleph_core::WindowId;
use smithay::reexports::calloop::channel;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

/// A window that came from xwayland-satellite, to find on the X side.
pub struct Query {
    pub window: WindowId,
    pub app_id: String,
    pub title: String,
}

struct Atoms {
    client_list: u32,
    wm_pid: u32,
    wm_name: u32,
    utf8: u32,
}

type Error = Box<dyn std::error::Error>;

/// Starts the thread for X `display`; each answer is a window and its app's process id.
pub fn start(display: String, answers: channel::Sender<(WindowId, u32)>) -> Option<mpsc::Sender<Query>> {
    let (tx, rx) = mpsc::channel::<Query>();
    let thread = std::thread::Builder::new().name("x11-pids".into()).spawn(move || {
        let mut conn: Option<(RustConnection, Window, Atoms)> = None;
        // X windows already matched to a Wayland window
        let mut taken = HashSet::new();
        while let Ok(q) = rx.recv() {
            // the app may still be setting its properties: a few tries
            for _ in 0..10 {
                if conn.is_none() {
                    conn = connect(&display).ok();
                }
                let Some((c, root, atoms)) = &conn else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                match find(c, *root, atoms, &q, &taken) {
                    Ok(Some((xid, pid))) => {
                        taken.insert(xid);
                        let _ = answers.send((q.window, pid));
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(30)),
                    Err(e) => {
                        tracing::debug!("X11 lookup: {e}");
                        conn = None;
                    }
                }
            }
        }
    });
    thread.ok().map(|_| tx)
}

fn connect(display: &str) -> Result<(RustConnection, Window, Atoms), Error> {
    let (c, screen) = RustConnection::connect(Some(display))?;
    let root = c.setup().roots[screen].root;
    let atom = |name: &str| -> Result<u32, Error> { Ok(c.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let atoms = Atoms {
        client_list: atom("_NET_CLIENT_LIST")?,
        wm_pid: atom("_NET_WM_PID")?,
        wm_name: atom("_NET_WM_NAME")?,
        utf8: atom("UTF8_STRING")?,
    };
    Ok((c, root, atoms))
}

/// The newest X window with the query's class, and the same title if several have it.
fn find(
    c: &RustConnection,
    root: Window,
    atoms: &Atoms,
    q: &Query,
    taken: &HashSet<Window>,
) -> Result<Option<(Window, u32)>, Error> {
    let listed = c.get_property(false, root, atoms.client_list, AtomEnum::WINDOW, 0, 4096)?.reply()?;
    let mut windows: Vec<Window> = listed.value32().map(|v| v.collect()).unwrap_or_default();
    if windows.is_empty() {
        windows = c.query_tree(root)?.reply()?.children;
    }
    let mut first = None;
    for &w in windows.iter().rev().filter(|w| !taken.contains(w)) {
        let class = c.get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)?.reply()?;
        let same_class =
            class.value.split(|b| *b == 0).any(|part| !part.is_empty() && String::from_utf8_lossy(part) == q.app_id);
        if !same_class {
            continue;
        }
        let pid = c.get_property(false, w, atoms.wm_pid, AtomEnum::CARDINAL, 0, 1)?.reply()?;
        let Some(pid) = pid.value32().and_then(|mut v| v.next()) else { continue };
        let name = c.get_property(false, w, atoms.wm_name, atoms.utf8, 0, 4096)?.reply()?;
        if String::from_utf8_lossy(&name.value) == q.title {
            return Ok(Some((w, pid)));
        }
        first.get_or_insert((w, pid));
    }
    Ok(first)
}
