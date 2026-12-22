//! Messages exchanged over the AlephWM IPC socket, and a blocking client.
//!
//! The socket speaks one JSON object per line. A client sends a [`Request`] and reads one
//! [`Reply`]. After a [`Request::Subscribe`], the connection instead carries one
//! [`Event`] per line, starting with an [`Event::Snapshot`] of the whole state.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Version of the message format. Bumped when a change breaks existing clients.
pub const PROTOCOL_VERSION: u32 = 1;

/// Environment variable holding the socket path, set by the compositor for its children.
pub const SOCKET_ENV: &str = "ALEPHWM_SOCKET";

/// A request sent by a client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Request {
    /// Version of the compositor and of the message format.
    Version,
    /// The whole state: outputs, desktops, windows, focus, mode.
    State,
    /// The focused window, if any.
    Focused,
    /// Every binding of every mode.
    Binds,
    /// Run an action, written as in the configuration file (`"focus left"`, `"desktop 2"`).
    Action {
        action: String,
        #[serde(default)]
        target: Target,
        /// Reply only once the view animation the action started has finished.
        #[serde(default)]
        wait: bool,
    },
    /// Set the view of an output's current desktop.
    SetView {
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        center: Option<[f64; 2]>,
        #[serde(default)]
        zoom: Option<f64>,
        #[serde(default)]
        wait: bool,
    },
    /// Move a window: its top-left corner, in canvas coordinates (screen coordinates for a
    /// pinned window).
    MoveWindow {
        #[serde(default)]
        window: Option<u64>,
        x: f64,
        y: f64,
    },
    /// Resize a window, keeping `anchor` in place.
    ResizeWindow {
        #[serde(default)]
        window: Option<u64>,
        width: f64,
        height: f64,
        #[serde(default)]
        anchor: Anchor,
    },
    /// Focus a window, showing it: its screen switches to its desktop if needed.
    FocusWindow { window: u64 },
    /// Turn the connection into an event stream. An empty list means every event.
    Subscribe {
        #[serde(default)]
        events: Vec<EventKind>,
    },
    /// Testing aids.
    Debug(DebugRequest),
}

/// Requests for trying things out, mostly in a nested session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "command")]
pub enum DebugRequest {
    /// Act as if this output were unplugged.
    Unplug { output: String },
    /// Plug back an output unplugged with `unplug`.
    Plug { output: String },
    /// Move the pointer to a point of an output (its logical coordinates).
    Pointer { output: String, x: f64, y: f64 },
    /// Press and release a mouse button (`left`, `right`, `middle`) where the pointer is.
    Click {
        #[serde(default = "left")]
        button: String,
    },
    /// Press a button and keep it down (a drag starts; `pointer` moves it).
    Press {
        #[serde(default = "left")]
        button: String,
    },
    /// Release a pressed button.
    Release {
        #[serde(default = "left")]
        button: String,
    },
    /// Press keys and release them, as on a keyboard: `super+Return`, `super+shift+q`,
    /// `alt+Tab`, `Escape`. Keys are keysym names or single characters; a key needing
    /// shift on the keyboard layout gets it.
    Key { combo: String },
    /// Scroll where the pointer is, in pixels: a mouse wheel (15 per notch) or two fingers.
    Scroll {
        dx: f64,
        dy: f64,
        #[serde(default)]
        touchpad: bool,
    },
    /// A two-finger pinch on the touchpad to `scale` (above 1 spreads the fingers).
    Pinch { scale: f64 },
    /// A swipe on the touchpad with `fingers` fingers.
    Swipe {
        dx: f64,
        dy: f64,
        #[serde(default = "three")]
        fingers: u32,
    },
    /// Save what the screens show as a PNG file.
    Screenshot { path: String },
}

fn three() -> u32 {
    3
}

fn left() -> String {
    "left".into()
}

/// What an action applies to. Unset fields mean "the focused one".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// An output name, `"focused"` or `"cursor"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// A desktop number on that output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<u8>,
    /// A window id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

/// The point of a window that stays in place while it is resized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    #[default]
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    /// Fractions of the width and height where the anchor sits (0 = left/top, 1 = right/bottom).
    pub fn fractions(self) -> (f64, f64) {
        match self {
            Anchor::TopLeft => (0.0, 0.0),
            Anchor::Top => (0.5, 0.0),
            Anchor::TopRight => (1.0, 0.0),
            Anchor::Left => (0.0, 0.5),
            Anchor::Center => (0.5, 0.5),
            Anchor::Right => (1.0, 0.5),
            Anchor::BottomLeft => (0.0, 1.0),
            Anchor::Bottom => (0.5, 1.0),
            Anchor::BottomRight => (1.0, 1.0),
        }
    }

    /// Parses the kebab-case name (`"top-left"`).
    pub fn from_name(name: &str) -> Option<Anchor> {
        Some(match name {
            "top-left" => Anchor::TopLeft,
            "top" => Anchor::Top,
            "top-right" => Anchor::TopRight,
            "left" => Anchor::Left,
            "center" => Anchor::Center,
            "right" => Anchor::Right,
            "bottom-left" => Anchor::BottomLeft,
            "bottom" => Anchor::Bottom,
            "bottom-right" => Anchor::BottomRight,
            _ => return None,
        })
    }

    /// The kebab-case name.
    pub fn name(self) -> &'static str {
        match self {
            Anchor::TopLeft => "top-left",
            Anchor::Top => "top",
            Anchor::TopRight => "top-right",
            Anchor::Left => "left",
            Anchor::Center => "center",
            Anchor::Right => "right",
            Anchor::BottomLeft => "bottom-left",
            Anchor::Bottom => "bottom",
            Anchor::BottomRight => "bottom-right",
        }
    }
}

/// The answer to a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reply {
    Ok(Response),
    Error(String),
}

/// The content of a successful reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Response {
    Version {
        compositor: String,
        protocol: u32,
    },
    State(State),
    Focused(Option<WindowInfo>),
    Binds(Vec<BindInfo>),
    /// The request was applied.
    Done,
    /// The connection is now an event stream.
    Subscribed,
}

/// The whole state, as seen by clients.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub outputs: Vec<OutputInfo>,
    pub desktops: Vec<DesktopInfo>,
    pub windows: Vec<WindowInfo>,
    pub focused: Option<u64>,
    pub active_output: Option<String>,
    pub mode: String,
}

/// A screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputInfo {
    /// Connector name, such as `DP-1`.
    pub name: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Whether the screen is plugged in. An unplugged screen stays listed while its
    /// desktops wait for it.
    pub connected: bool,
    /// Position and size in the screen layout, in logical pixels.
    pub layout: [f64; 4],
    pub scale: f64,
    /// The part of the screen left for windows, after bars: x, y, width, height relative
    /// to the screen's top-left corner.
    pub usable: [f64; 4],
    /// Id of the desktop shown.
    pub current_desktop: Option<u64>,
}

/// A desktop of a screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopInfo {
    pub id: u64,
    /// The screen this desktop belongs to.
    pub output: String,
    pub number: u8,
    /// The screen showing it in its list: its own, or the one hosting it while its own
    /// is unplugged.
    pub host: String,
    /// Display name: `"2"` on its own screen, `"DP-1·2"` while hosted elsewhere.
    pub name: String,
    pub shown: bool,
    pub windows: usize,
    pub urgent: bool,
    pub view: ViewInfo,
}

/// What part of a canvas a screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewInfo {
    /// Canvas point at the centre of the screen.
    pub center: [f64; 2],
    pub zoom: f64,
}

/// A window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    /// The screen it is on (its desktop's host, or the one it is pinned to).
    pub output: Option<String>,
    /// Id of its desktop; `None` for a window pinned to a screen.
    pub desktop: Option<u64>,
    /// Top-left corner and size: canvas coordinates, or screen coordinates when pinned.
    pub rect: [f64; 4],
    pub focused: bool,
    pub urgent: bool,
    pub pinned: bool,
    pub fullscreen: bool,
    /// Visible on a screen right now.
    pub visible: bool,
    /// Where it shows right now (top-left corner and size, in the screens' layout
    /// coordinates, as screenshot tools like `slurp` use them); `None` when not visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_screen: Option<[f64; 4]>,
    /// Its `ext-foreign-toplevel-list` identifier, which capture tools take to capture just
    /// this window (`grim -T`, the screen-sharing portal's `Window: <identifier>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
}

/// A binding, for cheat sheets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BindInfo {
    pub mode: String,
    pub trigger: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Something that happened, sent to subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Event {
    /// Sent first on a new subscription.
    Snapshot(State),
    WindowOpened(WindowInfo),
    WindowClosed {
        id: u64,
    },
    /// Title, app id, geometry or state changed.
    WindowChanged(WindowInfo),
    FocusChanged {
        id: Option<u64>,
    },
    /// The desktop shown on an output changed.
    DesktopChanged {
        output: String,
        desktop: u64,
    },
    /// Desktops were created, dropped, or moved between screens.
    DesktopsChanged {
        desktops: Vec<DesktopInfo>,
    },
    /// A view started moving to a new target.
    ViewChanged {
        output: String,
        desktop: u64,
        view: ViewInfo,
    },
    /// A view reached its target.
    ViewSettled {
        output: String,
        desktop: u64,
        view: ViewInfo,
    },
    ModeChanged {
        mode: String,
    },
    OutputAdded(OutputInfo),
    OutputRemoved {
        name: String,
    },
    UrgentChanged {
        id: u64,
        urgent: bool,
    },
    ConfigReloaded {
        error: Option<String>,
    },
}

/// The kinds of [`Event`], to filter a subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    WindowOpened,
    WindowClosed,
    WindowChanged,
    FocusChanged,
    DesktopChanged,
    DesktopsChanged,
    ViewChanged,
    ViewSettled,
    ModeChanged,
    OutputAdded,
    OutputRemoved,
    UrgentChanged,
    ConfigReloaded,
}

impl Event {
    /// The kind of this event; `None` for the snapshot, which every subscriber gets.
    pub fn kind(&self) -> Option<EventKind> {
        Some(match self {
            Event::Snapshot(_) => return None,
            Event::WindowOpened(_) => EventKind::WindowOpened,
            Event::WindowClosed { .. } => EventKind::WindowClosed,
            Event::WindowChanged(_) => EventKind::WindowChanged,
            Event::FocusChanged { .. } => EventKind::FocusChanged,
            Event::DesktopChanged { .. } => EventKind::DesktopChanged,
            Event::DesktopsChanged { .. } => EventKind::DesktopsChanged,
            Event::ViewChanged { .. } => EventKind::ViewChanged,
            Event::ViewSettled { .. } => EventKind::ViewSettled,
            Event::ModeChanged { .. } => EventKind::ModeChanged,
            Event::OutputAdded(_) => EventKind::OutputAdded,
            Event::OutputRemoved { .. } => EventKind::OutputRemoved,
            Event::UrgentChanged { .. } => EventKind::UrgentChanged,
            Event::ConfigReloaded { .. } => EventKind::ConfigReloaded,
        })
    }
}

/// Errors of the client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("no AlephWM socket: ${SOCKET_ENV} and $XDG_RUNTIME_DIR are both unset")]
    NoSocket,
    #[error("cannot reach AlephWM at {path}: {source}")]
    Connect { path: PathBuf, source: std::io::Error },
    #[error("connection to AlephWM failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("unreadable message from AlephWM: {0}")]
    Json(#[from] serde_json::Error),
    #[error("AlephWM closed the connection")]
    Closed,
}

/// Where the socket of the running compositor is: `$ALEPHWM_SOCKET`, else
/// `$XDG_RUNTIME_DIR/alephwm.<WAYLAND_DISPLAY>.sock`.
pub fn socket_path() -> Result<PathBuf, ClientError> {
    if let Some(path) = std::env::var_os(SOCKET_ENV) {
        return Ok(PathBuf::from(path));
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or(ClientError::NoSocket)?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    Ok(PathBuf::from(dir).join(socket_name(&display)))
}

/// File name of the socket for a Wayland display name.
pub fn socket_name(wayland_display: &str) -> String {
    format!("alephwm.{wayland_display}.sock")
}

/// A blocking connection to the compositor.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    /// Connects to the running compositor (see [`socket_path`]).
    pub fn connect() -> Result<Client, ClientError> {
        let path = socket_path()?;
        let stream = UnixStream::connect(&path).map_err(|source| ClientError::Connect { path, source })?;
        let writer = stream.try_clone()?;
        Ok(Client { reader: BufReader::new(stream), writer })
    }

    /// Sends a request and waits for its reply.
    pub fn request(&mut self, request: &Request) -> Result<Reply, ClientError> {
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        self.read_line()
    }

    /// Subscribes to events and returns them one by one, the snapshot first.
    pub fn subscribe(
        mut self,
        events: Vec<EventKind>,
    ) -> Result<impl Iterator<Item = Result<Event, ClientError>>, ClientError> {
        match self.request(&Request::Subscribe { events })? {
            Reply::Ok(Response::Subscribed) => {}
            Reply::Error(message) => {
                return Err(ClientError::Io(std::io::Error::other(message)));
            }
            Reply::Ok(other) => {
                return Err(ClientError::Io(std::io::Error::other(format!(
                    "unexpected reply to subscribe: {other:?}"
                ))));
            }
        }
        Ok(std::iter::from_fn(move || match self.read_line::<Event>() {
            Err(ClientError::Closed) => None,
            other => Some(other),
        }))
    }

    fn read_line<T: for<'de> Deserialize<'de>>(&mut self) -> Result<T, ClientError> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(ClientError::Closed);
        }
        Ok(serde_json::from_str(&line)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_read_as_documented() {
        let request: Request =
            serde_json::from_str(r#"{"action":{"action":"focus left","target":{"output":"DP-1"}}}"#).unwrap();
        assert_eq!(
            request,
            Request::Action {
                action: "focus left".into(),
                target: Target { output: Some("DP-1".into()), ..Target::default() },
                wait: false,
            }
        );
        assert_eq!(serde_json::to_string(&Request::State).unwrap(), r#""state""#);
    }
}
