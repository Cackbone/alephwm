//! `alephwm msg`: talking to the running compositor.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use aleph_ipc::{Anchor, DebugRequest, EventKind, Reply, Request, Response, Target};
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Msg {
    /// Versions of the compositor and of the message format.
    Version,
    /// The whole state, as JSON.
    State,
    /// The focused window, as JSON.
    Focused,
    /// Every binding of every mode.
    Binds,
    /// Run an action, written as in the configuration (`focus left`, `desktop 2`).
    Action {
        #[arg(required = true, num_args = 1..)]
        action: Vec<String>,
        /// An output name, `focused` or `cursor`.
        #[arg(long)]
        output: Option<String>,
        /// A desktop number on that output (shown first).
        #[arg(long)]
        desktop: Option<u8>,
        /// A window id.
        #[arg(long)]
        window: Option<u64>,
        /// Return once the view stops moving.
        #[arg(long)]
        wait: bool,
    },
    /// Set the view of an output's current desktop.
    View {
        #[arg(long)]
        output: Option<String>,
        /// Canvas point at the centre, as `x,y`.
        #[arg(long, value_parser = parse_pair)]
        center: Option<[f64; 2]>,
        #[arg(long)]
        zoom: Option<f64>,
        #[arg(long)]
        wait: bool,
    },
    /// Move a window's top-left corner (canvas coordinates).
    MoveWindow {
        x: f64,
        y: f64,
        #[arg(long)]
        window: Option<u64>,
    },
    /// Resize a window, keeping an anchor in place.
    ResizeWindow {
        width: f64,
        height: f64,
        #[arg(long)]
        window: Option<u64>,
        /// top-left, top, top-right, left, center, right, bottom-left, bottom, bottom-right
        #[arg(long, default_value = "top-left", value_parser = parse_anchor)]
        anchor: Anchor,
    },
    /// Focus a window, showing it.
    FocusWindow { window: u64 },
    /// Print events as they happen, one JSON object per line.
    Subscribe {
        /// Event kinds (window-opened, focus-changed, ...); none means all.
        events: Vec<String>,
    },
    /// Testing aids.
    #[command(subcommand)]
    Debug(Debug),
}

#[derive(Subcommand)]
pub enum Debug {
    /// Act as if an output were unplugged.
    Unplug { output: String },
    /// Plug back an output.
    Plug { output: String },
    /// Move the pointer to a point of an output.
    Pointer { output: String, x: f64, y: f64 },
    /// Click where the pointer is.
    Click {
        #[arg(default_value = "left")]
        button: String,
    },
    /// Press a button and keep it down (then `pointer` drags).
    Press {
        #[arg(default_value = "left")]
        button: String,
    },
    /// Release a pressed button.
    Release {
        #[arg(default_value = "left")]
        button: String,
    },
    /// Press and release keys: `super+Return`, `super+shift+q`, `Escape`.
    Key { combo: String },
    /// Scroll where the pointer is: a mouse wheel (15 per notch), or two fingers.
    Scroll {
        #[arg(allow_hyphen_values = true)]
        dx: f64,
        #[arg(allow_hyphen_values = true)]
        dy: f64,
        #[arg(long)]
        touchpad: bool,
    },
    /// Pinch on the touchpad to a scale (above 1 spreads the fingers).
    Pinch { scale: f64 },
    /// Swipe on the touchpad.
    Swipe {
        #[arg(allow_hyphen_values = true)]
        dx: f64,
        #[arg(allow_hyphen_values = true)]
        dy: f64,
        #[arg(long, default_value_t = 3)]
        fingers: u32,
    },
    /// Save what the screens show as a PNG file.
    Screenshot { path: PathBuf },
}

fn parse_pair(s: &str) -> Result<[f64; 2], String> {
    let (x, y) = s.split_once(',').ok_or("expected x,y")?;
    Ok([x.trim().parse().map_err(|_| "bad x")?, y.trim().parse().map_err(|_| "bad y")?])
}

fn parse_anchor(s: &str) -> Result<Anchor, String> {
    Anchor::from_name(s).ok_or_else(|| format!("unknown anchor {s}"))
}

pub fn run(msg: Msg) -> anyhow::Result<()> {
    let request = match msg {
        Msg::Version => Request::Version,
        Msg::State => Request::State,
        Msg::Focused => Request::Focused,
        Msg::Binds => Request::Binds,
        Msg::Action { action, output, desktop, window, wait } => {
            Request::Action { action: action.join(" "), target: Target { output, desktop, window }, wait }
        }
        Msg::View { output, center, zoom, wait } => Request::SetView { output, center, zoom, wait },
        Msg::MoveWindow { x, y, window } => Request::MoveWindow { window, x, y },
        Msg::ResizeWindow { width, height, window, anchor } => Request::ResizeWindow { window, width, height, anchor },
        Msg::FocusWindow { window } => Request::FocusWindow { window },
        Msg::Subscribe { events } => {
            let events = events
                .iter()
                .map(|e| serde_json::from_value::<EventKind>(serde_json::Value::String(e.clone())))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| anyhow::anyhow!("unknown event kind: {e}"))?;
            Request::Subscribe { events }
        }
        Msg::Debug(Debug::Unplug { output }) => Request::Debug(DebugRequest::Unplug { output }),
        Msg::Debug(Debug::Plug { output }) => Request::Debug(DebugRequest::Plug { output }),
        Msg::Debug(Debug::Pointer { output, x, y }) => Request::Debug(DebugRequest::Pointer { output, x, y }),
        Msg::Debug(Debug::Click { button }) => Request::Debug(DebugRequest::Click { button }),
        Msg::Debug(Debug::Press { button }) => Request::Debug(DebugRequest::Press { button }),
        Msg::Debug(Debug::Release { button }) => Request::Debug(DebugRequest::Release { button }),
        Msg::Debug(Debug::Key { combo }) => Request::Debug(DebugRequest::Key { combo }),
        Msg::Debug(Debug::Scroll { dx, dy, touchpad }) => Request::Debug(DebugRequest::Scroll { dx, dy, touchpad }),
        Msg::Debug(Debug::Pinch { scale }) => Request::Debug(DebugRequest::Pinch { scale }),
        Msg::Debug(Debug::Swipe { dx, dy, fingers }) => Request::Debug(DebugRequest::Swipe { dx, dy, fingers }),
        Msg::Debug(Debug::Screenshot { path }) => {
            let path = std::path::absolute(path)?;
            Request::Debug(DebugRequest::Screenshot { path: path.to_string_lossy().into_owned() })
        }
    };
    let subscribe = matches!(request, Request::Subscribe { .. });
    let mut stream = UnixStream::connect(find_socket()?)?;
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let mut reader = BufReader::new(stream);
    let mut answer = String::new();
    reader.read_line(&mut answer)?;
    let reply: Reply = serde_json::from_str(&answer)?;
    match reply {
        Reply::Error(e) => anyhow::bail!("{e}"),
        Reply::Ok(Response::Done) => {}
        Reply::Ok(Response::Subscribed) => {}
        Reply::Ok(Response::Version { compositor, protocol }) => println!("alephwm {compositor}, protocol {protocol}"),
        Reply::Ok(Response::Binds(binds)) => {
            for b in binds {
                let mode = if b.mode == "default" { String::new() } else { format!("[{}] ", b.mode) };
                println!("{mode}{:<28} {}", b.trigger, b.action);
            }
        }
        Reply::Ok(other) => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    if subscribe {
        let mut out = std::io::stdout().lock();
        for line in reader.lines() {
            writeln!(out, "{}", line?)?;
            out.flush()?;
        }
    }
    Ok(())
}

/// `$ALEPHWM_SOCKET`, the socket of this Wayland display, or the only one running.
/// The AlephWM IPC sockets in a directory, live or not.
pub fn sockets_in(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("alephwm.") && n.ends_with(".sock"))
        })
        .collect()
}

fn find_socket() -> anyhow::Result<PathBuf> {
    if let Ok(path) = aleph_ipc::socket_path()
        && path.exists()
    {
        return Ok(path);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    // a socket nobody answers on was left by a session that was killed
    let found: Vec<PathBuf> =
        sockets_in(&dir).into_iter().filter(|p| std::os::unix::net::UnixStream::connect(p).is_ok()).collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => anyhow::bail!("AlephWM doesn't seem to be running (no socket in {})", dir.display()),
        _ => anyhow::bail!("several AlephWM sessions are running: set ALEPHWM_SOCKET"),
    }
}
