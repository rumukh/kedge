<#
Updates a copy of Sepulkit before anybody else gets the new version. It never opens a window, and has nothing to do with
the Sepulkit that somebody works with here.

    rehearse.ps1 -From FOLDER    what a trial release has built: gh run download RUN --name release --dir FOLDER
    rehearse.ps1                 what's published
    rehearse.ps1 -Remove         takes the copy away

It installs the version that people have so far, and talks to a real model in there. After the update, that conversation
has to go on as if nothing had happened. Then it goes back and updates again. That takes some minutes and about 0.3
credits. The copy stays, for whoever wants to try the rest by hand.
#>
param(
    [string]$From,
    # What people have so far. If you don't say it, that's the latest release before the one that you try.
    [string]$Before,
    [string]$Folder = (Join-Path ([IO.Path]::GetTempPath()) 'sepulkit-rehearsal'),
    [string]$Model = 'claude-haiku-5.5',
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This is for Windows. On Linux, CI tries an update, but without a model.' }
$repository = 'rumukh/sepulkit'
$data = Join-Path $Folder 'data'
$sepulkit = Join-Path $data 'bin\sepulkit.exe'
$wrong = 0

function Say([string]$text) { Write-Host "--- $text" }

function Check([bool]$isFine, [string]$text) {
    if (-not $isFine) { $script:wrong++ }
    Write-Host "$(if ($isFine) { '  ok   ' } else { '  WRONG' }) $text"
}

# Runs `sepulkit` in the copy, and returns what it says.
function Ask {
    $said = & $sepulkit @args 2>&1 | Out-String
    if ($LASTEXITCODE) { throw "sepulkit $($args[0]) has failed: $said" }
    $said
}

function Get-Number { ((Ask versions) -split "`n" | Where-Object { $_ -match '^\* ' } | Select-Object -First 1).Split(' ')[1].Trim() }

# Unpacks a release, and has it install itself into the copy.
function Install([string]$archive) {
    $unpacked = Join-Path $Folder "unpacked-$([guid]::NewGuid())"
    New-Item -ItemType Directory $unpacked | Out-Null
    & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $unpacked
    if ($LASTEXITCODE) { throw "can't unpack $archive" }
    $said = & (Join-Path $unpacked 'sepulkit-windows-x86_64\sepulkit.exe') install 2>&1 | Out-String
    if ($LASTEXITCODE) { throw "it can't be installed: $said" }
    Remove-Item $unpacked -Recurse -Force
}

# A conversation has to have something in it that the next version can lose.
function Start-Talk {
    $project = Join-Path $Folder 'project'
    New-Item -ItemType Directory -Force $project | Out-Null
    Set-Content (Join-Path $project 'notes.txt') "The harbour master's dog is called Biscuit.`nThe ferry leaves at 17:45 from pier 4." -Encoding utf8
    $said = Ask new --folder $project --model $Model --yes 'Read notes.txt and say in one short sentence when the ferry leaves. Then wait for my next question.'
    $id = [regex]::Match($said, '(?m)^Session ([0-9a-f-]{36})').Groups[1].Value
    if (-not $id) { throw "there's no session: $said" }
    $id
}

function Test-Talk([string]$id, [string]$from) {
    $said = Ask prompt $id --yes "And what's the dog called? One short sentence."
    Check ($said -match 'Biscuit') "a conversation from $from knows what was in it"
    # That's what everybody sees when it starts afresh. Then the model has read all of it again, at the full price.
    Check ($said -notmatch 'other tools') "it goes on as if nothing had happened"
}

# Nothing of this may stay in the shell of whoever calls it, or everything after that would be about the copy.
$old = $env:SEPULKIT_FOLDER, $env:SEPULKIT_PIPE
try {
    $env:SEPULKIT_FOLDER = $data
    $env:SEPULKIT_PIPE = '\\.\pipe\sepulkit-rehearsal'

    if (Test-Path $sepulkit) {
        # Without `--with-data`, because that also signs out.
        & $sepulkit uninstall --yes 2>&1 | Out-Null
    }
    # Its last program needs a moment to end.
    foreach ($try in 1..20) {
        if (-not (Test-Path $Folder)) { break }
        Remove-Item $Folder -Recurse -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 500
    }
    if (Test-Path $Folder) { throw "$Folder is still in use" }
    if ($Remove) { return Say 'The copy is gone.' }

    $published = gh release list --repo $repository --exclude-drafts --exclude-pre-releases --limit 2 --json tagName --jq '.[].tagName'
    if (-not $Before) { $Before = if ($From) { $published[0] } else { $published[1] } }
    # Sepulkit makes its own folder in there, so that nobody else can open it.
    New-Item -ItemType Directory $Folder | Out-Null

    Say "$Before, which people have so far"
    gh release download $Before --repo $repository --pattern sepulkit-windows-x86_64.tar.gz --dir $Folder
    Install (Join-Path $Folder 'sepulkit-windows-x86_64.tar.gz')
    Check ("v$(Get-Number)" -eq $Before) "$(Get-Number) is there"
    $talk = Start-Talk

    $update = {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        if ($From) { Install (Join-Path $From 'sepulkit-windows-x86_64.tar.gz') } else { Ask update | Out-Null }
        $number = Get-Number
        Check ("v$number" -ne $Before) "$number is there after $([math]::Round($watch.Elapsed.TotalSeconds)) s"
        $number
    }
    Say 'The update'
    $new = & $update
    Test-Talk $talk $Before

    Say 'Back, and forward again'
    $talk = Start-Talk
    Ask versions back | Out-Null
    Check ("v$(Get-Number)" -eq $Before) "$(Get-Number) is back"
    & $update | Out-Null
    Test-Talk $talk $new
} finally {
    $env:SEPULKIT_FOLDER, $env:SEPULKIT_PIPE = $old
}
Say $(if ($wrong) { "Wrong: $wrong." } else { 'Everything is right.' })
"To try something in the copy, set these only for that:
`$env:SEPULKIT_FOLDER = '$data'; `$env:SEPULKIT_PIPE = '\\.\pipe\sepulkit-rehearsal'; & '$sepulkit' --help"
exit $wrong
