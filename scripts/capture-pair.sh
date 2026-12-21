#!/bin/sh
# Captures the GPUI app (`vela`) and the Rune app (`vela-rune`) in the same
# VELA_DEV_* state and window size on Hyprland, one after the other, and
# writes <name>-gpui.png, <name>-rune.png and <name>-pair.png (side by side).
#
#   scripts/capture-pair.sh <name> <width> [VAR=value ...]
#
# Environment:
#   VELA_GPUI_BIN, VELA_RUNE_BIN  binaries (default $CARGO_TARGET_DIR/release/…)
#   VELA_CAPTURE_DIR              output directory (default /var/tmp/vela-rune-captures)
#   VELA_CAPTURE_CONFIG           a configuration directory copied fresh for each app
#   VELA_CAPTURE_HEIGHT           window height (default 700)
#   VELA_CAPTURE_WAIT             seconds to wait before grabbing (default 4)
#   VELA_CAPTURE_WORKSPACE        Hyprland workspace (default 3)
#   VELA_CAPTURE_POINTER          optional `vptr` program (wlr virtual pointer) used
#                                 to park the pointer outside the window
#
# Both apps set the `vela` app id, so they run one at a time. Build both with
# `cargo build --release --features dev -p vela-app -p vela-rune` first.
set -eu

[ $# -ge 2 ] || { sed -n '2,20p' "$0"; exit 2; }
name=$1 width=$2
shift 2

target=${CARGO_TARGET_DIR:-target}
gpui=${VELA_GPUI_BIN:-$target/release/vela}
rune=${VELA_RUNE_BIN:-$target/release/vela-rune}
out=${VELA_CAPTURE_DIR:-/var/tmp/vela-rune-captures}
height=${VELA_CAPTURE_HEIGHT:-700}
wait=${VELA_CAPTURE_WAIT:-4}
workspace=${VELA_CAPTURE_WORKSPACE:-3}
mkdir -p "$out"
work=$(mktemp -d /tmp/vela-capture.XXXXXX)
trap 'rm -rf -- "$work"' EXIT

grab() { # <app> <binary>
    app=$1 bin=$2
    shift 2
    config="$work/config-$app"
    mkdir -p "$config"
    if [ -n "${VELA_CAPTURE_CONFIG:-}" ]; then
        cp -R "$VELA_CAPTURE_CONFIG"/. "$config"/
    fi
    run="$work/run-$app.sh"
    {
        echo '#!/bin/sh'
        echo "export VELA_CONFIG_DIR='$config' VELA_DEV_EDITOR=none VELA_DEV_WINDOW_WIDTH=$width"
        for assignment in "$@"; do
            printf "export %s='%s'\n" "${assignment%%=*}" "${assignment#*=}"
        done
        echo "exec '$bin' >'$out/$name-$app.log' 2>&1"
    } >"$run"
    chmod +x "$run"
    hyprctl dispatch "hl.dsp.focus({ workspace = \"$workspace\" })" >/dev/null
    sleep 0.4
    hyprctl dispatch "hl.dsp.exec_cmd(\"$run\", { workspace = \"$workspace\", float = true, size = {$width, $height}, move = {0, 80} })" >/dev/null
    sleep "$wait"
    if [ -n "${VELA_CAPTURE_POINTER:-}" ]; then
        "$VELA_CAPTURE_POINTER" 1536 864 abs 1500 850 sleep 300 || true
    fi
    geometry=$(hyprctl clients -j | python3 -c "
import json, sys
c = [c for c in json.load(sys.stdin) if c['class'] == 'vela'][0]
print('%d,%d %dx%d' % (c['at'][0], c['at'][1], c['size'][0], c['size'][1]))")
    grim -g "$geometry" "$out/$name-$app.png"
    hyprctl dispatch 'hl.dsp.window.close({ window = "class:^vela$" })' >/dev/null
    sleep 1.5
}

grab gpui "$gpui" "$@"
grab rune "$rune" "$@"
hyprctl dispatch 'hl.dsp.focus({ workspace = "1" })' >/dev/null
magick "$out/$name-gpui.png" "$out/$name-rune.png" -background '#808080' -splice 8x0 +append \
    "$out/$name-pair.png"
echo "$out/$name-pair.png"
