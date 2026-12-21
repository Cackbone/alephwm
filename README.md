# AlephWM

A Wayland compositor for keyboard-driven work on a zoomable infinite canvas.

Every screen is its own world with its own numbered desktops, and each desktop is an
infinite canvas you pan and zoom. Windows keep their own size and are placed, snapped
and moved around freely. Focus moves in any direction and carries on to the next screen
at the edge.

**Status:** early development. It runs in a window inside another Wayland session (for
trying it out) and headless (for tests); it doesn't drive real screens yet.

## Layout

| Crate | Role |
|---|---|
| `aleph-core` | The model (screens, desktops, canvases, windows) and every behaviour rule, without any display code |
| `aleph-config` | Configuration file: parsing, defaults, validation, actions |
| `aleph-ipc` | Messages exchanged over the IPC socket, and a client |
| `alephwm` | The compositor and its command line |

## Building and trying it

```sh
cargo build --release
./target/release/alephwm --check-config      # check ~/.config/alephwm/config.toml
./target/release/alephwm                     # run in a window of the current session
```

In a window, the screens listed under `[[nested.output]]` are shown side by side, shrunk
together when the window is smaller than they are. `nested.host_output` opens the window
fullscreen on one of the host's screens instead. The main modifier is `nested.mod_key`
(Alt by default), since the host session keeps Super. Programs started from AlephWM's
bindings open inside it.

`alephwm --backend headless` runs with no display at all, for scripted tests.

### Talking to it

```sh
alephwm msg state                         # everything, as JSON
alephwm msg action focus left             # any action from the configuration
alephwm msg action desktop 2 --output DP-1
alephwm msg view --center 0,0 --zoom 0.5 --wait
alephwm msg subscribe window-opened focus-changed
alephwm msg debug unplug DP-1             # act as if a screen were unplugged
alephwm msg debug screenshot shot.png
```

From outside the session, set `ALEPHWM_SOCKET` if more than one AlephWM is running.

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
