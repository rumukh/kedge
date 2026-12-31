#!/bin/bash
# Does with the archive for Linux what people do, on a computer that has never seen Sepulkit: install,
# change to the next release, go back, and remove it all. With `--service`, systemd looks after it,
# as docs/server.md says.
#
# It installs Sepulkit for real, so only CI runs it, see `.github/workflows/release.yml`.
#
#     test.sh FOLDER FIRST NEXT [--service]
#
# In the folder, `first` and `next` have everything of the two releases. If there's another one called
# `before`, that's the last one that people have, and this starts with it.
set -euo pipefail
[ -n "${CI:-}" ] || { echo "This installs and removes Sepulkit for real. Only CI should do that."; exit 1; }

folder=$(realpath "$1") first=$2 next=$3 service=${4:-}
data=$HOME/.local/share/sepulkit
export PATH=$HOME/.local/bin:$PATH

say() { echo "$(date +%T) $*"; }
is() { if "${@:2}"; then say "- $1"; else say "This isn't true: $1"; exit 1; fi; }
until_it() {
    for _ in $(seq 1 600); do
        if "${@:2}" > /dev/null 2>&1; then say "- $1"; return; fi
        sleep 0.2
    done
    say "This doesn't happen: $1"
    exit 1
}
runs() { sepulkit versions | grep -Eq "^\* $1( |\$)" && ! sepulkit versions | grep -q probation; }
says() { grep -q "$1" <<< "$("${@:2}" 2>&1)"; }
fails() { ! "$@"; }
has_group() {
    local host
    host=$(sepulkit status --json | sed -n 's/^ *"process": \([0-9]*\).*/\1/p' | head -n 1)
    grep -q '/sepulkit-.*\.scope' "/proc/$host/cgroup"
}
# Nobody is signed in here, so there's no model that could answer. But most people come with sessions
# of Copilot. This one is made up.
session=0a1b2c3d-0000-4000-8000-000000000001
use_copilot() {
    local place=~/.copilot/session-state/$session time='"timestamp":"2026-12-01T10:00:00.000Z","parentId":null'
    mkdir -p "$place"
    printf 'id: %s\ncwd: %s\nclient_name: github/cli\nname: From before\n' $session ~ > "$place/workspace.yaml"
    {
        echo '{"type":"session.start","data":{"selectedModel":"m-1"},"id":"'$session'",'"$time"'}'
        echo '{"type":"user.message","data":{"content":"Hello?","attachments":[]},"id":"'${session/%1/2}'",'"$time"'}'
        echo '{"type":"assistant.message","data":{"content":"Hello!","model":"m-1","toolRequests":[]},"id":"'${session/%1/3}'",'"$time"'}'
    } > "$place/events.jsonl"
}
unpacked() {
    rm -rf ~/download && mkdir ~/download
    tar -xzf "$folder/$1/sepulkit-linux-x86_64.tar.gz" -C ~/download
    echo ~/download/*
}
show() {
    say "FAILED"
    sepulkit versions || true
    tail -n 60 "$data"/logs/*.log 2> /dev/null || true
    [ -z "$service" ] || journalctl --user -u sepulkit-host.service --no-pager | tail -n 60 || true
}
trap show ERR EXIT

say "== Sepulkit $first gets onto $(. /etc/os-release && echo "$PRETTY_NAME")"
before=$(ls -A ~)
use_copilot
if [ -d "$folder/before" ]; then
    last=$(sed -n 's/^ *"number": "\(.*\)",$/\1/p' "$folder/before/latest.json")
    say "People have $last"
    "$(unpacked before)"/sepulkit install
    until_it "$last runs" runs "$last"
fi
"$(unpacked first)"/sepulkit install
rm -r ~/download
until_it "$first runs" runs "$first"
is "a shell finds it" says sepulkit sepulkit --version
sepulkit import
# From now on, it's only in Sepulkit.
rm -r ~/.copilot
is "it has the session of Copilot" says "$session" sepulkit list --json

if [ -n "$service" ]; then
    say "== systemd looks after it"
    sepulkit service install
    until_it "the service runs" systemctl --user is-active --quiet sepulkit-host.service
    until_it "$first runs" runs "$first"
fi

say "== The next one"
cd "$folder/next"
python3 -m http.server 8123 --bind 127.0.0.1 > /dev/null 2>&1 &
server=$!
cd
export SEPULKIT_RELEASES=http://127.0.0.1:8123
until_it "it finds the next one" says "Sepulkit $next is there" sepulkit update --check
sepulkit update
until_it "$next runs" runs "$next"
[ -z "$service" ] || is "its host has a control group of its own" has_group
is "it isn't replaced by an earlier one" fails "$(unpacked first)"/sepulkit install
rm -r ~/download
sepulkit versions back
until_it "$first runs again" runs "$first"
say "== The user tries it once more"
sepulkit update
kill $server
until_it "$next runs again" runs "$next"
sepulkit versions back
until_it "the last one is still $first" runs "$first"
is "the session is still there" says "$session" sepulkit list --json
[ -z "$service" ] || is "it's still a service" systemctl --user is-active --quiet sepulkit-host.service

say "== It goes, and what the user has done stays"
sepulkit uninstall --yes
is "nothing runs any more" fails pgrep -u "$(id -u)" -f "$data"
is "there's no program left" test ! -e ~/.local/bin/sepulkit -a ! -e "$data/versions" -a ! -e "$data/bin"
is "the sessions are" test -d "$data/sessions"
[ -z "$service" ] || is "there's no service" test ! -e ~/.config/systemd/user/sepulkit-host.service

say "== It comes back, and goes with everything"
"$(unpacked next)"/sepulkit install
rm -r ~/download
is "the session is there again" says "Hello!" sepulkit show $session
sepulkit uninstall --yes --with-data
rmdir ~/.local/bin ~/.local/share 2> /dev/null || true
rmdir ~/.local ~/.config/systemd/user ~/.config/systemd 2> /dev/null || true
is "nothing is left in Sepulkit's folder" test ! -e "$data"
say "in the home folder: before [$(echo $before)], after [$(ls -A ~ | xargs)]"
trap - ERR EXIT
say "All is well."
