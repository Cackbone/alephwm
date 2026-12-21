//! Actions: what a binding, an IPC request or a hook asks the compositor to do.
//!
//! An action is written as words, the same way everywhere: `focus left`, `desktop 2`,
//! `resize +40 0`, `spawn kitty --class yazi yazi`.

use std::fmt;
use std::str::FromStr;

use aleph_ipc::Anchor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A direction on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn name(self) -> &'static str {
        match self {
            Direction::Left => "left",
            Direction::Right => "right",
            Direction::Up => "up",
            Direction::Down => "down",
        }
    }

    fn parse(word: &str) -> Option<Direction> {
        Some(match word {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return None,
        })
    }

    /// Unit vector on screen (Y grows downwards).
    pub fn vector(self) -> (f64, f64) {
        match self {
            Direction::Left => (-1.0, 0.0),
            Direction::Right => (1.0, 0.0),
            Direction::Up => (0.0, -1.0),
            Direction::Down => (0.0, 1.0),
        }
    }
}

/// A screen, by direction from the active one or by connector name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputRef {
    Dir(Direction),
    Name(String),
}

impl fmt::Display for OutputRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OutputRef::Dir(d) => f.write_str(d.name()),
            OutputRef::Name(n) => f.write_str(n),
        }
    }
}

/// Which desktop to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopRef {
    /// Desktop number 1–9 of the screen. Asking for the current one goes back to the
    /// previous one.
    Number(u8),
    /// The previous desktop of the screen.
    Back,
    /// The next or previous desktop in the screen's list (its own and hosted ones).
    Next,
    Prev,
}

/// A zoom request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    In,
    Out,
    /// Back to the screen's default zoom.
    Reset,
    /// A given zoom level.
    To(f64),
}

/// Everything a binding can do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Do nothing (also used to remove a default binding).
    None,
    /// Run a shell command.
    Spawn(String),
    Close,
    Quit,
    ReloadConfig,
    /// Turn the screens off until the next input (for an idle daemon), or back on.
    PowerOffMonitors,
    PowerOnMonitors,
    /// Focus the nearest window in a direction; at the edge, carry on to the next screen.
    Focus(Direction),
    /// Focus the previously focused window. From a binding with modifiers, pressing it
    /// again while they are held goes further back (`back`: the other way), and letting
    /// go of them settles on the window reached.
    FocusLast {
        back: bool,
    },
    /// Move the focus to another screen.
    FocusOutput(OutputRef),
    /// Move the focused window by some logical pixels on screen (default: the nudge step).
    Move(Direction, Option<f64>),
    /// Change the focused window's size by a delta, keeping an anchor in place.
    Resize {
        dw: f64,
        dh: f64,
        anchor: Anchor,
    },
    /// Set the focused window's size, keeping an anchor in place.
    SetSize {
        w: f64,
        h: f64,
        anchor: Anchor,
    },
    /// Toggle: the window fills the usable area at zoom 1.
    Fit,
    /// Toggle: the window grows into the free space around it.
    Fill,
    Fullscreen,
    /// Toggle: the window is pinned to the screen and shown on every desktop.
    Pin,
    /// Centre the view on the focused window.
    Center,
    Desktop(DesktopRef),
    SendToDesktop(u8),
    SendToOutput(OutputRef),
    /// Toggle: frame every window of the desktop.
    Overview,
    /// Show the canvas origin; again, back to where the view was.
    Home,
    Zoom(Zoom),
    /// Pan the view by some logical pixels on screen (default: the pan step).
    Pan(Direction, Option<f64>),
    /// Enter a binding mode (`default` leaves).
    Mode(String),
    /// Open or close a scene.
    Scene(SceneCommand),
}

/// `scene load NAME [variable=value …]`, `scene close NAME` and
/// `scene save NAME [relative]`.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneCommand {
    Load {
        name: String,
        vars: Vec<(String, String)>,
    },
    Close {
        name: String,
    },
    /// Writes the focused screen's current desktop as a scene: exactly there, or
    /// (`relative`) around the view, for wherever it is loaded.
    Save {
        name: String,
        relative: bool,
    },
}

/// An action that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ActionError(String);

fn err<T>(message: impl Into<String>) -> Result<T, ActionError> {
    Err(ActionError(message.into()))
}

fn number(word: &str, what: &str) -> Result<f64, ActionError> {
    match word.parse::<f64>() {
        Ok(n) if n.is_finite() => Ok(n),
        _ => err(format!("{what}: `{word}` is not a number")),
    }
}

fn desktop_number(word: &str) -> Result<u8, ActionError> {
    match word.parse::<u8>() {
        Ok(n @ 1..=9) => Ok(n),
        _ => err(format!("desktop numbers go from 1 to 9, not `{word}`")),
    }
}

fn direction(word: Option<&str>, action: &str) -> Result<Direction, ActionError> {
    match word {
        Some(w) => {
            Direction::parse(w).map_or_else(|| err(format!("{action}: `{w}` is not left, right, up or down")), Ok)
        }
        None => err(format!("{action} needs a direction: left, right, up or down")),
    }
}

fn anchor(word: Option<&str>) -> Result<Anchor, ActionError> {
    match word {
        None => Ok(Anchor::TopLeft),
        Some(w) => Anchor::from_name(w)
            .map_or_else(|| err(format!("`{w}` is not an anchor (top-left, top, …, bottom-right)")), Ok),
    }
}

impl Action {
    /// Whether holding the key repeats the action when the binding doesn't say.
    pub fn repeats_by_default(&self) -> bool {
        matches!(
            self,
            Action::Focus(_)
                | Action::Move(..)
                | Action::Resize { .. }
                | Action::Zoom(Zoom::In | Zoom::Out)
                | Action::Pan(..)
                | Action::Desktop(DesktopRef::Next | DesktopRef::Prev)
        )
    }
}

impl FromStr for Action {
    type Err = ActionError;

    fn from_str(text: &str) -> Result<Action, ActionError> {
        let text = text.trim();
        let (verb, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let words: Vec<&str> = rest.split_whitespace().collect();
        let no_args = |a: Action| {
            if words.is_empty() { Ok(a) } else { err(format!("`{verb}` takes no argument")) }
        };
        match verb {
            "none" => no_args(Action::None),
            "spawn" if rest.is_empty() => err("spawn needs a command"),
            "spawn" => Ok(Action::Spawn(rest.to_string())),
            "close" => no_args(Action::Close),
            "quit" => no_args(Action::Quit),
            "reload-config" => no_args(Action::ReloadConfig),
            "power-off-monitors" => no_args(Action::PowerOffMonitors),
            "power-on-monitors" => no_args(Action::PowerOnMonitors),
            "focus-last" => match words.as_slice() {
                [] | ["next"] => Ok(Action::FocusLast { back: false }),
                ["prev"] => Ok(Action::FocusLast { back: true }),
                _ => err("focus-last takes nothing, `next` or `prev`"),
            },
            "fit" => no_args(Action::Fit),
            "fill" => no_args(Action::Fill),
            "fullscreen" => no_args(Action::Fullscreen),
            "pin" => no_args(Action::Pin),
            "center" => no_args(Action::Center),
            "overview" => no_args(Action::Overview),
            "home" => no_args(Action::Home),
            "focus" if words.len() == 1 => Ok(Action::Focus(direction(words.first().copied(), verb)?)),
            "focus" => err("focus needs one direction: left, right, up or down"),
            "focus-output" | "send-to-output" => {
                let target = match words.as_slice() {
                    [w] => Direction::parse(w).map_or(OutputRef::Name(w.to_string()), OutputRef::Dir),
                    _ => return err(format!("{verb} needs a direction or an output name")),
                };
                Ok(if verb == "focus-output" { Action::FocusOutput(target) } else { Action::SendToOutput(target) })
            }
            "move" | "pan" => {
                let dir = direction(words.first().copied(), verb)?;
                let step = match words.get(1) {
                    Some(w) => Some(number(w, verb)?),
                    None => None,
                };
                if words.len() > 2 {
                    return err(format!("{verb} takes a direction and an optional step"));
                }
                Ok(if verb == "move" { Action::Move(dir, step) } else { Action::Pan(dir, step) })
            }
            "resize" | "set-size" => {
                if !(2..=3).contains(&words.len()) {
                    return err(format!("{verb} takes a width, a height and an optional anchor"));
                }
                let a = number(words[0], verb)?;
                let b = number(words[1], verb)?;
                let anchor = anchor(words.get(2).copied())?;
                if verb == "resize" {
                    Ok(Action::Resize { dw: a, dh: b, anchor })
                } else if a <= 0.0 || b <= 0.0 {
                    err("set-size needs a positive width and height")
                } else {
                    Ok(Action::SetSize { w: a, h: b, anchor })
                }
            }
            "desktop" => match words.as_slice() {
                ["back"] => Ok(Action::Desktop(DesktopRef::Back)),
                ["next"] => Ok(Action::Desktop(DesktopRef::Next)),
                ["prev"] => Ok(Action::Desktop(DesktopRef::Prev)),
                [n] => Ok(Action::Desktop(DesktopRef::Number(desktop_number(n)?))),
                _ => err("desktop takes a number 1–9, back, next or prev"),
            },
            "send-to-desktop" => match words.as_slice() {
                [n] => Ok(Action::SendToDesktop(desktop_number(n)?)),
                _ => err("send-to-desktop takes a number 1–9"),
            },
            "zoom" => match words.as_slice() {
                ["in"] => Ok(Action::Zoom(Zoom::In)),
                ["out"] => Ok(Action::Zoom(Zoom::Out)),
                ["reset"] => Ok(Action::Zoom(Zoom::Reset)),
                [z] => {
                    let z = number(z, "zoom")?;
                    if z > 0.0 { Ok(Action::Zoom(Zoom::To(z))) } else { err("zoom must be positive") }
                }
                _ => err("zoom takes in, out, reset or a level"),
            },
            "mode" => match words.as_slice() {
                [name] => Ok(Action::Mode(name.to_string())),
                _ => err("mode takes a mode name"),
            },
            "scene" => match words.as_slice() {
                ["load", name, vars @ ..] => {
                    let vars = vars
                        .iter()
                        .map(|v| match v.split_once('=') {
                            Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
                            _ => err(format!("scene load: `{v}` isn't variable=value")),
                        })
                        .collect::<Result<_, _>>()?;
                    Ok(Action::Scene(SceneCommand::Load { name: name.to_string(), vars }))
                }
                ["close", name] => Ok(Action::Scene(SceneCommand::Close { name: name.to_string() })),
                ["save", name, rest @ ..] => {
                    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                        return err(format!("scene save: `{name}` must be letters, digits, - and _"));
                    }
                    let relative = match rest {
                        [] => false,
                        ["relative"] => true,
                        _ => return err("scene save takes `NAME [relative]`"),
                    };
                    Ok(Action::Scene(SceneCommand::Save { name: name.to_string(), relative }))
                }
                _ => err("scene takes `load NAME [variable=value …]`, `close NAME` or `save NAME [relative]`"),
            },
            "" => err("empty action"),
            other => err(format!("unknown action `{other}`")),
        }
    }
}

fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::None => f.write_str("none"),
            Action::Spawn(cmd) => write!(f, "spawn {cmd}"),
            Action::Close => f.write_str("close"),
            Action::Quit => f.write_str("quit"),
            Action::ReloadConfig => f.write_str("reload-config"),
            Action::PowerOffMonitors => f.write_str("power-off-monitors"),
            Action::PowerOnMonitors => f.write_str("power-on-monitors"),
            Action::Focus(d) => write!(f, "focus {}", d.name()),
            Action::FocusLast { back: false } => f.write_str("focus-last"),
            Action::FocusLast { back: true } => f.write_str("focus-last prev"),
            Action::FocusOutput(o) => write!(f, "focus-output {o}"),
            Action::Move(d, None) => write!(f, "move {}", d.name()),
            Action::Move(d, Some(s)) => write!(f, "move {} {}", d.name(), fmt_num(*s)),
            Action::Resize { dw, dh, anchor } => {
                write!(f, "resize {} {}", fmt_num(*dw), fmt_num(*dh))?;
                if *anchor != Anchor::TopLeft {
                    write!(f, " {}", anchor.name())?;
                }
                Ok(())
            }
            Action::SetSize { w, h, anchor } => {
                write!(f, "set-size {} {}", fmt_num(*w), fmt_num(*h))?;
                if *anchor != Anchor::TopLeft {
                    write!(f, " {}", anchor.name())?;
                }
                Ok(())
            }
            Action::Fit => f.write_str("fit"),
            Action::Fill => f.write_str("fill"),
            Action::Fullscreen => f.write_str("fullscreen"),
            Action::Pin => f.write_str("pin"),
            Action::Center => f.write_str("center"),
            Action::Desktop(DesktopRef::Number(n)) => write!(f, "desktop {n}"),
            Action::Desktop(DesktopRef::Back) => f.write_str("desktop back"),
            Action::Desktop(DesktopRef::Next) => f.write_str("desktop next"),
            Action::Desktop(DesktopRef::Prev) => f.write_str("desktop prev"),
            Action::SendToDesktop(n) => write!(f, "send-to-desktop {n}"),
            Action::SendToOutput(o) => write!(f, "send-to-output {o}"),
            Action::Overview => f.write_str("overview"),
            Action::Home => f.write_str("home"),
            Action::Zoom(Zoom::In) => f.write_str("zoom in"),
            Action::Zoom(Zoom::Out) => f.write_str("zoom out"),
            Action::Zoom(Zoom::Reset) => f.write_str("zoom reset"),
            Action::Zoom(Zoom::To(z)) => write!(f, "zoom {}", fmt_num(*z)),
            Action::Pan(d, None) => write!(f, "pan {}", d.name()),
            Action::Pan(d, Some(s)) => write!(f, "pan {} {}", d.name(), fmt_num(*s)),
            Action::Mode(m) => write!(f, "mode {m}"),
            Action::Scene(SceneCommand::Load { name, vars }) => {
                write!(f, "scene load {name}")?;
                for (k, v) in vars {
                    write!(f, " {k}={v}")?;
                }
                Ok(())
            }
            Action::Scene(SceneCommand::Close { name }) => write!(f, "scene close {name}"),
            Action::Scene(SceneCommand::Save { name, relative }) => {
                write!(f, "scene save {name}{}", if *relative { " relative" } else { "" })
            }
        }
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Action, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_read_back_as_written() {
        for text in [
            "focus left",
            "desktop 2",
            "desktop back",
            "send-to-desktop 5",
            "send-to-output DP-1",
            "resize -40 0",
            "resize 10 10 bottom-right",
            "zoom 0.5",
            "pan up 300",
            "mode resize",
            "spawn grim -g \"$(slurp -d)\" - | wl-copy",
        ] {
            let action: Action = text.parse().unwrap();
            assert_eq!(action.to_string(), text);
        }
    }

    #[test]
    fn bad_actions_say_why() {
        assert_eq!("desktop 12".parse::<Action>().unwrap_err().to_string(), "desktop numbers go from 1 to 9, not `12`");
        assert_eq!(
            "focus sideways".parse::<Action>().unwrap_err().to_string(),
            "focus: `sideways` is not left, right, up or down"
        );
        assert!("jump".parse::<Action>().is_err());
    }
}
