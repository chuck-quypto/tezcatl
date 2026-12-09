#!/usr/bin/env bash
# Usage: scripts/linux-smoke.sh path/to/Tezcatl_<version>_amd64.deb
# Installs the package on this machine (a throwaway CI runner), then checks the CLI is on PATH and
# the app starts, creates its data folder and keeps running under a virtual display.
set -euo pipefail
sudo apt-get install -y --no-install-recommends "$(realpath "$1")" xvfb
test "$(command -v tezcatl-cli)" = /usr/bin/tezcatl-cli
tezcatl-cli --help | grep -q tezcatl-cli
data="${XDG_DATA_HOME:-$HOME/.local/share}/net.chuckdudley.tezcatl"
Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
display=$!
trap 'kill "$display" 2>/dev/null || true' EXIT
# Xvfb starts in the background; GTK fails if the app connects before the display is up.
for _ in $(seq 30); do
  [ -S /tmp/.X11-unix/X99 ] && break
  kill -0 "$display" 2>/dev/null || { echo "::error::Xvfb exited before the display was ready"; exit 1; }
  sleep 1
done
test -S /tmp/.X11-unix/X99 || { echo "::error::Xvfb display :99 was not ready within 30 seconds"; exit 1; }
DISPLAY=:99 tezcatl &
app=$!
for _ in $(seq 60); do
  [ -d "$data" ] && break
  kill -0 "$app" 2>/dev/null || { wait "$app" || true; echo "::error::Tezcatl exited before it was ready"; exit 1; }
  sleep 1
done
test -d "$data" || { echo "::error::Tezcatl did not create $data within 60 seconds"; kill "$app"; exit 1; }
sleep 5
kill -0 "$app" 2>/dev/null || { echo "::error::Tezcatl exited after starting"; exit 1; }
kill "$app"; wait "$app" 2>/dev/null || true
echo "PASS installed the package; tezcatl-cli is on PATH and the app starts and stays up"
