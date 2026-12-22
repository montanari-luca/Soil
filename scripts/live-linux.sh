#!/bin/sh
# Runs the live tests on a virtual X11 screen, so they don't touch your own desktop.
# Needs the packages in linux-packages.txt and linux-live-packages.txt.
set -eu
cd "$(dirname "$0")/.."
cargo build --tests --bins
exec env -u WAYLAND_DISPLAY XDG_SESSION_TYPE=x11 SOIL_LIVE=1 CI="${CI:-1}" \
    xvfb-run --auto-servernum --server-args="-screen 0 1280x800x24" \
    sh -c 'openbox & sleep 1; cargo test --test live'
