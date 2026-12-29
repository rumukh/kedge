# Measures everything that docs/gates/live-extension.md reports, in about 15 minutes. The PC has to be
# quiet and unlocked. For the first 12 minutes a window stays at the top left of the screen. It never
# takes the focus, but nothing may cover it. Build first, which opens no window and also lets the
# virus scanner see the new programs:
#   ./measure.ps1 -Build [-Linux <name>]
#   ./measure.ps1 -Out <folder> [-Linux <name>] [-Tsc <path>] [-NoWindow]
param(
    [string]$Out = "$PSScriptRoot/target/measured",
    # A WSL distribution with Rust, to measure there too.
    [string]$Linux,
    # The tsc.exe of typescript@7.1.2, to compare the time for one check.
    [string]$Tsc,
    [int]$Swaps = 100,
    [switch]$Build,
    # Leaves out everything that needs a window.
    [switch]$NoWindow
)

$release = "$PSScriptRoot/target/release"
$app = "$release/live-extension.exe"
$here = Get-Location
Set-Location $PSScriptRoot

# Through a file, because WSL sometimes loses the last lines a program prints.
function In-Linux([string]$Command) {
    $spike, $results = $PSScriptRoot, (Resolve-Path $Out).ProviderPath | ForEach-Object {
        wsl -d $Linux -- wslpath -a ($_ -replace '^\\\\\?\\', '' -replace '\\', '/')
    }
    wsl -d $Linux -- bash -lc "'$spike/linux.sh' $Command > '$results/linux.txt' 2>&1"
    Get-Content "$Out/linux.txt"
    Remove-Item "$Out/linux.txt"
}

# How busy the PC is, as proof that nothing else distorted the times.
function Get-Load {
    $counters = '\Processor(_Total)\% Processor Time', '\GPU Engine(*engtype_3D)\Utilization Percentage'
    $samples = (Get-Counter $counters -ErrorAction SilentlyContinue).CounterSamples
    $cpu = ($samples | Where-Object Path -like '*processor(*').CookedValue
    $gpu = ($samples | Where-Object Path -like '*gpu engine*' | Measure-Object CookedValue -Sum).Sum
    'CPU {0:N0} %, GPU {1:N0} %' -f $cpu, $gpu
}

function Step([string]$Name, [scriptblock]$Command) {
    "`n### $(Get-Date -Format HH:mm:ss) $Name ($(Get-Load) before)" | Tee-Object -Append "$Out/report.txt"
    & $Command 2>&1 | ForEach-Object { "$_" } |
        Where-Object { $_ -notmatch '^\s+(Compiling|Finished|Running|Blocking) ' } |
        Tee-Object -Append "$Out/report.txt"
}

function Run-Window([string]$Label, [string[]]$Options) {
    & $app run --label $Label --swaps $Swaps @Options --out "$Out/$Label.json" --samples "$Out/$Label.csv"
}

try {
    New-Item -ItemType Directory -Force $Out | Out-Null
    if ($Build) {
        cargo build --release --manifest-path builder/Cargo.toml
        cargo build --release --workspace --all-targets
        cargo test --release --workspace --no-run
        foreach ($name in 'runtime', 'builder') { & "$release/examples/first_start.exe" "$release/$name.exe" 5 }
        & $app help
        & "$release/examples/costs.exe" memory
        if ($Linux) { In-Linux 'bash -c "cargo build --release --manifest-path builder/Cargo.toml && cargo build --release -p spike-host --all-targets && cargo test --release -p spike-host -p spike-contain --no-run"' }
        return
    }

    Remove-Item "$Out/*" -Force
    if (-not $NoWindow) {
        Step 'The whole path, with real clicks' { & $app check }
        if ($LASTEXITCODE) {
            'The check failed, so nothing else was measured.' | Tee-Object -Append "$Out/report.txt"
            return
        }
        Step 'Panel on screen, no swaps' { Run-Window still '--still', 'on' }
        Step 'Typical panel' { Run-Window typical }
        Step 'Most expensive panel the limits allow' { Run-Window largest '--panel', 'largest' }
        Step 'Hostile extensions' { & $app hostile --label hostile --out "$Out/hostile.json" --samples "$Out/hostile.csv" }
        Step 'Panel on screen, no swaps, again' { Run-Window still-2 '--still', 'on' }
        Step 'Typical panel, again' { Run-Window typical-2 }
        Step 'What parts cost to draw, in a hidden window' { & "$release/examples/draw.exe" }
    }
    Step 'Memory, calls and swaps without a window' { & "$release/examples/costs.exe" }
    Step 'Starting a process' { foreach ($name in 'runtime', 'builder') { $name; & "$release/examples/first_start.exe" "$release/$name.exe" 10 } }
    Step 'Speed of the engine' { & "$release/examples/script.exe" crates/runtime/examples/speed.js }
    if (Get-Command node -ErrorAction SilentlyContinue) {
        Step 'The same in Node' { node --version; node crates/runtime/examples/speed.js }
    }
    if ($Tsc) {
        Step "Microsoft's compiler, one check of the todo panel" {
            $options = '--noEmit --strict --target esnext --module esnext --moduleResolution bundler --lib es2026,esnext.disposable --isolatedModules --skipLibCheck --ignoreConfig'.Split(' ')
            $times = 1..20 | ForEach-Object { (Measure-Command { & $Tsc @options --types '' api/sepulkit.d.ts extensions/good/todo.ts }).TotalMilliseconds } | Sort-Object
            'p50 {0:N0} ms, p95 {1:N0} ms' -f $times[9], $times[18]
        }
    }
    Step 'Containment' { cargo test --release -p spike-contain --test limits -- --nocapture --test-threads 1 }
    Step 'End to end' { cargo test --release -p spike-host --test life -- --nocapture --test-threads 1 }
    if ($Linux) {
        Step 'Linux: memory, calls and swaps' { In-Linux 'cargo run --release -p spike-host --example costs' }
        Step 'Linux: containment' { In-Linux './test-on-linux.sh spike-contain limits' }
        Step 'Linux: end to end' { In-Linux './test-on-linux.sh spike-host life' }
    }
    Step 'Done' { }
} finally {
    Set-Location $here
}
