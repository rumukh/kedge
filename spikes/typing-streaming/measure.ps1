# Runs the measurements for docs/gates/typing-streaming.md and writes one JSON file per run.
#
# The numbers only mean something while nothing else uses the CPU or the GPU. The window stays
# visible and on top, so leave it uncovered. It never takes the focus.
param(
    # final: the 10-minute run. compare: variants, 20 seconds each, about 25 minutes in all. start: time to first frame.
    # build: clean and incremental build times.
    [ValidateSet('final', 'compare', 'start', 'build')][string[]]$Parts = @('final', 'compare', 'start', 'build'),
    # A binary built against GPUI's main branch, see compare-gpui-main.ps1.
    [string]$GpuiMain,
    # Very short runs, to check that everything works.
    [switch]$Quick,
    # gpui-kit's text area, or the editor that Kedge got after this test.
    [ValidateSet('gpui-kit', 'kedge')][string]$Editor = 'gpui-kit',
    [string]$Out = "$PSScriptRoot\results"
)
$ErrorActionPreference = 'Stop'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Push-Location $PSScriptRoot
New-Item -ItemType Directory -Force $Out | Out-Null
$exe = "$PSScriptRoot\target\release\typing-streaming.exe"
cargo build --release --locked --quiet
if ($LASTEXITCODE) { throw 'the build failed' }

function Measure-Window([string]$Name, [string]$Arguments = '', [string]$Binary = $exe, [double]$Seconds = 20) {
    if ($Quick) { $Seconds = 3 }
    $quiet = if ($Quick) { 1 } else { 3 }
    $words = @($Arguments.Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
    Write-Host "$(Get-Date -Format HH:mm:ss) $Name"
    & $Binary run --label $Name --seconds $Seconds --settle-seconds $quiet --idle-seconds $quiet `
        --stream-seconds $quiet --editor $Editor @words --out "$Out\$Name.json" | Out-File "$Out\$Name.txt" -Encoding utf8
    if ($LASTEXITCODE) { Write-Warning "$Name failed" }
}

# How busy the PC is before this script adds anything.
function Show-Load {
    $counters = '\Processor(_Total)\% Processor Time', '\GPU Engine(*engtype_3D)\Utilization Percentage'
    $samples = (Get-Counter $counters -SampleInterval 5 -MaxSamples 1 -ErrorAction SilentlyContinue).CounterSamples
    $cpu = ($samples | Where-Object Path -like '*processor*').CookedValue
    $gpu = ($samples | Where-Object Path -like '*gpu engine*' | Measure-Object CookedValue -Sum).Sum
    "$(Get-Date -Format HH:mm:ss) CPU {0:n0} %, GPU {1:n0} %" -f $cpu, $gpu | Tee-Object "$Out\load.txt" -Append
}

if ('final' -in $Parts) {
    Show-Load
    $long = if ($Quick) { @() } else { '--settle-seconds 15 --idle-seconds 30 --stream-seconds 30' }
    Measure-Window 'final' "$long --samples $Out\final-samples.csv" -Seconds 600
    Get-Content "$Out\final.txt"
    Show-Load
}

if ('compare' -in $Parts) {
    # Two rounds, so that a disturbance shows up as a difference between them.
    Show-Load
    foreach ($round in 1, 2) {
        $stock = '--pump off --priority normal'
        Measure-Window "stock-$round" $stock
        Measure-Window "paint-every-8ms-$round" '--pump 8'
        Measure-Window "paint-after-key-$round" '--pump key'
        Measure-Window "paint-after-change-$round" ''
        if ($GpuiMain) {
            Measure-Window "main-stock-$round" $stock $GpuiMain
            Measure-Window "main-paint-every-8ms-$round" '--pump 8' $GpuiMain
            Measure-Window "main-paint-after-change-$round" '' $GpuiMain
        }
        foreach ($ms in 5, 33, 50, 100) { Measure-Window "update-every-${ms}ms-$round" "--update-ms $ms" }
        Measure-Window "no-stream-$round" '--rate 0'
        Measure-Window "reuse-nothing-$round" '--reuse nothing'
        Measure-Window "reuse-transcript-$round" '--reuse transcript'
        Measure-Window "large-window-$round" '--at 0,0 --size 2540x1370'
        Measure-Window "long-messages-$round" '--message-tokens 6000-6000'
        Measure-Window "long-messages-in-one-row-$round" '--message-tokens 6000-6000 --split-after 0'
        Measure-Window "long-line-in-editor-$round" '--prefill 18000'
    }
}

if ('start' -in $Parts) {
    $launches = if ($Quick) { 2 } else { 20 }
    & $exe startup --launches $launches | Tee-Object "$Out\start.txt"
    if ($GpuiMain) { & $GpuiMain startup --launches $launches | Tee-Object "$Out\main-start.txt" }
}

if ('build' -in $Parts) {
    $target = "$PSScriptRoot\target\timing"
    $source = "$PSScriptRoot\crates\window\src\editor.rs"
    $original = [IO.File]::ReadAllText($source)
    $times = foreach ($cargoProfile in 'dev', 'release') {
        Remove-Item -Recurse -Force $target -ErrorAction SilentlyContinue
        $build = { cargo build --profile $cargoProfile --locked --quiet --target-dir $target; if ($LASTEXITCODE) { throw 'the build failed' } }
        $clean = (Measure-Command $build).TotalSeconds
        try {
            $again = foreach ($n in 1..3) {
                [IO.File]::WriteAllText($source, $original.Replace('Ask Kedge to change something', "Ask Kedge to change something $n"))
                (Measure-Command $build).TotalSeconds
            }
        } finally {
            [IO.File]::WriteAllText($source, $original)
        }
        '{0,-8} clean {1,6:n1} s, after a change in the window crate {2} s' -f $cargoProfile, $clean, (($again | ForEach-Object { '{0:n1}' -f $_ }) -join ', ')
    }
    Remove-Item -Recurse -Force $target -ErrorAction SilentlyContinue
    $times | Tee-Object "$Out\build.txt"
}

$table = Get-ChildItem "$Out\*.json" | ForEach-Object {
    $run = Get-Content -Raw $_ | ConvertFrom-Json
    $screen, $typing = $run.screen, $run.typing_while_streaming
    [pscustomobject]@{
        Run = $run.label; Valid = $run.valid
        'p50' = '{0:n1}' -f $screen.key_to_present.p50; 'p99' = '{0:n1}' -f $screen.key_to_present.p99
        'max' = '{0:n1}' -f $screen.key_to_present.max; 'p99 scan-out' = '{0:n1}' -f $screen.key_to_scanout.p99
        'Largest gap' = '{0:n1}' -f $screen.frame_gap.max; 'Gaps > 50 (unsure)' = "$($screen.gaps_over_limit) ($($screen.gaps_unsure))"
        'CPU typing' = '{0:n0} %' -f $typing.cpu.percent_of_one_core
        'CPU streaming' = '{0:n0} %' -f $run.streaming.cpu.percent_of_one_core
        'CPU idle' = '{0:n1} %' -f $run.idle_before.cpu.percent_of_one_core
        'PC busy' = '{0:n0} %' -f $typing.system_load_percent
    }
}
$columns = $table[0].PSObject.Properties.Name
@("| $($columns -join ' | ') |", "|$('---|' * $columns.Count)") + ($table | ForEach-Object { $row = $_; "| $(($columns | ForEach-Object { $row.$_ }) -join ' | ') |" }) |
    Tee-Object "$Out\summary.md"
Pop-Location
