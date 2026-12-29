#!/usr/bin/env bash
# Downloads the official Copilot runtime from GitHub, checks it and unpacks the files that are needed.
set -euo pipefail
version=1.0.130-9
sha256=57a94c43e3283b880ef616d5d1def6787dbe48a71f792b7551036ab49ecf1864
folder="$(cd "$(dirname "$0")" && pwd)/target/runtime/$version"
archive="github-copilot-$version-linux-x64.tgz"

mkdir -p "$folder"
cd "$folder"
curl -sSfLO "https://github.com/github/copilot-cli/releases/download/v$version/$archive"
echo "$sha256  $archive" | sha256sum --check --quiet
tar -xzf "$archive" --strip-components=3 \
  package/prebuilds/linux-x64/copilot-runtime package/prebuilds/linux-x64/runtime.node
tar -xzf "$archive" --strip-components=1 package/LICENSE.md
rm "$archive"
echo "export SEPULKIT_RUNTIME='$folder/copilot-runtime'"
