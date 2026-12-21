#!/bin/sh
# Installs the AlephWM login session, so display managers (LightDM, GDM, SDDM…) list it:
#   sudo resources/install.sh
# The alephwm program itself must be on the PATH of a login shell, for example
#   cargo install --locked --path crates/alephwm        (~/.cargo/bin)
# or a copy of target/release/alephwm in /usr/local/bin.
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" -eq 0 ] || { echo "run it with sudo" >&2; exit 1; }
PREFIX=${PREFIX:-/usr/local}
install -Dm755 alephwm-session "$PREFIX/bin/alephwm-session"
install -Dm644 alephwm.desktop /usr/share/wayland-sessions/alephwm.desktop
install -Dm644 alephwm-portals.conf /usr/share/xdg-desktop-portal/alephwm-portals.conf
echo "AlephWM is now listed at the login screen."
