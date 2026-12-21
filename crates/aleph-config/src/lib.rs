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

pub use action::{Action, ActionError, DesktopRef, Direction, OutputRef, Zoom};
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

/// A saved layout: windows at given places on a screen's desktop, and a view.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub output: String,
    #[serde(default = "first_desktop")]
    pub desktop: u8,
    #[serde(default)]
    pub view: Option<SceneView>,
    /// Open by itself when its screen is present.
    #[serde(default)]
    pub autoload: bool,
    #[serde(default = "keep")]
    pub when_output_gone: SceneOutputGone,
    /// Seconds the screen must stay unplugged before `close` applies.
    #[serde(default = "ten")]
    pub gone_after: f64,
    /// Seconds the screen must stay plugged in before the scene opens again.
    #[serde(default = "two")]
    pub back_after: f64,
    #[serde(default, rename = "window")]
    pub windows: Vec<SceneWindow>,
}

fn first_desktop() -> u8 {
    1
}
fn keep() -> SceneOutputGone {
    SceneOutputGone::Keep
}
fn ten() -> f64 {
    10.0
}
fn two() -> f64 {
    2.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneView {
    pub center: [f64; 2],
    #[serde(default = "one")]
    pub zoom: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneWindow {
    pub app_id: String,
    #[serde(default)]
    pub title: Option<Matcher>,
    /// Shell command that opens it when it isn't open.
    #[serde(default)]
    pub command: Option<String>,
    /// Top-left corner and size, canvas coordinates.
    pub rect: [f64; 4],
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
            if !(1..=9).contains(&scene.desktop) {
                problem(format!("scene.{name}"), "desktop must be 1 to 9".into());
            }
            for w in &scene.windows {
                if w.rect[2] <= 0.0 || w.rect[3] <= 0.0 {
                    problem(format!("scene.{name}"), format!("window {}: empty rect", w.app_id));
                }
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
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        std::fs::write(dir.join("config.toml"), "include = [\"scenes\"]\n[[window_rule]]\napp_id = \"a\"\n").unwrap();
        std::fs::write(
            dir.join("scenes/show.toml"),
            "[[window_rule]]\napp_id = \"b\"\n[scene.show]\noutput = \"DP-1\"\n[[scene.show.window]]\napp_id = \"clock\"\nrect = [0, 0, 600, 180]\n",
        )
        .unwrap();
        let config = Config::load(&dir.join("config.toml")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(config.window_rules.len(), 2);
        assert_eq!(config.scenes["show"].windows[0].app_id, "clock");
    }
}
