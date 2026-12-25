#!/usr/bin/env bash
# Copies the spike into the Linux home folder and runs a command there. Building across the
# Windows file system would be slow.
#   wsl -d kedge-linux -- bash -lc '<repo>/spikes/live-extension/linux.sh cargo test --release'
set -euo pipefail
from=$(dirname "$(readlink -f "$0")")
to=~/live-extension
mkdir -p "$to"
tar -C "$from" --exclude=./target -cf - . | tar -C "$to" -xf -
cd "$to"
exec "$@"