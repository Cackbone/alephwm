# AlephWM

A Wayland compositor for keyboard-driven work on a zoomable infinite canvas.

Every screen is its own world with its own numbered desktops, and each desktop is an
infinite canvas you pan and zoom. Windows keep their own size and are placed, snapped
and moved around freely. Focus moves in any direction and carries on to the next screen
at the edge.

**Status:** young, and in daily use as a main window manager. It drives real screens
(from a text console or as a login session), runs in a window inside another Wayland
session for trying it out, and headless for tests. Lock screens, idle daemons,
screenshots, screen recording and sharing (whole screens or single windows), bar modules
for desktops and windows, and scenes (groups of windows opened together, each in its
place) work. The view and windows animate: opening, moving and closing.

## Layout

| Crate | Role |
|---|---|
| `aleph-core` | The model (screens, desktops, canvases, windows) and every behaviour rule, without any display code |
| `aleph-config` | Configuration file: parsing, defaults, validation, actions |
| `aleph-ipc` | Messages exchanged over the IPC socket, and a client |
| `alephwm` | The compositor and its command line |

## Installing

- **Arch Linux:** the package `alephwm-git` builds the latest commit and installs the
  login session. It isn't on the AUR yet; build it from its `PKGBUILD`:
  `cd packaging/aur/alephwm-git && makepkg -si`.
- **Nix:** `nix run github:Cackbone/alephwm` tries it. On NixOS, add the flake as an input
  and enable its module, which also lists AlephWM at the login screen:

  ```nix
  # flake.nix: inputs.alephwm.url = "github:Cackbone/alephwm";
  imports = [ inputs.alephwm.nixosModules.default ];
  programs.alephwm.enable = true;
  ```

- **Binaries:** each release has a Linux build (built on Arch Linux, so it needs the
  same library versions): `alephwm` goes in `/usr/local/bin`, and
  `sudo resources/install.sh` adds the login session.
- **From source:** below.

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

As a login session, listed by the display manager next to the others:

```sh
cargo install --locked --path crates/alephwm   # alephwm in ~/.cargo/bin
sudo resources/install.sh                       # the login session entry
```

`resources/install.sh` installs `alephwm-session` in `/usr/local/bin/`, `alephwm.desktop`
in `/usr/share/wayland-sessions/` and `alephwm-portals.conf` (screen sharing through
xdg-desktop-portal-wlr) in `/usr/share/xdg-desktop-portal/`. The wrapper goes through a
login shell for the usual environment (so `alephwm` must be on that shell's `PATH`),
waits until the login screen has let go of the screens, then runs `alephwm --session`,
which also tells D-Bus services and systemd user units about the session
(`WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP=alephwm`, …).

Screens are set up from `[[output]]` sections, matched by connector name (`DP-1`,
`HDMI-A-2`, `eDP-1`, as the kernel names them). A reload moves and rescales the screens
plugged in; a new mode or rotation applies when the screen is plugged in again:

```toml
[[output]]
name = "eDP-1"
mode = "1920x1080@60"     # default: the screen's preferred mode
position = [4480, 180]    # default: right of the others
scale = 1.25
```

One GPU draws and drives the screens: the boot display's, or `ALEPHWM_DRM_DEVICE`
(e.g. `/dev/dri/card1`). Only that GPU's EGL driver is loaded; apps keep access to all.
The pointer comes from the cursor theme in `XCURSOR_THEME` and `XCURSOR_SIZE`.
`power-off-monitors` turns the screens off until the next input (for an idle daemon:
`swayidle timeout 600 'alephwm msg action power-off-monitors'`).

## Configuration

`~/.config/alephwm/config.toml` (or `-c FILE`). `alephwm --check-config` checks it and
reports errors with their line; `reload-config` (Mod+Shift+C) applies it without
restarting. Everything has a default, so an empty file works.

```toml
mod_key = "super"                 # what `mod` means in bindings
autostart = ["waybar", "mako"]    # run once the screens exist

[input.keyboard]
layout = "fr"

[windows]
placement = "spiral"              # or "near-focus", "center", "cursor"

[focus]
on_close = "previous"             # or "nearest", "none"

[bindings]
"mod+Return" = "spawn kitty"
"mod+ampersand" = "desktop 1"     # keys by their name in the layout (AZERTY &)
"mod+q" = "none"                  # remove a built-in binding

[mode.resize]                     # a binding mode, entered with `mode resize`
"j" = "resize -40 0"
"Escape" = "mode default"

[buttons]                         # mouse: `canvas:` on empty canvas, `window:` on windows
"canvas:left" = "pan"
"mod+wheel" = "zoom"
"alt+left" = "move"

[[window_rule]]
app_id = "/^(pavucontrol|nm-connection-editor)$/"   # exact text, or /regex/
size = [900, 600]

[[window_rule]]
app_id = "org.keepassxc.KeePassXC"
hide_from_capture = true          # a dark block in screenshots, recordings and shares

[[output]]
name = "eDP-1"
scale = 1.25
```

Other sections: `[view]` (zoom limits, pan step, `animation_ms` for the view and
windows, 0 for none), `[snap]` (gap between windows),
`[hotplug]` (what an unplugged screen's desktops do), `[decorations]` (borders),
`[[layer_rule]]` (by namespace: `blur = true` and `corner_radius` frost what's behind a
translucent bar, `hide_from_capture` keeps e.g. notifications out of captures), `[nested]`
(running in a window) and `include = [...]` for other files.
`alephwm msg binds` lists the bindings in effect.

### Actions

Bound to keys, mouse buttons, or run with `alephwm msg action …`:

| Action | Does |
|---|---|
| `spawn CMD` | run a shell command |
| `close`, `quit`, `reload-config` | close the focused window; leave AlephWM; reload the configuration |
| `focus left\|right\|up\|down` | the nearest window that way; at the screen's edge, on to the next screen |
| `focus-last [prev]` | the previously focused window; from a binding like Alt+Tab, pressing again while Alt is held goes further back (`prev`: the other way), and letting go of Alt settles there |
| `focus-output left\|…\|NAME` | another screen |
| `move DIR [PX]` | nudge the focused window |
| `resize DW DH [ANCHOR]`, `set-size W H [ANCHOR]` | change its size, keeping `top-left` (default), `center`, `bottom-right`… in place |
| `fit`, `fill`, `fullscreen` | toggles: fill the usable area; grow into the free space; fullscreen |
| `pin` | toggle: stay on the screen, on every desktop |
| `center` | centre the view on the focused window |
| `desktop N`, `desktop back\|next\|prev` | the screen's desktop N (its current one again: back to the previous) |
| `send-to-desktop N`, `send-to-output DIR\|NAME` | move the focused window there |
| `overview` | toggle: frame every window of the desktop |
| `home` | the canvas origin; again, back to where the view was |
| `zoom in\|out\|reset\|LEVEL`, `pan DIR [PX]` | move the view |
| `mode NAME` | enter a binding mode (`mode default` leaves) |
| `scene load NAME [VAR=VALUE …]`, `scene close NAME` | open a [scene](#scenes); close its windows |
| `scene save NAME [relative]` | write the focused screen's desktop as a scene |
| `power-off-monitors`, `power-on-monitors` | screens off until the next input, or back on |
| `none` | nothing (removes a built-in binding) |

## Scenes

A scene is a group of windows opened together, each straight into its place: a
workspace for a project, a dashboard on a side screen, a set of terminals. Write one per
file in `~/.config/alephwm/scenes/NAME.toml` (or inline as `[scene.NAME]` in the
configuration), then open it with `scene load NAME` from a binding, from
`alephwm msg action`, or at start with `autoload = true`.

```toml
# ~/.config/alephwm/scenes/dev.toml
output = "focused"         # "focused" (default), "cursor" or a screen's name
desktop = "empty"          # "current" (default), a number, or the first "empty" one
anchor = "view"            # positions from: the view's centre (default), the "canvas"
                           # origin, the "focused" window, or "free" (placed like a new window)
when_occupied = "beside"   # windows already there: "beside" (default), "overlap",
                           # "move-aside", or "empty-desktop"
view = "fit"               # "keep" (default), "fit" the scene, or { center = [x, y], zoom = z }
focus = "editor"           # which window gets the focus (by name)

[[window]]
name = "editor"
app_id = "emacs"           # an open emacs is moved here instead of starting another
command = "emacs {dir}"    # {dir} comes from `scene load dev dir=~/code/project`
rect = [-900, -500, 1100, 1000]

[[window]]
name = "shell"
command = "kitty --directory {dir}"
beside = { of = "editor", side = "right" }   # sized by the app, placed when it opens

[[window]]
command = "kitty --directory {dir}"
beside = { of = "shell", side = "below", align = "end" }
size = [600, 400]
```

Each window has either a `rect` (`[x, y, width, height]`), an `at` corner with an
optional `size`, or goes `beside` another window of the scene: `side` is `right`,
`left`, `below` or `above`, `align` is `start`, `center` or `end`, with the
configured gap between them. Without a size, the app picks its own.

- Windows get their size before their first frame and their place as they open, so
  nothing appears elsewhere and jumps.
- With `app_id` (and optionally `title`), a matching open window is moved into the
  scene instead of starting a new one; `reuse = false` always starts new ones, for
  templates like "two more terminals".
- `when_output_gone = "close"` closes the scene's windows once its screen stays
  unplugged; an autoloaded scene on a named screen opens again when the screen comes
  back.
- `scene close NAME` closes the windows the scene opened or took.

`scene save NAME` writes the focused screen's current desktop to `scenes/NAME.toml`:
the screen, the desktop, the view and each window's place, app id and start command
(the previous file is kept as `NAME.toml.old`). Loading it puts everything back where
it was. Saving over an existing scene only updates where its windows are: its other
settings (`autoload`, `when_output_gone`, `focus`…) and window names stay. With `relative`, positions are kept around the view's centre and the scene
opens on whichever screen and desktop has the focus. The file is plain TOML, ready to
edit: add names, `beside`, variables.

## Talking to it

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

### Capturing a single window

Capture tools can take one window instead of a screen (ext-image-copy-capture with
ext-foreign-toplevel-list). The window is drawn on its own at its real size wherever it
is: on another desktop, panned away, zoomed out or covered by others. Each window's
`identifier` in `alephwm msg state` names it, and `on_screen` says where it shows.

```sh
grim -T "$(alephwm msg focused | jq -r .focused.identifier)" window.png
```

For screen sharing (browsers, Discord, OBS through xdg-desktop-portal-wlr),
`resources/share-chooser.sh` lets you click a window to share just it, or empty space to
share a whole screen; its header shows the portal setting.

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
