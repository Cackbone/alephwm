//! Bindings compiled for one main modifier, and their lookup.

use std::collections::HashMap;

use aleph_config::{Bind, Config, DEFAULT_MODE, ModKey, Mods, MouseAction, MouseContext, MouseInput};
use aleph_ipc::BindInfo;

#[derive(Debug, Clone)]
struct KeyBind {
    mods: Mods,
    keysym: u32,
    trigger: String,
    bind: Bind,
}

/// Every binding, with `mod` replaced by the actual modifier.
#[derive(Debug, Clone, Default)]
pub struct Bindings {
    modes: HashMap<String, Vec<KeyBind>>,
    buttons: Vec<MouseBind>,
}

#[derive(Debug, Clone)]
struct MouseBind {
    on: MouseContext,
    mods: Mods,
    input: MouseInput,
    trigger: String,
    action: MouseAction,
}

/// The modifiers to hold for a binding. With Alt as the main modifier, bindings written
/// with Alt itself get Ctrl added, so `alt+left` (move) doesn't meet `mod+left` (pan).
fn resolve(mods: Mods, mod_key: ModKey) -> Mods {
    if mod_key == ModKey::Alt && mods.contains(Mods::ALT) && !mods.contains(Mods::MOD) {
        mods | Mods::CTRL
    } else {
        mods.resolve(mod_key)
    }
}

impl Bindings {
    pub fn compile(config: &Config, mod_key: ModKey) -> Bindings {
        let mut modes = HashMap::new();
        let all = std::iter::once((DEFAULT_MODE.to_string(), &config.bindings))
            .chain(config.modes.iter().map(|(name, binds)| (name.clone(), binds)));
        for (name, binds) in all {
            let mut compiled: Vec<KeyBind> = Vec::new();
            for (combo, bind) in binds {
                let mods = resolve(combo.mods, mod_key);
                // `mod+x` and `super+x` may meet once resolved: the later one wins
                compiled.retain(|b| !(b.mods == mods && b.keysym == combo.keysym));
                compiled.push(KeyBind { mods, keysym: combo.keysym, trigger: combo.to_string(), bind: bind.clone() });
            }
            modes.insert(name, compiled);
        }
        let buttons = config
            .buttons
            .iter()
            .map(|(combo, action)| MouseBind {
                on: combo.on,
                mods: resolve(combo.mods, mod_key),
                input: combo.input,
                trigger: combo.to_string(),
                action: action.clone(),
            })
            .collect();
        Bindings { modes, buttons }
    }

    pub fn has_mode(&self, mode: &str) -> bool {
        self.modes.contains_key(mode)
    }

    /// The binding for a key press in `mode`. `raw` is the key's symbol on the first level
    /// of the layout, `modified` the symbol it actually typed. Tried in order: the first
    /// level with the modifiers as held; the typed symbol with them; and, when Shift
    /// changed the symbol, the typed symbol without Shift (so `mod+plus` works on a layout
    /// where `+` needs Shift).
    pub fn key(&self, mode: &str, mods: Mods, raw: Option<u32>, modified: u32) -> Option<&Bind> {
        let binds = self.modes.get(mode)?;
        let find = |m: Mods, sym: u32| binds.iter().find(|b| b.mods == m && b.keysym == sym).map(|b| &b.bind);
        raw.and_then(|r| find(mods, r)).or_else(|| find(mods, modified)).or_else(|| {
            (mods.contains(Mods::SHIFT) && raw != Some(modified))
                .then(|| find(mods.without(Mods::SHIFT), modified))
                .flatten()
        })
    }

    /// The mouse binding for a button or scroll with these modifiers.
    /// The mouse binding for an input with these modifiers, the pointer being `on` the
    /// canvas or a window: one for that place first, then one for anywhere.
    pub fn button(&self, on: MouseContext, mods: Mods, input: MouseInput) -> Option<&MouseAction> {
        let find = |ctx: MouseContext| self.buttons.iter().find(|b| b.on == ctx && b.mods == mods && b.input == input);
        find(on).or_else(|| find(MouseContext::Anywhere)).map(|b| &b.action)
    }

    /// Every binding, for cheat sheets.
    pub fn infos(&self) -> Vec<BindInfo> {
        let mut modes: Vec<&String> = self.modes.keys().collect();
        modes.sort_by_key(|m| (m.as_str() != DEFAULT_MODE, m.as_str()));
        let mut out = Vec::new();
        for mode in modes {
            for b in &self.modes[mode] {
                out.push(BindInfo {
                    mode: mode.clone(),
                    trigger: b.trigger.clone(),
                    action: b.bind.action.to_string(),
                    description: b.bind.description.clone(),
                });
            }
        }
        for b in &self.buttons {
            out.push(BindInfo {
                mode: DEFAULT_MODE.into(),
                trigger: b.trigger.clone(),
                action: b.action.to_string(),
                description: None,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_config::{Action, keysym_from_name};
    use std::path::Path;

    #[test]
    fn azerty_shift_number_row_matches_its_first_level() {
        let config = Config::from_text(
            "[bindings]\n\"mod+shift+ampersand\" = \"send-to-desktop 1\"\n\"mod+plus\" = \"zoom in\"\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let binds = Bindings::compile(&config, ModKey::Super);
        let amp = keysym_from_name("ampersand").unwrap();
        let one = keysym_from_name("1").unwrap();
        // Super+Shift+& on AZERTY types 1
        let bind = binds.key(DEFAULT_MODE, Mods::SUPER | Mods::SHIFT, Some(amp), one).unwrap();
        assert_eq!(bind.action, Action::SendToDesktop(1));
        // Super+Shift+= on a US layout types +
        let equal = keysym_from_name("equal").unwrap();
        let plus = keysym_from_name("plus").unwrap();
        let bind = binds.key(DEFAULT_MODE, Mods::SUPER | Mods::SHIFT, Some(equal), plus).unwrap();
        assert_eq!(bind.action, Action::Zoom(aleph_config::Zoom::In));
    }

    #[test]
    fn nested_sessions_use_their_own_modifier() {
        let config = Config::from_text("", Path::new("t.toml")).unwrap();
        let binds = Bindings::compile(&config, ModKey::Alt);
        let q = keysym_from_name("q").unwrap();
        assert!(binds.key(DEFAULT_MODE, Mods::ALT, Some(q), q).is_some());
        assert!(binds.key(DEFAULT_MODE, Mods::SUPER, Some(q), q).is_none());
        // with Alt as mod, Alt's own bindings move to Ctrl+Alt instead of colliding
        let anywhere = MouseContext::Anywhere;
        assert_eq!(binds.button(anywhere, Mods::ALT, MouseInput::Left), Some(&MouseAction::Pan));
        assert_eq!(binds.button(anywhere, Mods::CTRL | Mods::ALT, MouseInput::Left), Some(&MouseAction::Move));
        // the empty canvas pans and zooms with no modifier; a window keeps its clicks
        assert_eq!(binds.button(MouseContext::Canvas, Mods::NONE, MouseInput::Left), Some(&MouseAction::Pan));
        assert_eq!(binds.button(MouseContext::Canvas, Mods::NONE, MouseInput::Wheel), Some(&MouseAction::Zoom));
        assert_eq!(binds.button(MouseContext::Window, Mods::NONE, MouseInput::Left), None);
        let tab = keysym_from_name("Tab").unwrap();
        assert!(binds.key(DEFAULT_MODE, Mods::CTRL | Mods::ALT, Some(tab), tab).is_some());
    }
}
