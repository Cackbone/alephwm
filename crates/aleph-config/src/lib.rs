//! The AlephWM configuration file: `~/.config/alephwm/config.toml`.
//!
//! Every option has a default, so an empty file is a working configuration. Values are
//! checked while the file is read, so an error names the file, line and column.

mod action;
mod bind;
mod defaults;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

pub use action::{Action, ActionError, DesktopRef, Direction, OutputRef, SceneCommand, Zoom};
pub use bind::{
    ComboError, KeyCombo, ModKey, Mods, MouseCombo, MouseContext, MouseInput, keysym_from_name, keysym_name,
};

/// The name of the mode active when no other is.
pub const DEFAULT_MODE: &str = "default";

/// The whole configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The key written `mod` in bindings.
    pub mod_key: ModKey,
    /// Shell commands run once at start.
    pub autostart: Vec<String>,
    /// Other files merged into this one: paths, or folders whose `.toml` files are all
    /// read. Relative paths start from this file's folder.
    pub include: Vec<String>,
    /// Start from the built-in bindings (yours replace or remove them one by one).
    pub default_bindings: bool,
    pub input: Input,
    pub focus: Focus,
    pub windows: Windows,
    pub snap: Snap,
    pub view: ViewConfig,
    pub hotplug: Hotplug,
    pub decorations: Decorations,
    #[serde(rename = "output")]
    pub outputs: Vec<OutputConfig>,
    pub nested: Nested,
    /// Key bindings of the default mode.
    pub bindings: BTreeMap<KeyCombo, Bind>,
    /// Other binding modes, by name.
    #[serde(rename = "mode")]
    pub modes: BTreeMap<String, BTreeMap<KeyCombo, Bind>>,
    /// Mouse and touchpad bindings. Besides actions, `move`, `resize` and `pan` start a drag
    /// (or follow a scroll or swipe), and `zoom` follows the wheel or a pinch.
    pub buttons: BTreeMap<MouseCombo, MouseAction>,
    #[serde(rename = "window_rule")]
    pub window_rules: Vec<WindowRule>,
    #[serde(rename = "layer_rule")]
    pub layer_rules: Vec<LayerRule>,
    #[serde(rename = "scene")]
    pub scenes: BTreeMap<String, Scene>,
    #[serde(rename = "hook")]
    pub hooks: Vec<Hook>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            mod_key: ModKey::Super,
            autostart: Vec::new(),
            include: Vec::new(),
            default_bindings: true,
            input: Input::default(),
            focus: Focus::default(),
            windows: Windows::default(),
            snap: Snap::default(),
            view: ViewConfig::default(),
            hotplug: Hotplug::default(),
            decorations: Decorations::default(),
            outputs: Vec::new(),
            nested: Nested::default(),
            bindings: BTreeMap::new(),
            modes: BTreeMap::new(),
            buttons: BTreeMap::new(),
            window_rules: Vec::new(),
            layer_rules: Vec::new(),
            scenes: BTreeMap::new(),
            hooks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Input {
    pub keyboard: Keyboard,
    pub trackpad: Pointing,
    pub mouse: Pointing,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Keyboard {
    pub layout: String,
    pub variant: String,
    pub model: String,
    pub options: String,
    pub num_lock: bool,
    /// Repeats per second.
    pub repeat_rate: u32,
    /// Milliseconds before a held key repeats.
    pub repeat_delay: u32,
}

impl Default for Keyboard {
    fn default() -> Keyboard {
        Keyboard {
            layout: String::new(),
            variant: String::new(),
            model: String::new(),
            options: String::new(),
            num_lock: false,
            repeat_rate: 25,
            repeat_delay: 600,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccelProfile {
    Flat,
    Adaptive,
}

/// Settings of a trackpad or mouse. Unset values keep the device's own defaults.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Pointing {
    pub tap_to_click: Option<bool>,
    pub natural_scroll: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub accel_profile: Option<AccelProfile>,
    /// From -1 to 1.
    pub accel_speed: Option<f64>,
}

/// Where the view goes when the focus moves to another window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FocusView {
    /// Centre the window in the usable area.
    Center,
    /// The smallest pan that shows the whole window.
    Minimal,
    /// Don't move.
    None,
}

/// What gets the focus after the focused window closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnClose {
    /// The window nearest to it on the same desktop.
    Nearest,
    /// The most recently focused window on the same desktop.
    Previous,
    /// Nothing.
    None,
}

/// What happens when an app asks for attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnActivation {
    /// Mark the window urgent.
    Urgent,
    /// Focus it.
    Focus,
}

/// Which windows Alt-Tab goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    All,
    Output,
    Desktop,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Focus {
    /// The window under the pointer gets the focus when the pointer moves.
    pub follows_mouse: bool,
    /// After the focus moves by keyboard, the pointer moves onto the focused window.
    pub warp_cursor: bool,
    pub view: FocusView,
    pub on_close: OnClose,
    pub on_activation: OnActivation,
    pub alt_tab: Scope,
    /// Raise windows focused by hovering (clicks and keyboard always raise).
    pub raise_on_hover: bool,
}

impl Default for Focus {
    fn default() -> Focus {
        Focus {
            follows_mouse: true,
            warp_cursor: true,
            view: FocusView::Center,
            on_close: OnClose::Previous,
            on_activation: OnActivation::Urgent,
            alt_tab: Scope::All,
            raise_on_hover: false,
        }
    }
}

/// Where a new window opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Placement {
    /// A square spiral on a grid from the centre of the canvas: right, down, left twice,
    /// up twice, right three times, … Windows in a column or row line up; windows keep
    /// their size. A free spot left by a closed window is reused when the new one fits.
    /// Dialogs open over the window they belong to.
    Spiral,
    /// Beside the focused window when it is in view, without overlapping others.
    NearFocus,
    /// In the middle of the view.
    Center,
    /// Under the pointer.
    Cursor,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Windows {
    pub placement: Placement,
    /// Screen pixels moved by `move <direction>`.
    pub nudge: f64,
    /// Smallest window size the compositor asks for.
    pub min_size: f64,
}

impl Default for Windows {
    fn default() -> Windows {
        Windows { placement: Placement::Spiral, nudge: 20.0, min_size: 120.0 }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Snap {
    pub enabled: bool,
    /// Space kept between snapped windows, and around placed ones.
    pub gap: f64,
    /// How close (screen pixels) an edge must come to snap.
    pub distance: f64,
}

impl Default for Snap {
    fn default() -> Snap {
        Snap { enabled: true, gap: 14.0, distance: 16.0 }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ViewConfig {
    /// Duration of view moves; 0 jumps.
    pub animation_ms: u32,
    /// Factor applied by `zoom in` / `zoom out`.
    pub zoom_step: f64,
    /// The furthest out zooming goes, whatever is on the desktop.
    pub zoom_min: f64,
    /// The furthest in: at 1, windows are never drawn larger than their real size.
    pub zoom_max: f64,
    /// Zooming out stops once every window of the desktop fits on the screen (though
    /// always allowing down to 50%).
    pub zoom_out_to_fit: bool,
    /// Screen pixels left around the windows framed by `overview`.
    pub overview_padding: f64,
    /// Screen pixels kept around a window the view moves to show.
    pub margin: f64,
    /// Screen pixels moved by `pan <direction>`.
    pub pan_step: f64,
}

impl Default for ViewConfig {
    fn default() -> ViewConfig {
        ViewConfig {
            animation_ms: 200,
            zoom_step: 1.25,
            zoom_min: 0.05,
            zoom_max: 1.0,
            zoom_out_to_fit: true,
            overview_padding: 160.0,
            margin: 24.0,
            pan_step: 200.0,
        }
    }
}

/// What happens to an unplugged screen's desktops once the grace period is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WhenOutputGone {
    /// They join the nearest remaining screen and go home when their screen returns.
    Adopt,
    /// They stay hidden until their screen returns.
    Park,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Hotplug {
    /// Seconds an unplugged screen may come back without anything changing.
    pub grace_seconds: f64,
    pub when_output_gone: WhenOutputGone,
}

impl Default for Hotplug {
    fn default() -> Hotplug {
        Hotplug { grace_seconds: 3.0, when_output_gone: WhenOutputGone::Adopt }
    }
}

/// A colour written `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(text: &str) -> Result<Color, String> {
        let hex = text.strip_prefix('#').ok_or_else(|| format!("`{text}`: colours are written #rrggbb"))?;
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16);
        let bad = || format!("`{text}` is not a #rrggbb or #rrggbbaa colour");
        if !hex.is_ascii() || !(hex.len() == 6 || hex.len() == 8) {
            return Err(bad());
        }
        let (r, g, b) = (byte(0).map_err(|_| bad())?, byte(2).map_err(|_| bad())?, byte(4).map_err(|_| bad())?);
        let a = if hex.len() == 8 { byte(6).map_err(|_| bad())? } else { 255 };
        Ok(Color { a: a as f32 / 255.0, ..Color::rgb(r, g, b) })
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Color, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Decorations {
    pub border_width: f64,
    pub border_color: Color,
    pub border_color_focused: Color,
    pub border_color_urgent: Color,
    pub corner_radius: f64,
}

impl Default for Decorations {
    fn default() -> Decorations {
        Decorations {
            border_width: 2.0,
            border_color: Color::rgb(0x44, 0x44, 0x55),
            border_color_focused: Color::rgb(0x88, 0xaa, 0xff),
            border_color_urgent: Color::rgb(0xff, 0x55, 0x55),
            corner_radius: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Transform {
    #[serde(rename = "normal")]
    Normal,
    #[serde(rename = "90")]
    R90,
    #[serde(rename = "180")]
    R180,
    #[serde(rename = "270")]
    R270,
    #[serde(rename = "flipped")]
    Flipped,
    #[serde(rename = "flipped-90")]
    Flipped90,
    #[serde(rename = "flipped-180")]
    Flipped180,
    #[serde(rename = "flipped-270")]
    Flipped270,
}

/// Settings of one screen, matched by connector name.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    pub name: String,
    /// `2560x1440` or `2560x1440@59.95`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Top-left corner in the screen layout, logical pixels.
    #[serde(default)]
    pub position: Option<[i32; 2]>,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub transform: Option<Transform>,
    /// Zoom of new desktops on this screen, and of `zoom reset`.
    #[serde(default = "one")]
    pub zoom: f64,
}

fn one() -> f64 {
    1.0
}

/// Settings used when AlephWM runs as a window inside another session.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Nested {
    /// `mod` while nested: the host session keeps its own Super shortcuts.
    pub mod_key: ModKey,
    /// Screens shown side by side in the window.
    #[serde(rename = "output")]
    pub outputs: Vec<NestedOutput>,
    /// Open the window fullscreen on this screen of the host session (its connector name,
    /// e.g. `HDMI-A-1`); otherwise it opens as an ordinary window.
    pub host_output: Option<String>,
    /// Started with the window, in place of the top-level `autostart`: the host session
    /// already runs its own daemons (notifications, idle, clipboard…). None by default.
    pub autostart: Vec<String>,
}

impl Default for Nested {
    fn default() -> Nested {
        Nested { mod_key: ModKey::Alt, outputs: Vec::new(), host_output: None, autostart: Vec::new() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NestedOutput {
    pub name: String,
    /// Logical size.
    pub size: [u32; 2],
    #[serde(default = "one")]
    pub scale: f64,
}

/// A binding: an action, with options.
#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub action: Action,
    /// Repeat while the key is held. By default, moving, resizing, panning, zooming and
    /// focusing repeat; other actions (starting a program, closing) don't.
    pub repeat: bool,
    /// Also works on the lock screen.
    pub allow_when_locked: bool,
    pub description: Option<String>,
}

impl Bind {
    pub fn new(action: Action) -> Bind {
        let repeat = action.repeats_by_default();
        Bind { action, repeat, allow_when_locked: false, description: None }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindTable {
    action: Action,
    #[serde(default)]
    repeat: Option<bool>,
    #[serde(default)]
    allow_when_locked: bool,
    #[serde(default)]
    description: Option<String>,
}

impl<'de> Deserialize<'de> for Bind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Bind, D::Error> {
        struct BindVisitor;
        impl<'de> Visitor<'de> for BindVisitor {
            type Value = Bind;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an action, or a table with `action` and options")
            }
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Bind, E> {
                text.parse().map(Bind::new).map_err(E::custom)
            }
            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Bind, M::Error> {
                let t = BindTable::deserialize(de::value::MapAccessDeserializer::new(map))?;
                let repeat = t.repeat.unwrap_or_else(|| t.action.repeats_by_default());
                Ok(Bind {
                    action: t.action,
                    repeat,
                    allow_when_locked: t.allow_when_locked,
                    description: t.description,
                })
            }
        }
        d.deserialize_any(BindVisitor)
    }
}

/// What a mouse binding does.
#[derive(Debug, Clone, PartialEq)]
pub enum MouseAction {
    /// Drag the window under the pointer.
    Move,
    /// Resize the window under the pointer from its nearest corner.
    Resize,
    /// Drag the canvas; with scrolling and swipes, move it as they go.
    Pan,
    /// Zoom around the pointer as the wheel turns or the fingers pinch.
    Zoom,
    Action(Action),
}

impl<'de> Deserialize<'de> for MouseAction {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<MouseAction, D::Error> {
        let text = String::deserialize(d)?;
        Ok(match text.trim() {
            "move" => MouseAction::Move,
            "resize" => MouseAction::Resize,
            "pan" => MouseAction::Pan,
            "zoom" => MouseAction::Zoom,
            other => MouseAction::Action(other.parse().map_err(de::Error::custom)?),
        })
    }
}

impl fmt::Display for MouseAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MouseAction::Move => f.write_str("move"),
            MouseAction::Resize => f.write_str("resize"),
            MouseAction::Pan => f.write_str("pan"),
            MouseAction::Zoom => f.write_str("zoom"),
            MouseAction::Action(a) => a.fmt(f),
        }
    }
}

/// Text matching: exact, or a regular expression written between slashes (`/^foo$/`).
#[derive(Debug, Clone)]
pub enum Matcher {
    Exact(String),
    Regex(regex::Regex),
}

impl Matcher {
    pub fn matches(&self, text: &str) -> bool {
        match self {
            Matcher::Exact(s) => s == text,
            Matcher::Regex(r) => r.is_match(text),
        }
    }
}

impl FromStr for Matcher {
    type Err = String;

    fn from_str(text: &str) -> Result<Matcher, String> {
        match text.strip_prefix('/').and_then(|t| t.strip_suffix('/')) {
            Some(pattern) if text.len() >= 2 => regex::Regex::new(pattern)
                .map(Matcher::Regex)
                .map_err(|e| format!("bad regular expression `{pattern}`: {e}")),
            _ => Ok(Matcher::Exact(text.to_string())),
        }
    }
}

impl<'de> Deserialize<'de> for Matcher {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Matcher, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}

/// A scene written from the windows of a desktop (`scene save`).
#[derive(Debug, Clone, PartialEq)]
pub struct SavedScene {
    /// The screen it opens on: `None` for the focused one.
    pub output: Option<String>,
    /// Its desktop: `None` for the screen's current one.
    pub desktop: Option<u8>,
    /// Positions are canvas coordinates, or relative to the view's centre.
    pub relative: bool,
    /// The view to restore: centre and zoom.
    pub view: Option<([f64; 2], f64)>,
    pub windows: Vec<SavedWindow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedWindow {
    pub app_id: String,
    pub command: Option<String>,
    pub rect: [f64; 4],
}

impl SavedScene {
    /// The scene file's text.
    pub fn to_toml(&self) -> String {
        use toml::Value;
        let round = |v: f64| Value::Integer(v.round() as i64);
        let mut t = toml::Table::new();
        if let Some(o) = &self.output {
            t.insert("output".into(), Value::String(o.clone()));
        }
        if let Some(d) = self.desktop {
            t.insert("desktop".into(), Value::Integer(d.into()));
        }
        t.insert("anchor".into(), Value::String(if self.relative { "view" } else { "canvas" }.into()));
        if let Some((center, zoom)) = self.view {
            let mut v = toml::Table::new();
            v.insert("center".into(), Value::Array(center.iter().map(|c| round(*c)).collect()));
            v.insert("zoom".into(), Value::Float((zoom * 1000.0).round() / 1000.0));
            t.insert("view".into(), Value::Table(v));
        }
        let windows = self
            .windows
            .iter()
            .map(|w| {
                let mut x = toml::Table::new();
                if !w.app_id.is_empty() {
                    x.insert("app_id".into(), Value::String(w.app_id.clone()));
                }
                if let Some(c) = &w.command {
                    x.insert("command".into(), Value::String(c.clone()));
                }
                x.insert("rect".into(), Value::Array(w.rect.iter().map(|v| round(*v)).collect()));
                Value::Table(x)
            })
            .collect();
        t.insert("window".into(), Value::Array(windows));
        toml::to_string(&t).expect("a table of plain values")
    }

    /// The scene file's text when it replaces `old`: where the windows are comes from
    /// this save, the rest of the old file stays (autoload, what happens on unplug,
    /// focus…), and windows keep their names by app id.
    pub fn to_toml_over(&self, old: &str) -> String {
        use toml::Value;
        let Ok(mut old) = old.parse::<toml::Table>() else { return self.to_toml() };
        let new: toml::Table = self.to_toml().parse().expect("written above");
        let mut old_windows: Vec<toml::Table> = match old.remove("window") {
            Some(Value::Array(a)) => a.into_iter().filter_map(|w| w.as_table().cloned()).collect(),
            _ => Vec::new(),
        };
        for key in ["output", "desktop", "anchor", "view", "window"] {
            old.remove(key);
        }
        let mut names = Vec::new();
        let windows: Vec<Value> = new
            .get("window")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|w| w.as_table().cloned())
            .map(|mut w| {
                let app_id = w.get("app_id").cloned();
                if let Some(i) = old_windows.iter().position(|o| app_id.is_some() && o.get("app_id") == app_id.as_ref())
                {
                    let o = old_windows.remove(i);
                    for key in ["name", "title"] {
                        if let Some(v) = o.get(key) {
                            w.insert(key.into(), v.clone());
                        }
                    }
                    if let Some(Value::String(n)) = o.get("name") {
                        names.push(n.clone());
                    }
                }
                Value::Table(w)
            })
            .collect();
        if old.get("focus").and_then(Value::as_str).is_some_and(|f| !names.iter().any(|n| n == f)) {
            old.remove("focus");
        }
        for (k, v) in new {
            if k != "window" {
                old.insert(k, v);
            }
        }
        old.insert("window".into(), Value::Array(windows));
        toml::to_string(&old).expect("a table of plain values")
    }
}

/// Properties set on matching windows. Later rules override earlier ones, field by field.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WindowRule {
    pub app_id: Option<Matcher>,
    pub title: Option<Matcher>,
    /// Initial size, logical pixels.
    pub size: Option<[f64; 2]>,
    /// Initial position: offset of the window's centre from the centre of the usable
    /// area, screen pixels, Y down.
    pub position: Option<[f64; 2]>,
    /// Open on this screen.
    pub output: Option<String>,
    /// Open on this desktop.
    pub desktop: Option<u8>,
    pub pinned: Option<bool>,
    pub fullscreen: Option<bool>,
    pub opacity: Option<f64>,
    pub border_width: Option<f64>,
    pub corner_radius: Option<f64>,
    pub blur: Option<bool>,
    /// Directional focus and Alt-Tab skip it.
    pub skip_nav: Option<bool>,
    /// Not listed in taskbars.
    pub skip_taskbar: Option<bool>,
    /// Drawn black in screenshots and screen shares.
    pub hide_from_capture: Option<bool>,
    /// Takes the focus when it opens.
    pub focus_on_open: Option<bool>,
}

impl WindowRule {
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        self.app_id.as_ref().is_none_or(|m| m.matches(app_id)) && self.title.as_ref().is_none_or(|m| m.matches(title))
    }
}

/// Properties of layer surfaces (bars, launchers), matched on their namespace.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerRule {
    pub namespace: Matcher,
    #[serde(default)]
    pub blur: Option<bool>,
    #[serde(default)]
    pub corner_radius: Option<f64>,
    #[serde(default)]
    pub hide_from_capture: Option<bool>,
}

/// What a scene does when its screen is unplugged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SceneOutputGone {
    /// Its windows stay.
    Keep,
    /// Its windows close; they open again when the screen returns.
    Close,
}

/// A group of windows opened together, each straight into its place: on a binding, at
/// login, or from IPC (`scene load NAME`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// The screen it opens on.
    #[serde(default)]
    pub output: SceneOutput,
    /// The desktop of that screen.
    #[serde(default)]
    pub desktop: SceneDesktop,
    /// What the windows' positions are relative to.
    #[serde(default)]
    pub anchor: SceneAnchor,
    /// What happens when windows are already where the scene goes.
    #[serde(default)]
    pub when_occupied: WhenOccupied,
    /// Matching open windows move into their places instead of new ones being started.
    #[serde(default = "yes")]
    pub reuse: bool,
    /// The window (by `name`) focused once it opens; otherwise the focus stays.
    #[serde(default)]
    pub focus: Option<String>,
    /// The view once the windows are in place.
    #[serde(default)]
    pub view: SceneViewMode,
    /// Open by itself when its screen is there (at start, and when it comes back).
    #[serde(default)]
    pub autoload: bool,
    #[serde(default = "keep")]
    pub when_output_gone: SceneOutputGone,
    #[serde(default, rename = "window")]
    pub windows: Vec<SceneWindow>,
}

fn yes() -> bool {
    true
}
fn keep() -> SceneOutputGone {
    SceneOutputGone::Keep
}

/// The screen a scene opens on.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum SceneOutput {
    /// The screen with the focus.
    #[default]
    Focused,
    /// The screen under the pointer.
    Cursor,
    /// A screen by connector name.
    Named(String),
}

impl<'de> Deserialize<'de> for SceneOutput {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<SceneOutput, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "focused" => SceneOutput::Focused,
            "cursor" => SceneOutput::Cursor,
            name => SceneOutput::Named(name.to_string()),
        })
    }
}

/// The desktop a scene opens on.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum SceneDesktop {
    /// The screen's current desktop.
    #[default]
    Current,
    Number(u8),
    /// The screen's first desktop with no window.
    Empty,
}

impl<'de> Deserialize<'de> for SceneDesktop {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<SceneDesktop, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u8),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Number(n) => Ok(SceneDesktop::Number(n)),
            Raw::Word(w) if w == "current" => Ok(SceneDesktop::Current),
            Raw::Word(w) if w == "empty" => Ok(SceneDesktop::Empty),
            Raw::Word(w) => Err(serde::de::Error::custom(format!(
                "desktop must be a number, \"current\" or \"empty\", not \"{w}\""
            ))),
        }
    }
}

/// What a scene's window positions are relative to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SceneAnchor {
    /// The centre of the view (where you are looking).
    #[default]
    View,
    /// Canvas coordinates as written (saved layouts).
    Canvas,
    /// The centre of the focused window.
    Focused,
    /// The whole group placed like one new window (the placement setting).
    Free,
}

/// What a scene does when windows are already where it goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WhenOccupied {
    /// The group goes next to the windows there.
    #[default]
    Beside,
    /// As written, on top of them.
    Overlap,
    /// The windows in the way move out of the group's area.
    MoveAside,
    /// The first empty desktop of the screen instead.
    EmptyDesktop,
}

/// The view once a scene is in place.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum SceneViewMode {
    /// As it was.
    #[default]
    Keep,
    /// Framing the scene's windows.
    Fit,
    /// A given view: its centre (relative like the windows) and zoom.
    Exact { center: [f64; 2], zoom: f64 },
}

impl<'de> Deserialize<'de> for SceneViewMode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<SceneViewMode, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Word(String),
            Exact {
                center: [f64; 2],
                #[serde(default = "one")]
                zoom: f64,
            },
        }
        match Raw::deserialize(d)? {
            Raw::Word(w) if w == "keep" => Ok(SceneViewMode::Keep),
            Raw::Word(w) if w == "fit" => Ok(SceneViewMode::Fit),
            Raw::Word(w) => Err(serde::de::Error::custom(format!(
                "view must be \"keep\", \"fit\" or {{ center = [x, y], zoom = z }}, not \"{w}\""
            ))),
            Raw::Exact { center, zoom } => Ok(SceneViewMode::Exact { center, zoom }),
        }
    }
}

/// One window of a scene.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneWindow {
    /// For `focus` and for other windows placed `beside` it.
    #[serde(default)]
    pub name: Option<String>,
    /// Recognises the window, for reuse: exact text or `/regex/`.
    #[serde(default)]
    pub app_id: Option<Matcher>,
    #[serde(default)]
    pub title: Option<Matcher>,
    /// Shell command that opens it; `{variable}`s come from the load request.
    #[serde(default)]
    pub command: Option<String>,
    /// Top-left corner and size: `[x, y, w, h]`.
    #[serde(default)]
    pub rect: Option<[f64; 4]>,
    /// Top-left corner, with `size` or at the size the app picks.
    #[serde(default)]
    pub at: Option<[f64; 2]>,
    #[serde(default)]
    pub size: Option<[f64; 2]>,
    /// Next to another window of the scene.
    #[serde(default)]
    pub beside: Option<Beside>,
}

/// A window placed next to another one of its scene, with the gap between them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beside {
    /// The other window's `name`.
    pub of: String,
    #[serde(default)]
    pub side: Side,
    #[serde(default)]
    pub align: Align,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Side {
    #[default]
    Right,
    Left,
    Below,
    Above,
}

/// How a window `beside` another lines up with it along that side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    /// Top edges (left and right sides) or left edges (above and below).
    #[default]
    Start,
    Center,
    End,
}

/// A shell command run on an event.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub on: aleph_ipc::EventKind,
    pub run: String,
}

/// One problem in the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// The file, or the part of the configuration, at fault.
    pub location: String,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.message.trim_end())
    }
}

/// Every problem found in the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigErrors(pub Vec<ConfigError>);

impl fmt::Display for ConfigErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigErrors {}

/// `$XDG_CONFIG_HOME/alephwm/config.toml`, else `~/.config/alephwm/config.toml`.
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("alephwm").join("config.toml")
}

/// Expands a leading `~/`.
pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

impl Config {
    /// Reads a configuration file and the files it includes. A missing file gives the
    /// defaults.
    pub fn load(path: &Path) -> Result<Config, ConfigErrors> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(ConfigErrors(vec![ConfigError {
                    location: path.display().to_string(),
                    message: e.to_string(),
                }]));
            }
        };
        Config::from_text(&text, path)
    }

    /// Reads a configuration from text. `path` names it in errors and anchors relative
    /// includes.
    pub fn from_text(text: &str, path: &Path) -> Result<Config, ConfigErrors> {
        let mut errors = Vec::new();
        let base = check_file(text, path, &mut errors);
        let mut merged = base.clone().unwrap_or_default();
        if let Some(base) = &base {
            let dir = path.parent().unwrap_or(Path::new("."));
            for entry in include_list(base) {
                for file in include_files(&dir.join(expand_home(&entry)), &mut errors) {
                    match std::fs::read_to_string(&file) {
                        Ok(text) => {
                            if let Some(table) = check_file(&text, &file, &mut errors) {
                                merge(&mut merged, table);
                            }
                        }
                        Err(e) => {
                            errors.push(ConfigError { location: file.display().to_string(), message: e.to_string() })
                        }
                    }
                }
            }
        }
        // one file per scene: `scenes/NAME.toml` next to the configuration
        let scenes_dir = path.parent().unwrap_or(Path::new(".")).join("scenes");
        if let Ok(entries) = std::fs::read_dir(&scenes_dir) {
            let mut files: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml")).collect();
            files.sort();
            for file in files {
                let Some(name) = file.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
                let text = match std::fs::read_to_string(&file) {
                    Ok(text) => text,
                    Err(e) => {
                        errors.push(ConfigError { location: file.display().to_string(), message: e.to_string() });
                        continue;
                    }
                };
                let table = match text.parse::<toml::Table>() {
                    Ok(table) => table,
                    Err(e) => {
                        errors.push(ConfigError { location: file.display().to_string(), message: e.to_string() });
                        continue;
                    }
                };
                if let Err(e) = Scene::deserialize(toml::Value::Table(table.clone())) {
                    errors.push(ConfigError { location: file.display().to_string(), message: e.to_string() });
                    continue;
                }
                {
                    let scenes = merged.entry("scene").or_insert_with(|| toml::Value::Table(toml::Table::new()));
                    if let Some(scenes) = scenes.as_table_mut() {
                        scenes.entry(name).or_insert(toml::Value::Table(table));
                    }
                }
            }
        }
        if !errors.is_empty() {
            return Err(ConfigErrors(errors));
        }
        let mut config = Config::deserialize(toml::Value::Table(merged)).map_err(|e| {
            ConfigErrors(vec![ConfigError { location: path.display().to_string(), message: e.to_string() }])
        })?;
        config.validate(&mut errors);
        if !errors.is_empty() {
            return Err(ConfigErrors(errors));
        }
        if config.default_bindings {
            config.apply_default_bindings();
        }
        config.drop_none_bindings();
        Ok(config)
    }

    /// Checks what serde can't.
    fn validate(&self, errors: &mut Vec<ConfigError>) {
        let mut problem = |location: String, message: String| errors.push(ConfigError { location, message });
        let v = &self.view;
        if !(v.zoom_min > 0.0 && v.zoom_min <= 1.0 && v.zoom_max >= 1.0) {
            problem("view".into(), "zoom_min must be in (0, 1] and zoom_max at least 1".into());
        }
        if v.zoom_step <= 1.0 {
            problem("view.zoom_step".into(), "must be greater than 1".into());
        }
        if self.hotplug.grace_seconds < 0.0 {
            problem("hotplug.grace_seconds".into(), "can't be negative".into());
        }
        for o in &self.outputs {
            if o.scale.is_some_and(|s| s <= 0.0) || o.zoom <= 0.0 {
                problem(format!("output {}", o.name), "scale and zoom must be positive".into());
            }
        }
        for (i, rule) in self.window_rules.iter().enumerate() {
            if rule.desktop.is_some_and(|d| !(1..=9).contains(&d)) {
                problem(format!("window_rule #{}", i + 1), "desktop must be 1 to 9".into());
            }
            if rule.opacity.is_some_and(|o| !(0.0..=1.0).contains(&o)) {
                problem(format!("window_rule #{}", i + 1), "opacity must be between 0 and 1".into());
            }
        }
        for (name, scene) in &self.scenes {
            let at = format!("scene.{name}");
            if let SceneDesktop::Number(n) = scene.desktop
                && !(1..=9).contains(&n)
            {
                problem(at.clone(), "desktop must be 1 to 9".into());
            }
            let names: Vec<&str> = scene.windows.iter().filter_map(|w| w.name.as_deref()).collect();
            for (i, w) in scene.windows.iter().enumerate() {
                let which = w.name.clone().unwrap_or_else(|| format!("#{}", i + 1));
                let ways = [w.rect.is_some(), w.at.is_some(), w.beside.is_some()].iter().filter(|b| **b).count();
                if ways > 1 {
                    problem(at.clone(), format!("window {which}: give one of rect, at or beside"));
                }
                if w.rect.is_some_and(|r| r[2] <= 0.0 || r[3] <= 0.0)
                    || w.size.is_some_and(|s| s[0] <= 0.0 || s[1] <= 0.0)
                {
                    problem(at.clone(), format!("window {which}: empty size"));
                }
                if w.command.is_none() && w.app_id.is_none() {
                    problem(at.clone(), format!("window {which}: needs a command or an app_id"));
                }
                if let Some(b) = &w.beside
                    && (!names.contains(&b.of.as_str()) || w.name.as_deref() == Some(b.of.as_str()))
                {
                    problem(at.clone(), format!("window {which}: beside names no other window \"{}\"", b.of));
                }
            }
            if let Some(f) = &scene.focus
                && !names.contains(&f.as_str())
            {
                problem(at.clone(), format!("focus names no window \"{f}\""));
            }
        }
        let mut modes: Vec<&BTreeMap<KeyCombo, Bind>> = self.modes.values().collect();
        modes.push(&self.bindings);
        for binds in modes {
            for (combo, bind) in binds {
                if let Action::Mode(m) = &bind.action
                    && m != DEFAULT_MODE
                    && !self.modes.contains_key(m)
                    && !defaults::has_mode(m)
                {
                    problem(format!("binding {combo}"), format!("no mode named `{m}`"));
                }
            }
        }
    }

    fn apply_default_bindings(&mut self) {
        let mut bindings = defaults::bindings();
        bindings.append(&mut self.bindings);
        self.bindings = bindings;
        for (mode, mut binds) in defaults::modes() {
            let user = self.modes.remove(&mode).unwrap_or_default();
            binds.extend(user);
            self.modes.insert(mode, binds);
        }
        let mut buttons = defaults::buttons();
        buttons.append(&mut self.buttons);
        self.buttons = buttons;
    }

    fn drop_none_bindings(&mut self) {
        self.bindings.retain(|_, b| b.action != Action::None);
        for binds in self.modes.values_mut() {
            binds.retain(|_, b| b.action != Action::None);
        }
        self.buttons.retain(|_, a| *a != MouseAction::Action(Action::None));
    }

    /// Settings of the screen with this connector name.
    pub fn output(&self, name: &str) -> Option<&OutputConfig> {
        self.outputs.iter().find(|o| o.name == name)
    }

    /// The bindings of a mode (`default` for the main ones).
    pub fn mode_bindings(&self, mode: &str) -> Option<&BTreeMap<KeyCombo, Bind>> {
        if mode == DEFAULT_MODE { Some(&self.bindings) } else { self.modes.get(mode) }
    }
}

/// Parses one file and checks it against the format, so errors carry its line numbers.
fn check_file(text: &str, path: &Path, errors: &mut Vec<ConfigError>) -> Option<toml::Table> {
    let location = path.display().to_string();
    let table: toml::Table = match toml::from_str(text) {
        Ok(t) => t,
        Err(e) => {
            errors.push(ConfigError { location, message: e.to_string() });
            return None;
        }
    };
    if let Err(e) = toml::from_str::<Config>(text) {
        errors.push(ConfigError { location, message: e.to_string() });
        return None;
    }
    Some(table)
}

fn include_list(table: &toml::Table) -> Vec<String> {
    match table.get("include") {
        Some(toml::Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

fn include_files(path: &Path, errors: &mut Vec<ConfigError>) -> Vec<PathBuf> {
    if path.is_dir() {
        match std::fs::read_dir(path) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                    .collect();
                files.sort();
                files
            }
            Err(e) => {
                errors.push(ConfigError { location: path.display().to_string(), message: e.to_string() });
                Vec::new()
            }
        }
    } else {
        vec![path.to_path_buf()]
    }
}

/// Merges an included file: tables merge key by key, arrays append, other values replace.
fn merge(base: &mut toml::Table, other: toml::Table) {
    for (key, value) in other {
        if key == "include" {
            continue;
        }
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(a)), toml::Value::Table(b)) => merge(a, b),
            (Some(toml::Value::Array(a)), toml::Value::Array(b)) => a.extend(b),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigErrors> {
        Config::from_text(text, Path::new("config.toml"))
    }

    #[test]
    fn empty_file_gives_working_defaults() {
        let config = parse("").unwrap();
        let close: KeyCombo = "mod+q".parse().unwrap();
        assert_eq!(config.bindings[&close].action, Action::Close);
        assert!(config.modes.contains_key("resize"));
        assert_eq!(config.snap.gap, 14.0);
    }

    #[test]
    fn user_bindings_replace_and_remove_defaults() {
        let config = parse(
            r#"
            [bindings]
            "mod+q" = "none"
            "mod+return" = { action = "spawn foot", repeat = false }
            "#,
        )
        .unwrap();
        assert!(!config.bindings.contains_key(&"mod+q".parse().unwrap()));
        let term = &config.bindings[&"mod+return".parse().unwrap()];
        assert_eq!(term.action, Action::Spawn("foot".into()));
        assert!(!term.repeat);
    }

    #[test]
    fn errors_name_the_line() {
        let err = parse("[bindings]\n\"mod+x\" = \"jump around\"\n").unwrap_err().to_string();
        assert!(err.contains("line 2"), "{err}");
        assert!(err.contains("unknown action `jump`"), "{err}");
        let err = parse("[focus]\nfollow_mouse = true\n").unwrap_err().to_string();
        assert!(err.contains("unknown field `follow_mouse`"), "{err}");
    }

    #[test]
    fn modes_must_exist() {
        let err = parse("[bindings]\n\"mod+x\" = \"mode launch\"\n").unwrap_err().to_string();
        assert!(err.contains("no mode named `launch`"), "{err}");
    }

    #[test]
    fn rules_match_exactly_or_by_regex() {
        let config = parse(
            r#"
            [[window_rule]]
            app_id = "/^(pavucontrol|nm-connection-editor)$/"
            size = [900, 600]
            [[window_rule]]
            title = "Picture-in-Picture"
            pinned = true
            "#,
        )
        .unwrap();
        assert!(config.window_rules[0].matches("pavucontrol", "Volume"));
        assert!(!config.window_rules[0].matches("pavucontrol-qt", ""));
        assert!(config.window_rules[1].matches("firefox", "Picture-in-Picture"));
    }

    #[test]
    fn includes_merge_into_the_main_file() {
        let dir = std::env::temp_dir().join(format!("alephwm-config-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("more")).unwrap();
        std::fs::write(dir.join("config.toml"), "include = [\"more\"]\n[[window_rule]]\napp_id = \"a\"\n").unwrap();
        std::fs::write(
            dir.join("more/show.toml"),
            "[[window_rule]]\napp_id = \"b\"\n[scene.show]\noutput = \"DP-1\"\n[[scene.show.window]]\ncommand = \"clock\"\nrect = [0, 0, 600, 180]\n",
        )
        .unwrap();
        let config = Config::load(&dir.join("config.toml")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(config.window_rules.len(), 2);
        assert_eq!(config.scenes["show"].windows[0].command.as_deref(), Some("clock"));
    }

    #[test]
    fn saving_over_a_scene_keeps_its_settings_and_names() {
        let old = "autoload = true\nwhen_output_gone = \"close\"\nfocus = \"clock\"\nanchor = \"view\"\n\
                   [[window]]\nname = \"clock\"\napp_id = \"clock\"\ncommand = \"c\"\nrect = [0, 0, 10, 10]\n";
        let saved = SavedScene {
            output: Some("DP-1".into()),
            desktop: Some(1),
            relative: false,
            view: None,
            windows: vec![
                SavedWindow { app_id: "clock".into(), command: Some("c".into()), rect: [5.0, 5.0, 10.0, 10.0] },
                SavedWindow { app_id: "btop".into(), command: Some("b".into()), rect: [20.0, 5.0, 10.0, 10.0] },
            ],
        };
        let text = saved.to_toml_over(old);
        let scene: Scene = toml::from_str(&text).unwrap();
        assert!(scene.autoload && scene.when_output_gone == SceneOutputGone::Close, "{text}");
        assert_eq!(scene.focus.as_deref(), Some("clock"));
        assert_eq!(scene.anchor, SceneAnchor::Canvas);
        assert_eq!(scene.windows[0].name.as_deref(), Some("clock"));
        assert_eq!(scene.windows[1].rect, Some([20.0, 5.0, 10.0, 10.0]));
    }

    #[test]
    fn scene_files_are_read_one_per_scene() {
        let dir = std::env::temp_dir().join(format!("alephwm-scene-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        std::fs::write(dir.join("config.toml"), "").unwrap();
        std::fs::write(dir.join("scenes/dev.toml"), "focus = \"ed\"\n[[window]]\nname = \"ed\"\ncommand = \"emacs\"\n")
            .unwrap();
        std::fs::write(dir.join("scenes/bad.toml"), "anchor = \"nowhere\"\n").unwrap();
        let errors = Config::load(&dir.join("config.toml")).unwrap_err();
        assert!(errors.to_string().contains("bad.toml"), "{errors}");
        std::fs::remove_file(dir.join("scenes/bad.toml")).unwrap();
        let config = Config::load(&dir.join("config.toml")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(config.scenes["dev"].focus.as_deref(), Some("ed"));
    }
}
