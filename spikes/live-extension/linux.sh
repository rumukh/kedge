#!/usr/bin/env bash
# Copies the spikes into the Linux home folder and runs a command there. Building across the
# Windows file system would be slow. The window is only for Windows, so name the packages to build.
#   wsl -d sepulkit-linux -- bash -lc '<repo>/spikes/live-extension/linux.sh cargo test --release -p spike-host'
set -euo pipefail
from=$(dirname "$(dirname "$(readlink -f "$0")")")
to=~/sepulkit-spikes
mkdir -p "$to"
tar -C "$from" --exclude=target -cf - live-extension typing-streaming | tar -C "$to" -xf -
cd "$to/live-extension"
exec "$@"
