<#
.SYNOPSIS
Makes the key that signs the app for phones, and gives it to GitHub, so that CI can sign releases.

.DESCRIPTION
Android only installs an update if it's signed with the same key as what's there. So this key is made
once, and it has to last for as long as the app does.

Run this in a window of your own:

    powershell -ExecutionPolicy Bypass -File android\release-key.ps1

It leaves one file and one password for your password manager. GitHub gets a copy of both, but it
never gives them back, and only a release can use them: they're in an environment that no branch can
reach. The password isn't in the command line of any program, in a log, or in the history of the shell.

If the file is there already, this gives it to GitHub once more, and asks for its password.

.PARAMETER Repo
The repository on GitHub. The one of this folder if you leave it out.

.PARAMETER Environment
What the environment on GitHub is called.

.PARAMETER Folder
Where the file goes.

.PARAMETER Replace
Goes on although GitHub has a key already. Nobody who has the app can update it after that.

.PARAMETER DryRun
Does everything but giving it to GitHub.
#>
[CmdletBinding()]
param(
    [string] $Repo,
    [string] $Environment = 'release',
    [string] $Folder = (Join-Path $HOME 'android-release-key'),
    [switch] $Replace,
    [switch] $DryRun
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$escape = [char]27
$passwordVariable = 'ANDROID_RELEASE_KEY_PASSWORD'

function Stop-Here([string] $why) {
    Write-Host
    Write-Host $why -ForegroundColor Red
    exit 1
}

function Find-Keytool {
    $places = @()
    if ($env:JAVA_HOME) { $places += Join-Path $env:JAVA_HOME 'bin\keytool.exe' }
    $places += Join-Path $env:ProgramFiles 'Android\Android Studio\jbr\bin\keytool.exe'
    foreach ($place in $places) {
        if (Test-Path $place) { return $place }
    }
    $known = Get-Command keytool -CommandType Application -ErrorAction SilentlyContinue
    if ($known) { return @($known)[0].Source }
    Stop-Here 'This needs keytool, which is a part of Java. Android Studio has it.'
}

# GitHub's app for Copilot brings its own one, and other programs don't know where that is.
function Find-GitHub {
    $known = Get-Command gh -CommandType Application -ErrorAction SilentlyContinue
    if ($known) { return @($known)[0].Source }
    $places = "$env:ProgramFiles\GitHub CLI\gh.exe", "$env:LOCALAPPDATA\copilot-desktop-gh-*\gh.exe"
    $found = @(Get-Item $places -ErrorAction SilentlyContinue | Sort-Object LastWriteTime)
    if ($found) { return $found[-1].FullName }
    Stop-Here 'This needs the GitHub CLI: https://cli.github.com'
}

# Letters and digits that nobody mixes up. Each has the same chance.
function New-Password {
    $letters = 'abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'
    $most = 256 - 256 % $letters.Length
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $byte = New-Object byte[] 1
    $password = New-Object Text.StringBuilder
    while ($password.Length -lt 32) {
        $random.GetBytes($byte)
        if ($byte[0] -lt $most) {
            [void] $password.Append($letters[$byte[0] % $letters.Length])
        }
    }
    $random.Dispose()
    $password.ToString()
}

# On a screen of its own. When that's gone, the password isn't in the window any more, also not above.
function Show-Password([string] $password, [string] $file) {
    [Console]::Write("$escape[?1049h$escape[2J$escape[H")
    try {
        [Console]::WriteLine('Put these two into your password manager now:')
        [Console]::WriteLine()
        [Console]::WriteLine('1. This password:')
        [Console]::WriteLine()
        [Console]::WriteLine("       $password")
        [Console]::WriteLine()
        [Console]::WriteLine('2. This file. If it can''t keep files, put it on two other devices of yours.')
        [Console]::WriteLine('   Without the password, nobody can use it.')
        [Console]::WriteLine()
        [Console]::WriteLine("       $file")
        [Console]::WriteLine()
        [Console]::Write('Press Enter when both are there.')
        [void] [Console]::ReadLine()
    } finally {
        [Console]::Write("$escape[2J$escape[?1049l")
    }
}

function Read-Password([string] $question) {
    $secure = Read-Host $question -AsSecureString
    $memory = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    try {
        [Runtime.InteropServices.Marshal]::PtrToStringBSTR($memory).Trim()
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($memory)
    }
}

# Over the standard input, because everybody on a computer can see the arguments of its programs.
function Send-Secret([string] $name, [string] $value) {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $gh
    $start.Arguments = "secret set $name --repo $Repo --env $Environment"
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    # If Windows uses UTF-8 everywhere, the input would begin with a byte order mark, even though this
    # only writes bytes. The secret would be another one then.
    $before = [Console]::InputEncoding
    [Console]::InputEncoding = New-Object Text.UTF8Encoding $false
    try {
        $process = [Diagnostics.Process]::Start($start)
        $bytes = [Text.Encoding]::ASCII.GetBytes($value)
        $process.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
        $process.StandardInput.BaseStream.Flush()
        $process.StandardInput.Close()
    } finally {
        [Console]::InputEncoding = $before
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "GitHub hasn't taken $name." }
}

function Invoke-GitHub {
    $answer = & $gh api @args
    if ($LASTEXITCODE -ne 0) { throw "GitHub has refused this: gh api $args" }
    $answer
}

# Whether GitHub has a key already. Without the environment, it only has an error to say.
function Test-Secret {
    $ErrorActionPreference = 'Continue'
    $names = & $gh secret list --repo $Repo --env $Environment --json name --jq '.[].name' 2>$null
    @($names) -contains 'ANDROID_KEY'
}

function New-Key([string] $password) {
    [void] (New-Item -ItemType Directory -Force $Folder)
    # Nobody else on this computer may read it.
    & icacls $Folder /inheritance:r /grant:r "$([Environment]::UserName):(OI)(CI)F" | Out-Null
    & $keytool -genkeypair -keystore $file -storetype PKCS12 -alias release -keyalg RSA -keysize 4096 `
        -validity 36500 -dname 'CN=Release' '-storepass:env' $passwordVariable
    if ($LASTEXITCODE -ne 0) { throw 'keytool couldn''t make the key.' }
    Show-Password $password $file
    while ((Read-Password 'To be sure: paste the password from your password manager') -cne $password) {
        Write-Host 'That''s another one, so here it is again.'
        Start-Sleep 2
        Show-Password $password $file
    }
}

# It also shows that the password is the right one.
function Get-Fingerprint {
    $certificate = Join-Path $Folder 'certificate.der'
    & $keytool -exportcert -keystore $file -storetype PKCS12 -alias release -file $certificate `
        '-storepass:env' $passwordVariable | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'keytool can''t open the key. Maybe it has another password.' }
    $hash = [Security.Cryptography.SHA256]::Create()
    $bytes = $hash.ComputeHash([IO.File]::ReadAllBytes($certificate))
    Remove-Item $certificate
    -join ($bytes | ForEach-Object { $_.ToString('x2') })
}

function Send-Key([string] $password, [string] $fingerprint) {
    # Only tags such as v1.2.3 get in there.
    Invoke-GitHub --silent -X PUT "repos/$Repo/environments/$Environment" `
        -F 'deployment_branch_policy[protected_branches]=false' `
        -F 'deployment_branch_policy[custom_branch_policies]=true'
    $policies = "repos/$Repo/environments/$Environment/deployment-branch-policies"
    if (@(Invoke-GitHub $policies --jq '.branch_policies[].name') -notcontains 'v*') {
        Invoke-GitHub --silent -X POST $policies -f 'name=v*' -f 'type=tag'
    }
    Send-Secret 'ANDROID_KEY' ([Convert]::ToBase64String([IO.File]::ReadAllBytes($file)))
    Send-Secret 'ANDROID_KEY_PASSWORD' $password
    # This isn't a secret. With it, everybody can see that an app is the real one.
    & $gh variable set ANDROID_KEY_FINGERPRINT --repo $Repo --env $Environment --body $fingerprint
    if ($LASTEXITCODE -ne 0) { throw 'GitHub hasn''t taken the fingerprint.' }
}

if ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected) {
    Stop-Here 'Run this in a window of your own, because it shows a password.'
}
$keytool = Find-Keytool
$gh = Find-GitHub
if (-not $Repo) {
    $Repo = & $gh repo view --json nameWithOwner --jq .nameWithOwner
    if (-not $Repo) { Stop-Here 'Say which repository it is: -Repo owner/name' }
}
if ((& $gh api "repos/$Repo" --jq .permissions.admin) -ne 'true') {
    Stop-Here "The GitHub CLI isn't signed in as somebody who may change the secrets of $Repo."
}
$file = Join-Path $Folder 'android-release.p12'
$isThere = Test-Path $file
if (-not $isThere -and -not $Replace -and -not $DryRun -and (Test-Secret)) {
    Stop-Here "GitHub has a key for $Repo already. With another one, nobody could update the app."
}

try {
    if ($isThere) {
        Write-Host "There's a key already, and this gives it to GitHub once more: $file"
        Write-Host 'If you don''t have its password, delete the file and start again.'
        $password = Read-Password 'Its password'
    } else {
        Write-Host "This makes the key that signs the app of $Repo for phones."
        $password = New-Password
    }
    Set-Item "Env:$passwordVariable" $password
    if (-not $isThere) { New-Key $password }
    $fingerprint = Get-Fingerprint
    if (-not $DryRun) { Send-Key $password $fingerprint }
} catch {
    Stop-Here "$_ When that's solved, run this once more. It goes on with the file in $Folder."
} finally {
    Remove-Item "Env:$passwordVariable" -ErrorAction SilentlyContinue
    $password = $null
}

Write-Host
Write-Host 'Done.' -ForegroundColor Green
if ($DryRun) { Write-Host 'GitHub hasn''t got anything, because this was only a try.' }
Write-Host "The file is $file. You can delete it once your password manager has it."
Write-Host 'Keep both for as long as the app exists. GitHub has a copy, but it doesn''t give it back. If you'
Write-Host 'lose them and GitHub''s copy goes, too, nobody can update the app any more: everybody would have'
Write-Host 'to remove it, install it again, and pair their phone with each computer once more.'
Write-Host
Write-Host "Its fingerprint, which everybody may know: $fingerprint"
