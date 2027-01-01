#!/usr/bin/env bash
# A browser for agents on a computer without a screen, with the real shell of Sepulkit and its scripted model.
#
#   cargo build -p sepulkit-cli -p sepulkit-tests --bins
#   spikes/browser/linux.sh target/debug chrome|chromium
set -uo pipefail
programs="$(realpath "$1")"
browser="$2"
here="$(cd "$(dirname "$0")" && pwd)"
place="$(mktemp -d "$HOME/browser-try.XXXX")"
failed=0
unset DISPLAY WAYLAND_DISPLAY

export SEPULKIT_FOLDER="$place/sepulkit" SEPULKIT_PIPE="$place/pipe" SEPULKIT_HOST="$programs/sepulkit-test-host"
export SEPULKIT_TEST_PROBE="$programs/sepulkit-test-probe" SEPULKIT_TEST_REAL_TOOLS=1 COPILOT_HOME="$place/copilot"
# The commands of agents see what the host has seen when it started.
export PATH="$here/bin:$PATH" PLAYWRIGHT_CLI="$(npm root --global)/@playwright/cli/playwright-cli.js"
mkdir -p "$place/work" "$COPILOT_HOME"
cd "$place/work" || exit 1
sepulkit() { "$programs/sepulkit" "$@"; }

node "$here/page/serve.js" 4171 unseen &
page=$!
trap 'sepulkit stop-host; kill "$page"' EXIT
sleep 1

# A prompt that makes the scripted model run one command and repeat what it has returned.
script() {
  node -e '
    const [title, command, background] = process.argv.slice(1);
    const steps = [{ calls: [{ tool: "shell", arguments: { command, ...(background ? { background } : {}) } }] }, { repeat_result: true }];
    console.log(`${title}\n\`\`\`script\n${JSON.stringify(steps)}\n\`\`\``);
  ' "$@"
}
check() {
  local what="$1" wanted="$2" text="$3"
  if grep -q -- "$wanted" <<<"$text"; then echo "OK: $what"; else echo "FAILED: $what"; echo "$text"; failed=1; fi
}

sepulkit trust .
name='export PLAYWRIGHT_CLI_SESSION="$SEPULKIT_SESSION" PLAYWRIGHT_MCP_OUTPUT_DIR="${TMPDIR:-/tmp}/browser";'
open="playwright-cli open http://localhost:4171/ --browser=$browser"

echo "== Opened with an ordinary command"
begun=$SECONDS
check "it opens" "Tidewater Coffee" "$(sepulkit new --yes --folder . "$(script ordinary "$name $open")" 2>&1)"
check "it's gone with that command" "is not open" "$(sepulkit prompt last "$(script look 'playwright-cli snapshot --raw')" 2>&1)"
echo "   ($((SECONDS - begun)) s)"

echo "== Opened in the background"
begun=$SECONDS
sepulkit new --yes --folder . "$(script background "$name $open; sleep infinity" server)" >/dev/null 2>&1
for _ in $(seq 20); do
  text="$(sepulkit prompt last "$(script look "$name playwright-cli snapshot --raw")" 2>&1)"
  grep -q "is not open" <<<"$text" || break
  sleep 1
done
check "the next command sees the page" "Add Harbour" "$text"
text="$(sepulkit prompt last "$(script click "playwright-cli click \"getByRole('button', { name: 'Add Harbour' })\"; playwright-cli click \"getByRole('button', { name: 'Order' })\"; playwright-cli screenshot --filename=\"$place/after.png\"")" 2>&1)"
check "a click says what has changed" "Thank you" "$text"
check "there's a picture" "PNG image data, 1280 x 720" "$(file "$place/after.png")"
echo "   ($((SECONDS - begun)) s)"
echo "   memory of the browser and its helper: $(ps -o rss= -p "$(pgrep -d, -f 'cliDaemon.js|chrome|chromium|headless')" | awk '{ sum += $1 } END { print int(sum / 1024) }') MB, counted twice where they share it"

echo "== With our layer: opened and used in one reply, and closed"
begun=$SECONDS
layer="$(node -e '
  const call = (command, background) => ({ tool: "shell", arguments: { command, ...(background ? { background } : {}) } });
  const steps = [
    { calls: [call("browser open http://localhost:4171/", "server"), call("browser click e17; browser click \"#order\"; browser look after-order; browser close")] },
    { repeat_result: true },
  ];
  console.log(`layer\n\`\`\`script\n${JSON.stringify(steps)}\n\`\`\``);
')"
text="$(sepulkit new --yes --folder . "$layer" 2>&1)"
check "it waits, clicks and says what has changed" "Thank you" "$text"
check "it says where the picture is" "The picture is .*after-order.png" "$text"
echo "   ($((SECONDS - begun)) s)"

echo "== Stopped"
sepulkit running --stop all
sleep 2
check "nothing is left" "^nothing$" "$(left="$(pgrep -f -- 'cliDaemon.js|--headless' || true)"; echo "${left:-nothing}")"
exit "$failed"
