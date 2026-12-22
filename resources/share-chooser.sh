#!/bin/sh
# A screen-sharing chooser for xdg-desktop-portal-wlr in AlephWM: the screens dim; click a
# window to share just that window, or empty space to share the whole screen. Esc cancels.
# In ~/.config/xdg-desktop-portal-wlr/alephwm:
#   [screencast]
#   chooser_type = simple
#   chooser_cmd = /path/to/share-chooser.sh
# Arguments are passed to slurp (colours, border width). Needs alephwm, jq and slurp.
alephwm msg state |
    jq -r '.state.windows[] | select(.on_screen and .identifier)
        | "\(.on_screen[0] | floor),\(.on_screen[1] | floor) \(.on_screen[2] | floor)x\(.on_screen[3] | floor) window:\(.identifier)"' |
    slurp -r -o -f '%l|%o' "$@" |
    {
        IFS='|' read -r label output # slurp ends without a newline: read still fills them
        case $label in
            window:?*) echo "Window: ${label#window:}" ;;
            *) [ -n "$output" ] && echo "Monitor: $output" ;;
        esac
    }
