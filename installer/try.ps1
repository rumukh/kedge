# Runs `test.ps1` as somebody who isn't an administrator, and who has never used Sepulkit. Only an
# administrator can make a new user, so this is for the computers of CI.

param(
    # See `test.ps1`.
    [Parameter(Mandatory)] [string] $Folder,
    [Parameter(Mandatory)] [string] $First,
    [Parameter(Mandatory)] [string] $Next,
    # Where everything goes that the other user needs, and what comes of it.
    [string] $Place = 'C:\Test'
)

$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This makes a new user on this computer. Only CI should do that.' }

New-Item -ItemType Directory "$Place\results" -Force | Out-Null
Move-Item $Folder "$Place\both"
Copy-Item "$PSScriptRoot\test.ps1" $Place
icacls $Place /grant 'Users:(OI)(CI)M' /T /Q
$secret = [Guid]::NewGuid().ToString() + 'aA1!'
$password = ConvertTo-SecureString $secret -AsPlainText -Force
New-LocalUser -Name somebody -Password $password | Out-Null
Add-LocalGroupMember -SID S-1-5-32-545 -Member somebody
$person = [PSCredential]::new('somebody', $password)

$output = "$Place\results\output.txt"
$test = "& '$Place\test.ps1' -Folder '$Place\both' -First '$First' -Next '$Next' -Results '$Place\results'"
$command = "`$env:CI = 'true'; $test *>&1 | Tee-Object '$output'; exit `$LASTEXITCODE"
$arguments = "-NoProfile -ExecutionPolicy Bypass -Command `"$command`""
$test = Start-Process pwsh -Credential $person -LoadUserProfile -WorkingDirectory $Place -ArgumentList $arguments -PassThru
# Without this, nobody knows the exit code later.
$null = $test.Handle
$seen = 0
do {
    Start-Sleep 1
    $hasEnded = $test.HasExited
    $lines = @(Get-Content $output -ErrorAction SilentlyContinue)
    $lines | Select-Object -Skip $seen
    $seen = $lines.Count
} until ($hasEnded)
if ($test.ExitCode -ne 0) { throw "The test has failed with $($test.ExitCode)." }
