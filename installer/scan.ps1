# Whether Defender takes something that people download for a virus. Nobody could use such a release.

param(
    # What people download.
    [Parameter(Mandatory)] [string] $Folder
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This makes a file that Defender warns about. Only CI should do that.' }

$newest = Get-ChildItem "$env:ProgramData\Microsoft\Windows Defender\Platform" -Directory -ErrorAction Ignore |
    Where-Object Name -match '^\d' |
    Sort-Object { [version]($_.Name -replace '-.*') } | Select-Object -Last 1
$place = if ($newest) { $newest.FullName } else { "$env:ProgramFiles\Windows Defender" }
$program = Join-Path $place MpCmdRun.exe

# Only shows what it finds. It looks into archives, too, and at places that it leaves out otherwise. The
# number with which it ends is the same for a virus and for a failure.
function Test-Virus([string] $path) {
    $said = & $program -Scan -ScanType 3 -File $path -DisableRemediation | Out-String
    Write-Host $said
    if ($said -match 'found no threats') { return $false }
    if ($said -match 'found \d+ threats') { return $true }
    throw "Defender couldn't look at $path."
}

# What it knows about viruses changes several times a day. If there's nothing newer, that's fine.
& $program -SignatureUpdate | Out-Host
Get-MpComputerStatus |
    Format-List AMRunningMode, AMEngineVersion, AntivirusSignatureVersion, AntivirusSignatureLastUpdated |
    Out-Host

$files = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) "scan-$(New-Guid)")
# This is harmless, but every scanner has to find it. So it shows that Defender really looks. In one
# piece, it would find this script as well.
$test = 'X5O!P%@AP[4\PZX54(P^)7CC)7}$' + 'EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*'
Set-Content "$files\test.com" $test -NoNewline -Encoding ascii
if (-not (Test-Virus "$files\test.com")) {
    throw "Defender doesn't find its own test file, so it can't say anything about the others."
}
Remove-Item "$files\test.com"

# Both what people download, and what they have on their computer then.
Get-ChildItem $Folder -Filter *.tar.gz | ForEach-Object {
    $to = New-Item -ItemType Directory "$files\$($_.Name -replace '\.tar\.gz$')"
    tar -xzf $_.FullName -C $to
    if ($LASTEXITCODE) { throw "$($_.Name) can't be unpacked." }
}
$programs = Get-ChildItem $files -Recurse -Filter *.exe
if (-not $programs) { throw 'There are no programs for Windows in it.' }
$programs | ForEach-Object { Write-Host "$($_.Length) $($_.Name)" }
foreach ($path in (Resolve-Path $Folder).Path, $files.FullName) {
    if (Test-Virus $path) { throw 'Defender takes this for a virus. See above for the file.' }
}
Write-Host 'Defender finds nothing.'
