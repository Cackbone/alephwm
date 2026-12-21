# AlephWM

A Wayland compositor for keyboard-driven work on a zoomable infinite canvas.

Every screen is its own world with its own numbered desktops, and each desktop is an
infinite canvas you pan and zoom. Windows keep their own size and are placed, snapped
and moved around freely. Focus moves in any direction and carries on to the next screen
at the edge.

**Status:** early development, not yet a daily driver. It drives real screens (from a
text console or as a login session), runs in a window inside another Wayland session for
trying it out, and headless for tests. Lock screens, idle daemons, screenshots, screen
recording and bar modules for desktops and windows work; animations don't yet.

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
bindings open inside it. The top-level `autostart` doesn't run in a window, since the host
session already runs its daemons; `nested.autostart` lists what to start there instead
(a bar, say).

`alephwm --backend headless` runs with no display at all, for scripted tests.

### On the screens

Started from a text console (Ctrl+Alt+F3, log in, run `alephwm`), AlephWM drives the
screens itself. Ctrl+Alt+F1…F12 switch to another console and back. Logs also go to
`~/.local/state/alephwm/alephwm.log` (the previous run's in `alephwm.log.old`).

As a login session, install `resources/alephwm-session` in `/usr/local/bin/` and
`resources/alephwm.desktop` in `/usr/share/wayland-sessions/`. The wrapper goes through a
login shell for the usual environment, then runs `alephwm --session`, which also tells
D-Bus services and systemd user units about the session (`WAYLAND_DISPLAY`,
`XDG_CURRENT_DESKTOP=alephwm`, …).
`resources/alephwm-portals.conf` picks the desktop portals (screen sharing through
xdg-desktop-portal-wlr); install it in `/usr/share/xdg-desktop-portal/`.

Screens are set up from `[[output]]` sections, matched by connector name (`DP-1`,
`HDMI-A-2`, `eDP-1`, as the kernel names them):

```toml
[[output]]
name = "eDP-1"
mode = "1920x1200@60"     # default: the screen's preferred mode
position = [4480, 180]    # default: right of the others
scale = 1.25
```

One GPU draws and drives the screens: the boot display's, or `ALEPHWM_DRM_DEVICE`
(e.g. `/dev/dri/card1`). Only that GPU's EGL driver is loaded; apps keep access to all.
The pointer comes from the cursor theme in `XCURSOR_THEME` and `XCURSOR_SIZE`.
`power-off-monitors` turns the screens off until the next input (for an idle daemon:
`swayidle timeout 600 'alephwm msg action power-off-monitors'`).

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
