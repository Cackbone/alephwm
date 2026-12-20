# AlephWM

A Wayland compositor for keyboard-driven work on a zoomable infinite canvas.

Every screen is its own world with its own numbered desktops, and each desktop is an
infinite canvas you pan and zoom. Windows keep their own size and are placed, snapped
and moved around freely. Focus moves in any direction and carries on to the next screen
at the edge.

**Status:** early development, not usable yet.

## Layout

| Crate | Role |
|---|---|
| `aleph-core` | The model (screens, desktops, canvases, windows) and every behaviour rule, without any display code |
| `aleph-config` | Configuration file: parsing, defaults, validation, actions |
| `aleph-ipc` | Messages exchanged over the IPC socket, and a client |
| `alephwm` | The compositor and its command line |

## Building

```sh
cargo build --release
./target/release/alephwm --check-config
```

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
