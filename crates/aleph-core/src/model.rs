//! The things the compositor keeps track of: screens, desktops, windows.

use std::time::Duration;

use aleph_config::WindowRule;
use aleph_ipc::Anchor;

use crate::geom::{Insets, Point, Rect, Size};
use crate::view::{View, ViewAnim};

macro_rules! id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);
    };
}

id!(OutputId);
id!(DesktopId);
id!(WindowId);
id!(LaunchId);

/// What identifies a screen across unplugging: its connector, and the monitor itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputIdentity {
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
}

impl OutputIdentity {
    pub fn connector(name: &str) -> OutputIdentity {
        OutputIdentity { connector: name.to_string(), ..OutputIdentity::default() }
    }

    /// Whether `other` is the same screen: same monitor when it reports a serial number,
    /// else same connector.
    pub fn same_screen(&self, other: &OutputIdentity) -> bool {
        if !self.serial.is_empty() && !other.serial.is_empty() {
            self.make == other.make && self.model == other.model && self.serial == other.serial
        } else {
            self.connector == other.connector
        }
    }

    /// Key under which views are remembered.
    pub fn key(&self) -> String {
        if self.serial.is_empty() {
            self.connector.clone()
        } else {
            format!("{} {} {}", self.make, self.model, self.serial)
        }
    }
}

/// Whether a screen is plugged in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutputStatus {
    Connected,
    /// Unplugged at `since`; within the grace period nothing changes.
    Gone {
        since: Duration,
    },
    /// Unplugged for longer than the grace period: its desktops were adopted or parked.
    Away,
}

/// A screen.
#[derive(Debug, Clone)]
pub struct Output {
    pub id: OutputId,
    pub identity: OutputIdentity,
    /// Position and logical size in the screen layout.
    pub layout: Rect,
    pub scale: f64,
    /// Space taken by bars.
    pub insets: Insets,
    pub status: OutputStatus,
    /// The desktop shown (or shown last, while unplugged).
    pub current: DesktopId,
    /// The previous desktop, by (owner, number), for "back".
    pub previous: Option<(OutputId, u8)>,
    /// Zoom of new desktops and of `zoom reset`.
    pub default_zoom: f64,
    /// Windows pinned to this screen, bottom to top.
    pub pinned: Vec<WindowId>,
}

impl Output {
    pub fn connected(&self) -> bool {
        self.status == OutputStatus::Connected
    }

    pub fn name(&self) -> &str {
        &self.identity.connector
    }

    pub fn size(&self) -> Size {
        self.layout.size()
    }
}

/// A numbered desktop of a screen: an infinite canvas with its own view.
#[derive(Debug, Clone)]
pub struct Desktop {
    pub id: DesktopId,
    /// The screen it belongs to.
    pub owner: OutputId,
    pub number: u8,
    /// The screen it is attached to: its owner, or the one hosting it while the owner is
    /// unplugged.
    pub host: OutputId,
    /// Where the view is going (or is).
    pub view: View,
    /// The move in progress towards `view`.
    pub anim: Option<ViewAnim>,
    /// The view to return to when leaving the overview.
    pub overview_return: Option<View>,
    /// After `home`: the home view shown, and the view to go back to while it's still shown.
    pub home_return: Option<(View, View)>,
    pub fullscreen: Option<WindowId>,
    /// Mapped windows, bottom to top.
    pub stack: Vec<WindowId>,
    /// Windows placed by the spiral: their grid cell and where they were put. A window
    /// moved away from that spot leaves the spiral.
    pub spiral: Vec<(WindowId, (i32, i32), Point)>,
}

/// Where a window lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    /// On a desktop's canvas; its rect is in canvas coordinates.
    Desktop(DesktopId),
    /// Pinned to a screen; its rect is in screen coordinates.
    Pinned(OutputId),
}

/// A size the compositor gave a window, with what to restore.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sizing {
    Normal,
    Fit { restore: Rect },
    Fill { restore: Rect },
}

/// Properties set by window rules.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowProps {
    pub size: Option<Size>,
    pub position: Option<Point>,
    pub output: Option<String>,
    pub desktop: Option<u8>,
    pub pinned: bool,
    pub fullscreen: bool,
    pub opacity: f64,
    pub border_width: Option<f64>,
    pub corner_radius: Option<f64>,
    pub blur: bool,
    pub skip_nav: bool,
    pub skip_taskbar: bool,
    pub hide_from_capture: bool,
    pub focus_on_open: bool,
}

impl Default for WindowProps {
    fn default() -> WindowProps {
        WindowProps {
            size: None,
            position: None,
            output: None,
            desktop: None,
            pinned: false,
            fullscreen: false,
            opacity: 1.0,
            border_width: None,
            corner_radius: None,
            blur: false,
            skip_nav: false,
            skip_taskbar: false,
            hide_from_capture: false,
            focus_on_open: true,
        }
    }
}

impl WindowProps {
    /// The properties of every matching rule, later rules overriding earlier ones.
    pub fn from_rules(rules: &[WindowRule], app_id: &str, title: &str) -> WindowProps {
        let mut p = WindowProps::default();
        for r in rules.iter().filter(|r| r.matches(app_id, title)) {
            if let Some([w, h]) = r.size {
                p.size = Some(Size::new(w, h));
            }
            if let Some([x, y]) = r.position {
                p.position = Some(Point::new(x, y));
            }
            if let Some(o) = &r.output {
                p.output = Some(o.clone());
            }
            p.desktop = r.desktop.or(p.desktop);
            p.pinned = r.pinned.unwrap_or(p.pinned);
            p.fullscreen = r.fullscreen.unwrap_or(p.fullscreen);
            p.opacity = r.opacity.unwrap_or(p.opacity);
            p.border_width = r.border_width.or(p.border_width);
            p.corner_radius = r.corner_radius.or(p.corner_radius);
            p.blur = r.blur.unwrap_or(p.blur);
            p.skip_nav = r.skip_nav.unwrap_or(p.skip_nav);
            p.skip_taskbar = r.skip_taskbar.unwrap_or(p.skip_taskbar);
            p.hide_from_capture = r.hide_from_capture.unwrap_or(p.hide_from_capture);
            p.focus_on_open = r.focus_on_open.unwrap_or(p.focus_on_open);
        }
        p
    }
}

/// A window (an xdg toplevel).
#[derive(Debug, Clone)]
pub struct Window {
    pub id: WindowId,
    pub app_id: String,
    pub title: String,
    pub pid: Option<u32>,
    /// The command it was started with, when it came from a launch.
    pub command: Option<String>,
    pub home: Home,
    /// Top-left corner and size, in its home's coordinates. Before the first map only the
    /// size may be meaningful.
    pub rect: Rect,
    pub mapped: bool,
    pub sizing: Sizing,
    /// Rect to restore when leaving fullscreen.
    pub fullscreen_restore: Option<Rect>,
    pub urgent: bool,
    pub props: WindowProps,
    pub min_size: Size,
    pub max_size: Size,
    /// The window it is a dialog of.
    pub parent: Option<WindowId>,
    /// A move asked before the window mapped, applied when it does.
    pub(crate) pending_position: Option<Point>,
    /// It opened bigger than the screen and was asked to shrink; frames still at the old
    /// size until it answers don't count.
    pub shrinking_on_open: bool,
    /// A resize in progress: this point of the window stays where it is.
    pub(crate) anchor: Option<(Anchor, Point)>,
    /// Its place in a loaded scene.
    pub(crate) scene: Option<SlotRef>,
    /// Opening or gliding to where it is: drawn somewhere else for a moment.
    pub(crate) anim: Option<WinAnim>,
}

/// A window drawn on its way to its place: from `from` (canvas coordinates), fading in
/// and growing when it opens.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WinAnim {
    pub from: Point,
    pub opening: bool,
    pub start: std::time::Duration,
    pub duration: std::time::Duration,
}

impl WinAnim {
    pub fn progress(&self, now: std::time::Duration) -> f64 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_sub(self.start).as_secs_f64() / self.duration.as_secs_f64()).clamp(0.0, 1.0)
    }

    /// Where the window is drawn at `now` (canvas coordinates), and how opaque.
    pub fn at(&self, now: std::time::Duration, rect: Rect) -> (Rect, f64) {
        let e = 1.0 - (1.0 - self.progress(now)).powi(3);
        let x = self.from.x + (rect.x - self.from.x) * e;
        let y = self.from.y + (rect.y - self.from.y) * e;
        let r = Rect::new(x, y, rect.w, rect.h);
        if !self.opening {
            return (r, 1.0);
        }
        let s = 0.9 + 0.1 * e;
        (Rect::centered(r.center(), Size::new(r.w * s, r.h * s)), e)
    }
}

/// A window's place in a loaded scene: the load, and the scene's window it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotRef {
    pub instance: u64,
    pub index: usize,
}

/// What the compositor knows about a new window, before it maps.
#[derive(Debug, Clone, Default)]
pub struct NewWindow {
    pub app_id: String,
    pub title: String,
    pub pid: Option<u32>,
    /// The `spawn` it came from, when the compositor could tell.
    pub launch: Option<LaunchId>,
    pub min_size: Size,
    /// Zero for no maximum.
    pub max_size: Size,
    pub parent: Option<WindowId>,
}

/// A `spawn` whose window hasn't appeared yet.
#[derive(Debug, Clone)]
pub(crate) struct PendingLaunch {
    pub id: LaunchId,
    pub desktop: (OutputId, u8),
    pub at: Duration,
    /// The scene window it opens, if any.
    pub slot: Option<SlotRef>,
    pub command: String,
}
