# Records what the official TypeScript compiler says about every case, for comparison with tsrs.
#   ./expected.ps1 -Tsc <path to the tsc.exe of typescript@7.1.2>
param([Parameter(Mandatory)][string]$Tsc)

$root = Split-Path $PSScriptRoot
$options = '--noEmit --strict --target esnext --module esnext --moduleResolution bundler --lib es2026,esnext.disposable --isolatedModules --skipLibCheck --pretty false --ignoreConfig'.Split(' ')
$lines = foreach ($file in Get-ChildItem $PSScriptRoot -Filter *.ts) {
    $output = & $Tsc @options --types '' "$root/../api/sepulkit.d.ts" $file.FullName
    foreach ($line in $output) {
        if ($line -match '\((\d+),(\d+)\): error (TS\d+): ') {
            "$($file.Name) $($Matches[1]):$($Matches[2]) $($Matches[3])"
        }
    }
}
[IO.File]::WriteAllText("$PSScriptRoot/expected.txt", ($lines -join "`n") + "`n")
