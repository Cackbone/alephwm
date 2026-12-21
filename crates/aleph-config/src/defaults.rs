//! Built-in bindings, used unless `default_bindings = false`.

use std::collections::BTreeMap;

use crate::{Bind, KeyCombo, MouseAction, MouseCombo};

fn table(entries: &[(&str, &str)]) -> BTreeMap<KeyCombo, Bind> {
    entries
        .iter()
        .map(|(combo, action)| {
            let combo: KeyCombo = combo.parse().expect("built-in combination");
            let action = action.parse().expect("built-in action");
            (combo, Bind::new(action))
        })
        .collect()
}

pub fn bindings() -> BTreeMap<KeyCombo, Bind> {
    let mut entries = vec![
        ("mod+Return", "spawn kitty"),
        ("mod+q", "close"),
        ("mod+shift+e", "quit"),
        ("mod+shift+c", "reload-config"),
        ("mod+Left", "focus left"),
        ("mod+Right", "focus right"),
        ("mod+Up", "focus up"),
        ("mod+Down", "focus down"),
        ("mod+shift+Left", "move left"),
        ("mod+shift+Right", "move right"),
        ("mod+shift+Up", "move up"),
        ("mod+shift+Down", "move down"),
        ("mod+ctrl+Left", "pan left"),
        ("mod+ctrl+Right", "pan right"),
        ("mod+ctrl+Up", "pan up"),
        ("mod+ctrl+Down", "pan down"),
        ("mod+shift+ctrl+Left", "send-to-output left"),
        ("mod+shift+ctrl+Right", "send-to-output right"),
        ("mod+shift+ctrl+Up", "send-to-output up"),
        ("mod+shift+ctrl+Down", "send-to-output down"),
        ("mod+Tab", "overview"),
        ("mod+equal", "zoom in"),
        ("mod+minus", "zoom out"),
        ("mod+0", "zoom reset"),
        ("mod+f", "fullscreen"),
        ("mod+m", "fit"),
        ("mod+g", "fill"),
        ("mod+p", "pin"),
        ("mod+c", "center"),
        ("mod+r", "mode resize"),
        ("alt+Tab", "focus-last"),
        ("alt+shift+Tab", "focus-last prev"),
    ];
    let desktops: Vec<(String, String)> = (1..=9)
        .flat_map(|n| {
            [(format!("mod+{n}"), format!("desktop {n}")), (format!("mod+shift+{n}"), format!("send-to-desktop {n}"))]
        })
        .collect();
    entries.extend(desktops.iter().map(|(c, a)| (c.as_str(), a.as_str())));
    table(&entries)
}

pub fn modes() -> BTreeMap<String, BTreeMap<KeyCombo, Bind>> {
    let resize = table(&[
        ("Left", "resize -40 0"),
        ("Right", "resize 40 0"),
        ("Up", "resize 0 -40"),
        ("Down", "resize 0 40"),
        ("shift+Left", "resize -10 0"),
        ("shift+Right", "resize 10 0"),
        ("shift+Up", "resize 0 -10"),
        ("shift+Down", "resize 0 10"),
        ("Escape", "mode default"),
        ("Return", "mode default"),
        ("mod+r", "mode default"),
    ]);
    BTreeMap::from([("resize".to_string(), resize)])
}

pub fn has_mode(name: &str) -> bool {
    name == "resize"
}

pub fn buttons() -> BTreeMap<MouseCombo, MouseAction> {
    [
        // the empty canvas needs no modifier
        ("canvas:left", "pan"),
        ("canvas:touchpad-scroll", "pan"),
        ("canvas:wheel", "zoom"),
        ("canvas:pinch", "zoom"),
        // anywhere, over windows too
        ("mod+left", "pan"),
        ("mod+touchpad-scroll", "pan"),
        ("mod+wheel", "zoom"),
        ("mod+pinch", "zoom"),
        ("swipe", "pan"),
        // windows
        ("alt+left", "move"),
        ("alt+right", "resize"),
        ("alt+middle", "fit"),
        ("mod+middle", "fullscreen"),
    ]
    .iter()
    .map(|(combo, action)| {
        let combo: MouseCombo = combo.parse().expect("built-in combination");
        let action = match *action {
            "pan" => MouseAction::Pan,
            "move" => MouseAction::Move,
            "resize" => MouseAction::Resize,
            "zoom" => MouseAction::Zoom,
            other => MouseAction::Action(other.parse().expect("built-in action")),
        };
        (combo, action)
    })
    .collect()
}
