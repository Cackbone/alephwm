//! A full configuration for a three-screen desk reads without error.

use std::path::Path;

use aleph_config::{Action, Config, DesktopRef, KeyCombo, WhenOutputGone};

#[test]
fn a_full_desk_configuration_reads() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/desk.toml");
    let config = Config::load(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(config.outputs.len(), 3);
    assert_eq!(config.output("eDP-1").and_then(|o| o.scale), Some(1.25));
    assert_eq!(config.nested.outputs.len(), 3);
    assert_eq!(config.hotplug.when_output_gone, WhenOutputGone::Adopt);
    let back: KeyCombo = "mod+twosuperior".parse().unwrap();
    assert_eq!(config.bindings[&back].action, Action::Desktop(DesktopRef::Back));
    // the built-in resize mode keeps its arrows next to the jklm keys added here
    let resize = &config.modes["resize"];
    assert!(resize.contains_key(&"Left".parse().unwrap()));
    assert!(resize.contains_key(&"j".parse().unwrap()));
    assert_eq!(config.scenes["showcase"].windows.len(), 3);
}
