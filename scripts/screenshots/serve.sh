#!/usr/bin/env bash
# Starts the two local test servers the App Store screenshots connect to, showing made-up
# content: web-01's SSH session (greeting.txt) on 127.0.0.1:2222, and Studio's desktop
# (desktop.html, rendered with Chrome) over VNC on 127.0.0.1:5959. Ctrl-C stops both.
# Then launch a debug build with the demo vault, as README.md says.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/build/screenshots"
mkdir -p "$out"

cargo build --locked -q --manifest-path "$root/Cargo.toml" \
  -p halo-ssh-testserver -p halo-vnc-testserver --bins

chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
"$chrome" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
  --user-data-dir="$out/chrome-profile" --window-size=1920,1080 \
  --screenshot="$out/desktop.png" "file://$here/desktop.html" 2>/dev/null
swift "$here/to-bgrx.swift" "$out/desktop.png" "$out/desktop.bgrx" >/dev/null

"$root/target/debug/test-sshd" --port 2222 --greeting "$here/greeting.txt" &
"$root/target/debug/test-vncd" --port 5959 --picture "$out/desktop.bgrx" 1920x1080 &
trap 'kill $(jobs -p) 2>/dev/null' EXIT
wait
