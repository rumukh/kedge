#!/usr/bin/env bash
# Runs a test the way a plain shell would start the host, and then the way a systemd user service
# would. Only the second gives the host control groups to work with.
#   ./linux.sh ./test-on-linux.sh spike-host life
set -uo pipefail
cargo build --release --manifest-path builder/Cargo.toml --color never 2>&1 | tail -1
test=$(cargo test --release -p "$1" --test "$2" --no-run --color never 2>&1 | tee /dev/stderr |
    grep -o "target/[^)]*/$2-[0-9a-f]*")
echo "=== without control groups"
"$test" --nocapture --test-threads 1 2>&1 | grep -v '^$'
echo "=== with control groups"
systemd-run --user --scope --quiet -p Delegate=yes "$test" --nocapture --test-threads 1 2>&1 | grep -v '^$'
