# Measures everything that docs/gates/live-extension.md reports. It takes about 20 minutes and the
# PC has to be quiet. Build first, which also lets the virus scanner see the new programs:
#   ./measure.ps1 -Build
#   ./measure.ps1 -Out <folder> [-Linux <WSL distribution with Rust>]
param(
    [string]$Out = "$PSScriptRoot/target/measured",
    [string]$Linux,
    [int]$Swaps = 100,
    [switch]$Build
)

$release = "$PSScriptRoot/target/release"
$app = "$release/live-extension.exe"
$here = Get-Location
Set-Location $PSScriptRoot

function In-Linux([string]$Command) {
    $folder = wsl -d $Linux -- wslpath -a ($PSScriptRoot -replace '^\\\\\?\\', '' -replace '\\', '/')
    wsl -d $Linux -- bash -lc "'$folder/linux.sh' $Command"
}

# Keeps the output, and says how busy the PC was, as proof that nothing else distorted the times.
function Step([string]$Name, [scriptblock]$Command) {
    $busy = (Get-CimInstance Win32_Processor).LoadPercentage
    "`n### $Name (PC at $busy % before)" | Tee-Object -Append "$Out/report.txt"
    & $Command 2>&1 | ForEach-Object { "$_" } | Tee-Object -Append "$Out/report.txt"
}

try {
    if ($Build) {
        cargo build --release --manifest-path builder/Cargo.toml
        cargo build --release --workspace --all-targets
        cargo test --release --workspace --no-run
        foreach ($name in 'runtime', 'builder') { & "$release/examples/first_start.exe" "$release/$name.exe" 5 }
        & $app demo 3
        if ($Linux) { In-Linux 'bash -c "cargo build --release --manifest-path builder/Cargo.toml && cargo build --release -p spike-host --all-targets && cargo test --release -p spike-host -p spike-contain --no-run"' }
        return
    }

    New-Item -ItemType Directory -Force $Out | Out-Null
    Remove-Item "$Out/*" -Force
    Step 'The whole path, with real clicks' { & $app check }
    Step 'Panel on screen, no swaps' { & $app run --label still --swaps $Swaps --still on --out "$Out/still.json" }
    Step 'Typical panel' { & $app run --label typical --swaps $Swaps --out "$Out/typical.json" }
    Step 'Most expensive panel the limits allow' { & $app run --label largest --panel largest --swaps $Swaps --out "$Out/largest.json" }
    Step 'Hostile extensions' { & $app hostile --label hostile --out "$Out/hostile.json" }
    Step 'Panel on screen, no swaps, again' { & $app run --label still-2 --swaps $Swaps --still on --out "$Out/still-2.json" }
    Step 'Typical panel, again' { & $app run --label typical-2 --swaps $Swaps --out "$Out/typical-2.json" }
    Step 'What parts cost to draw' { & "$release/examples/draw.exe" }
    Step 'Memory, calls and swaps without a window' { & "$release/examples/costs.exe" }
    Step 'Starting a process' { foreach ($name in 'runtime', 'builder') { $name; & "$release/examples/first_start.exe" "$release/$name.exe" 10 } }
    Step 'Speed of the engine' { & "$release/examples/script.exe" crates/runtime/examples/speed.js }
    if (Get-Command node -ErrorAction SilentlyContinue) {
        Step 'The same in Node' { node --version; node crates/runtime/examples/speed.js }
    }
    Step 'Containment' { cargo test --release -p spike-contain --test limits -- --nocapture --test-threads 1 }
    Step 'End to end' { cargo test --release -p spike-host --test life -- --nocapture --test-threads 1 }
    if ($Linux) {
        Step 'Linux: memory, calls and swaps' { In-Linux 'cargo run --release -p spike-host --example costs' }
        Step 'Linux: containment' { In-Linux './test-on-linux.sh spike-contain limits' }
        Step 'Linux: end to end' { In-Linux './test-on-linux.sh spike-host life' }
    }
} finally {
    Set-Location $here
}
