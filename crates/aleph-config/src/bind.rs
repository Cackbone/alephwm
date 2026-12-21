//! Key and mouse combinations: `mod+shift+ampersand`, `alt+left`, `mod+scroll-down`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer};
use xkbcommon::xkb;

/// Modifier keys. `MOD` stands for the configured main modifier, resolved when bindings
/// are compiled (it differs between a normal and a nested session).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: Mods = Mods(1);
    pub const CTRL: Mods = Mods(1 << 1);
    pub const ALT: Mods = Mods(1 << 2);
    pub const SUPER: Mods = Mods(1 << 3);
    pub const MOD: Mods = Mods(1 << 4);

    pub fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn without(self, other: Mods) -> Mods {
        Mods(self.0 & !other.0)
    }

    /// Replaces `MOD` with the actual modifier.
    pub fn resolve(self, mod_key: ModKey) -> Mods {
        if self.contains(Mods::MOD) { self.without(Mods::MOD) | mod_key.mods() } else { self }
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        Mods(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Mods {
    fn bitor_assign(&mut self, rhs: Mods) {
        self.0 |= rhs.0;
    }
}

impl fmt::Display for Mods {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (Mods::MOD, "mod"),
            (Mods::SUPER, "super"),
            (Mods::CTRL, "ctrl"),
            (Mods::ALT, "alt"),
            (Mods::SHIFT, "shift"),
        ] {
            if self.contains(m) {
                write!(f, "{name}+")?;
            }
        }
        Ok(())
    }
}

/// The key used as `mod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModKey {
    Super,
    Alt,
    Ctrl,
}

impl ModKey {
    pub fn mods(self) -> Mods {
        match self {
            ModKey::Super => Mods::SUPER,
            ModKey::Alt => Mods::ALT,
            ModKey::Ctrl => Mods::CTRL,
        }
    }
}

/// A combination that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ComboError(String);

/// Splits `mod+shift+x` into modifiers and the final word. A literal `+` key is written
/// `plus`.
fn split(text: &str) -> Result<(Mods, &str), ComboError> {
    let parts: Vec<&str> = text.split('+').collect();
    let (last, mods_words) = parts.split_last().expect("split yields at least one part");
    let mut mods = Mods::NONE;
    for word in mods_words {
        mods |= match word.to_ascii_lowercase().as_str() {
            "mod" => Mods::MOD,
            "super" | "logo" | "win" => Mods::SUPER,
            "alt" => Mods::ALT,
            "ctrl" | "control" => Mods::CTRL,
            "shift" => Mods::SHIFT,
            "" => return Err(ComboError(format!("`{text}`: empty modifier"))),
            other => return Err(ComboError(format!("`{text}`: unknown modifier `{other}`"))),
        };
    }
    if last.is_empty() {
        return Err(ComboError(format!("`{text}`: no key after the modifiers")));
    }
    Ok((mods, last))
}

/// A key combination for `[bindings]` and modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyCombo {
    pub mods: Mods,
    /// The X keysym of the key, as on the key's first level (`ampersand` on AZERTY, not `1`).
    pub keysym: u32,
}

/// Looks a keysym up by name: exact first, then ignoring case. Single letters are lower
/// case, as a key's first level is.
pub fn keysym_from_name(name: &str) -> Option<u32> {
    let name = if name.chars().count() == 1 { name.to_lowercase() } else { name.to_string() };
    let exact = xkb::keysym_from_name(&name, xkb::KEYSYM_NO_FLAGS).raw();
    if exact != 0 {
        return Some(exact);
    }
    let loose = xkb::keysym_from_name(&name, xkb::KEYSYM_CASE_INSENSITIVE).raw();
    (loose != 0).then_some(loose)
}

/// The name of a keysym, for display.
pub fn keysym_name(keysym: u32) -> String {
    xkb::keysym_get_name(xkb::Keysym::new(keysym))
}

impl FromStr for KeyCombo {
    type Err = ComboError;

    fn from_str(text: &str) -> Result<KeyCombo, ComboError> {
        let (mods, key) = split(text.trim())?;
        let keysym = keysym_from_name(key).ok_or_else(|| ComboError(format!("`{text}`: unknown key `{key}`")))?;
        Ok(KeyCombo { mods, keysym })
    }
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.mods, keysym_name(self.keysym))
    }
}

impl<'de> Deserialize<'de> for KeyCombo {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<KeyCombo, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

/// A mouse button, scroll or touchpad gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MouseInput {
    Left,
    Right,
    Middle,
    Side,
    Extra,
    /// One notch of the wheel (or a touchpad scroll's worth), in one direction: for actions.
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
    /// The mouse wheel, any direction, as it turns: for `zoom` and `pan`.
    Wheel,
    /// Two-finger touchpad scrolling, as it goes: for `pan` and `zoom`.
    TouchpadScroll,
    /// Two-finger touchpad pinch: for `zoom`.
    Pinch,
    /// Three-finger touchpad swipe: for `pan`.
    Swipe,
}

/// Where the pointer must be for a mouse binding to apply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MouseContext {
    #[default]
    Anywhere,
    /// On the empty canvas (or the wallpaper): no window or panel under the pointer.
    Canvas,
    /// Over a window.
    Window,
}

impl MouseInput {
    pub fn name(self) -> &'static str {
        match self {
            MouseInput::Left => "left",
            MouseInput::Right => "right",
            MouseInput::Middle => "middle",
            MouseInput::Side => "side",
            MouseInput::Extra => "extra",
            MouseInput::ScrollUp => "scroll-up",
            MouseInput::ScrollDown => "scroll-down",
            MouseInput::ScrollLeft => "scroll-left",
            MouseInput::ScrollRight => "scroll-right",
            MouseInput::Wheel => "wheel",
            MouseInput::TouchpadScroll => "touchpad-scroll",
            MouseInput::Pinch => "pinch",
            MouseInput::Swipe => "swipe",
        }
    }

    pub fn is_scroll(self) -> bool {
        matches!(self, MouseInput::ScrollUp | MouseInput::ScrollDown | MouseInput::ScrollLeft | MouseInput::ScrollRight)
    }
}

/// A mouse combination for `[buttons]`: `canvas:left`, `mod+wheel`, `window:alt+right`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MouseCombo {
    pub on: MouseContext,
    pub mods: Mods,
    pub input: MouseInput,
}

impl FromStr for MouseCombo {
    type Err = ComboError;

    fn from_str(text: &str) -> Result<MouseCombo, ComboError> {
        let text = text.trim();
        let (on, rest) = match text.split_once(':') {
            Some(("canvas", rest)) => (MouseContext::Canvas, rest),
            Some(("window", rest)) => (MouseContext::Window, rest),
            Some((other, _)) => {
                return Err(ComboError(format!("`{text}`: unknown place `{other}` (canvas, window)")));
            }
            None => (MouseContext::Anywhere, text),
        };
        let (mods, word) = split(rest.trim())?;
        let input = match word {
            "left" => MouseInput::Left,
            "right" => MouseInput::Right,
            "middle" => MouseInput::Middle,
            "side" => MouseInput::Side,
            "extra" => MouseInput::Extra,
            "scroll-up" => MouseInput::ScrollUp,
            "scroll-down" => MouseInput::ScrollDown,
            "scroll-left" => MouseInput::ScrollLeft,
            "scroll-right" => MouseInput::ScrollRight,
            "wheel" => MouseInput::Wheel,
            "touchpad-scroll" => MouseInput::TouchpadScroll,
            "pinch" => MouseInput::Pinch,
            "swipe" => MouseInput::Swipe,
            other => {
                return Err(ComboError(format!(
                    "`{text}`: unknown mouse input `{other}` (left, right, middle, side, extra, scroll-up, wheel, \
                     touchpad-scroll, pinch, swipe, …)"
                )));
            }
        };
        Ok(MouseCombo { on, mods, input })
    }
}

impl fmt::Display for MouseCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let on = match self.on {
            MouseContext::Anywhere => "",
            MouseContext::Canvas => "canvas:",
            MouseContext::Window => "window:",
        };
        write!(f, "{on}{}{}", self.mods, self.input.name())
    }
}

impl<'de> Deserialize<'de> for MouseCombo {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<MouseCombo, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azerty_number_row_reads_as_its_first_level() {
        let combo: KeyCombo = "mod+shift+ampersand".parse().unwrap();
        assert_eq!(combo.mods, Mods::MOD | Mods::SHIFT);
        assert_eq!(combo.keysym, 0x26);
        assert_eq!(combo.to_string(), "mod+shift+ampersand");
        assert_eq!("mod+J".parse::<KeyCombo>().unwrap().keysym, 'j' as u32);
        assert_eq!("mod+return".parse::<KeyCombo>().unwrap().to_string(), "mod+Return");
        assert!("mod+ampersnd".parse::<KeyCombo>().is_err());
        assert!("hyper+x".parse::<KeyCombo>().is_err());
    }

    #[test]
    fn mod_resolves_to_the_configured_key() {
        let mods = Mods::MOD | Mods::SHIFT;
        assert_eq!(mods.resolve(ModKey::Super), Mods::SUPER | Mods::SHIFT);
        assert_eq!(mods.resolve(ModKey::Alt), Mods::ALT | Mods::SHIFT);
    }
}
