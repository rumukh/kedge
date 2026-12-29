# Downloads the official Copilot runtime from GitHub, checks it and unpacks the files that are needed.
$ErrorActionPreference = 'Stop'
$version = '1.0.130-9'
$sha256 = '3048b889626e950fbd40945ccfa628055603ba329a642dd09dabb6bfac60144d'
$folder = Join-Path $PSScriptRoot "target\runtime\$version"
$archive = Join-Path $folder "github-copilot-$version-win32-x64.tgz"

New-Item -ItemType Directory -Force $folder | Out-Null
curl.exe -sSfL -o $archive "https://github.com/github/copilot-cli/releases/download/v$version/$(Split-Path $archive -Leaf)"
if ($LASTEXITCODE) { throw 'The download failed.' }
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne $sha256) { throw 'The checksum is wrong.' }
tar.exe -xzf $archive -C $folder --strip-components=3 package/prebuilds/win32-x64/copilot-runtime.exe package/prebuilds/win32-x64/runtime.node
tar.exe -xzf $archive -C $folder --strip-components=1 package/LICENSE.md
Remove-Item $archive
"`$env:SEPULKIT_RUNTIME = '$folder\copilot-runtime.exe'"
