# Does everything with the installer for Windows that people do, on a computer that has never seen
# Sepulkit: install, open, install again, change to the next release, go back, and remove it all.
#
# It installs Sepulkit for real, opens windows and changes the PATH of this user. So only CI runs it, as
# an ordinary user who isn't an administrator, see `.github/workflows/release.yml`.

param(
    # Has everything of the releases, in the folders `first` and `next`. If there's another one called
    # `before`, that's the last one that people have, and this starts with it.
    [Parameter(Mandatory)] [string] $Folder,
    [Parameter(Mandatory)] [string] $First,
    [Parameter(Mandatory)] [string] $Next,
    # For logs and pictures.
    [Parameter(Mandatory)] [string] $Results
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This installs and removes Sepulkit for real. Only CI should do that.' }

# Whoever starts this for another user passes on their own variables, and Windows believes them.
$user = [Security.Principal.WindowsIdentity]::GetCurrent()
$profiles = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'
$env:USERPROFILE = (Get-ItemProperty "$profiles\$($user.User.Value)").ProfileImagePath
$env:USERNAME = $user.Name.Split('\')[-1]
$env:APPDATA = "$env:USERPROFILE\AppData\Roaming"
$env:LOCALAPPDATA = "$env:USERPROFILE\AppData\Local"
$env:TEMP = $env:TMP = "$env:LOCALAPPDATA\Temp"

$sepulkitFolder = "$env:LOCALAPPDATA\Sepulkit"
$bin = "$sepulkitFolder\bin"
$setupFolder = "$env:LOCALAPPDATA\Programs\Sepulkit"
$shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Sepulkit.lnk"
$listed = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Sepulkit_is1'
$logs = 0
$pictures = 0

function Say([string] $what) { Write-Host "$((Get-Date).ToString('HH:mm:ss')) $what" }

function Assert([bool] $isTrue, [string] $what) {
    if (-not $isTrue) { throw "This isn't true: $what" }
    Say "- $what"
}

function Wait-Until([string] $what, [scriptblock] $test, [int] $seconds = 90) {
    $end = (Get-Date).AddSeconds($seconds)
    while (-not (& $test)) {
        if ((Get-Date) -gt $end) { throw "This doesn't happen: $what" }
        Start-Sleep -Milliseconds 200
    }
    Say "- $what"
}

# Starts it, does what's in `$then` with its windows, and returns the exit code.
function Invoke-Setup([string] $program, [string[]] $more = @(), [scriptblock] $then) {
    $script:logs++
    $arguments = @("/LOG=`"$Results\setup-$script:logs.log`"") + $more
    if (-not $then) { $arguments += '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' }
    $setup = Start-Process $program -ArgumentList $arguments -PassThru
    # Without this, nobody knows the exit code later.
    $null = $setup.Handle
    if ($then) { & $then | Out-Null }
    $setup.WaitForExit(300000) | Out-Null
    if (-not $setup.HasExited) { throw "$program doesn't end" }
    Say "$(Split-Path $program -Leaf) $more has ended with $($setup.ExitCode)"
    $setup.ExitCode
}

function Setup([string] $which) { "$Folder\$which\sepulkit-windows-x86_64-setup.exe" }

# Clicks on a button as soon as it's there, in the window whose title starts like this.
function Push-Button([string] $title, [string] $button, [int] $seconds = 60) {
    Wait-Until "`"$title`" has the button `"$button`"" { [Native]::HasButton($title, $button) } $seconds
    Start-Sleep 1
    Save-Picture "$title $button"
    Assert ([Native]::Click($title, $button)) 'somebody clicks on it'
}

# The PATH of a terminal that somebody opens now, and what kind of text it is.
function Get-UserPath { [string] [Environment]::GetEnvironmentVariable('Path', 'User') }
function Get-RawPath {
    $key = Get-Item 'HKCU:\Environment'
    "$($key.GetValueKind('Path')) $($key.GetValue('Path', '', 'DoNotExpandEnvironmentNames'))"
}

function Invoke-Sepulkit([string[]] $arguments, [switch] $MayFail) {
    $before = $env:Path
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + (Get-UserPath)
    try {
        $output = & sepulkit @arguments 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0 -and -not $MayFail) { throw "sepulkit $arguments has failed: $output" }
        $output
    } finally { $env:Path = $before }
}

function Get-Current {
    $all = Invoke-Sepulkit @('versions', '--json') | ConvertFrom-Json
    ($all | Where-Object isCurrent).name
}

function Get-Programs { Get-Process | Where-Object { $_.Path -like "$sepulkitFolder\*" } }

# The windows of Sepulkit's app, by the version that they belong to.
function Get-Windows {
    Get-Programs | Where-Object { $_.Name -eq 'sepulkit-desktop' -and $_.MainWindowHandle -ne 0 } |
        ForEach-Object { Split-Path (Split-Path $_.Path) -Leaf }
}

function Wait-Window([string] $version) {
    Wait-Until "the window of $version is the only one" {
        $windows = @(Get-Windows)
        $windows.Count -eq 1 -and $windows[0] -eq $version
    }
}

function Wait-Settled([string] $version) {
    Wait-Until "$version has proven itself" {
        (Get-Current) -eq $version -and (Invoke-Sepulkit @('versions')) -notmatch 'probation'
    } 180
}

# Windows' firewall knows the host by its path. With another one, no other device could reach it.
function Assert-Path {
    $paths = @(Get-Programs | Where-Object Name -EQ 'sepulkit-host' | ForEach-Object Path)
    Assert ("$paths" -eq "$sepulkitFolder\host\sepulkit-host.exe") 'the host has the path that all versions have'
}

function Assert-Listed([string] $version) {
    $entry = Get-ItemProperty $listed
    Assert ($entry.DisplayName -eq 'Sepulkit' -and $entry.DisplayVersion -eq $version) "the list of apps has $version"
}

function Save-Picture([string] $name) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $script:pictures++
    $name = '{0:00} {1}' -f $script:pictures, ($name -replace '[^\w -]', '')
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = [System.Drawing.Bitmap]::new($screen.Width, $screen.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($picture)
    $graphics.CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
    $picture.Save("$Results\$name.png")
}

# Nobody is signed in here, so there's no model that could answer. But most people come with sessions
# of Copilot. This one is made up.
$session = '0a1b2c3d-0000-4000-8000-000000000001'
function Use-Copilot {
    $place = New-Item -ItemType Directory "$env:USERPROFILE\.copilot\session-state\$session"
    "id: $session`ncwd: $env:USERPROFILE`nclient_name: github/cli`nname: From before`n" | Set-Content "$place\workspace.yaml" -NoNewline
    $events = @(
        @('session.start', @{ selectedModel = 'm-1' }),
        @('user.message', @{ content = 'Hello?'; attachments = @() }),
        @('assistant.message', @{ content = 'Hello!'; model = 'm-1'; toolRequests = @() })
    )
    $number = 0
    $lines = foreach ($event in $events) {
        $number++
        [ordered]@{
            type = $event[0]; data = $event[1]; id = $session -replace '1$', $number
            timestamp = '2026-12-01T10:00:00.000Z'; parentId = $null
        } | ConvertTo-Json -Compress -Depth 5
    }
    ($lines -join "`n") + "`n" | Set-Content "$place\events.jsonl" -NoNewline
}

# Everything of this user that an installer usually changes.
function Get-Traces {
    $folders = "$env:LOCALAPPDATA", "$env:LOCALAPPDATA\Programs", "$env:APPDATA",
        (Split-Path $shortcut), "$env:USERPROFILE", "$env:USERPROFILE\Desktop"
    $files = $folders | Where-Object { Test-Path $_ } | ForEach-Object { Get-ChildItem $_ -Force | ForEach-Object FullName }
    $keys = 'HKCU:\Software', 'HKCU:\Software\Classes', 'HKCU:\Software\Classes\AppUserModelId',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings'
    $keys = $keys | Where-Object { Test-Path $_ } | ForEach-Object { Get-ChildItem $_ | ForEach-Object Name }
    @($files) + @($keys) + "PATH: $(Get-RawPath)" | Sort-Object -Unique
}

Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Native {
    delegate bool Look(IntPtr window, IntPtr extra);
    [DllImport("kernel32")] static extern IntPtr OpenProcess(uint access, bool inherit, int process);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32")] static extern bool GetProcessMitigationPolicy(IntPtr process, int policy, out uint flags, IntPtr size);

    [DllImport("user32")] static extern bool EnumWindows(Look look, IntPtr extra);
    [DllImport("user32")] static extern bool EnumChildWindows(IntPtr window, Look look, IntPtr extra);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int length);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int length);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr window);
    [DllImport("user32")] static extern bool PostMessage(IntPtr window, uint message, IntPtr a, IntPtr b);

    static string Text(IntPtr window) {
        var text = new StringBuilder(2000);
        GetWindowText(window, text, text.Capacity);
        return text.ToString();
    }

    static List<IntPtr> Children(string title) {
        var all = new List<IntPtr>();
        Look child = (window, extra) => { if (IsWindowVisible(window)) all.Add(window); return true; };
        EnumWindows((window, extra) => {
            if (IsWindowVisible(window) && Text(window).StartsWith(title)) EnumChildWindows(window, child, IntPtr.Zero);
            return true;
        }, IntPtr.Zero);
        return all;
    }

    static IntPtr Button(string title, string button) {
        return Children(title).Find(window => {
            var kind = new StringBuilder(100);
            GetClassName(window, kind, kind.Capacity);
            return kind.ToString().EndsWith("Button") && IsWindowEnabled(window) && Text(window).Replace("&", "") == button;
        });
    }

    public static bool HasButton(string title, string button) { return Button(title, button) != IntPtr.Zero; }

    // Whether somebody can read this in the window.
    public static bool Says(string title, string words) {
        return Children(title).Exists(window => Text(window).Contains(words));
    }

    public static bool Click(string title, string button) {
        return PostMessage(Button(title, button), 0xF5, IntPtr.Zero, IntPtr.Zero); // BM_CLICK
    }

    // Whether Windows keeps this process from following junctions.
    public static bool HasRedirectionGuard(int process) {
        IntPtr handle = OpenProcess(0x1000, false, process);
        try {
            uint flags;
            return GetProcessMitigationPolicy(handle, 16, out flags, (IntPtr) 4) && (flags & 1) != 0;
        } finally { CloseHandle(handle); }
    }

}
"@

New-Item -ItemType Directory -Force $Results | Out-Null

try {
    $rights = [Security.Principal.WindowsPrincipal] $user
    Assert (-not $rights.IsInRole('Administrators')) "$env:USERNAME isn't an administrator"
    # Something of the user that has to stay as it is.
    New-ItemProperty 'HKCU:\Environment' Path -Value '%USERPROFILE%\my tools;C:\others' -PropertyType ExpandString -Force | Out-Null
    $path = Get-RawPath
    $before = Get-Traces
    Use-Copilot

    if (Test-Path "$Folder\before") {
        $last = (Get-Content "$Folder\before\release.json" | ConvertFrom-Json).number
        Say "== Sepulkit $last, which people have"
        Assert ((Invoke-Setup (Setup 'before')) -eq 0) 'it installs'
        Wait-Settled $last
    }

    Say "== Sepulkit $First gets onto the computer"
    $code = Invoke-Setup (Setup 'first') -then {
        Push-Button 'Setup - Sepulkit' 'Install'
        Wait-Until 'it says what it does' { [Native]::Says('Setup - Sepulkit', 'Sepulkit...') -or [Native]::Says('Setup - Sepulkit', 'works here...') }
        Save-Picture 'preparing'
        Push-Button 'Setup - Sepulkit' 'Finish' 180
    }
    Assert ($code -eq 0) 'it installs'
    Assert ((Get-RawPath) -eq "$path;$bin") 'the PATH has one part more'
    Assert ((Invoke-Sepulkit @('--version')) -match 'sepulkit') 'a new terminal finds it'
    Wait-Window $First
    Wait-Settled $First
    Assert-Listed $First
    Assert-Path
    $link = (New-Object -ComObject Shell.Application).NameSpace((Split-Path $shortcut)).ParseName((Split-Path $shortcut -Leaf))
    Assert ($link.ExtendedProperty('System.AppUserModel.ID') -eq 'Sepulkit.Desktop') "it's in the Start menu, and Windows knows which window belongs to it"
    foreach ($program in Get-Programs) {
        Assert (-not [Native]::HasRedirectionGuard($program.Id)) "$($program.Name) can follow junctions"
    }

    Say '== The user works with it'
    Invoke-Sepulkit @('import') | Write-Host
    # From now on, it's only in Sepulkit.
    Remove-Item "$env:USERPROFILE\.copilot" -Recurse
    Assert ((Invoke-Sepulkit @('list', '--json')) -match $session) 'it has the session of Copilot'
    Start-Sleep 2
    Save-Picture 'the window'
    # The window is there already, so this only shows it.
    Start-Process $shortcut
    Start-Sleep 3
    Wait-Window $First

    Say '== The same again'
    Remove-Item "$bin\sepulkit.exe"
    Assert ((Invoke-Setup (Setup 'first')) -eq 0) 'it installs'
    Assert (Test-Path "$bin\sepulkit.exe") 'what somebody has deleted is back'
    Assert ((Get-Current) -eq $First) "it's still $First"
    Assert ((Get-RawPath) -eq "$path;$bin") 'the PATH is the same'

    Say "== Sepulkit $Next comes while the window is open"
    Assert ((Invoke-Setup (Setup 'next')) -eq 0) 'it installs'
    Wait-Window $Next
    Wait-Settled $Next
    Save-Picture 'the next window'
    Assert-Listed $Next
    Assert-Path
    Assert ((Invoke-Setup (Setup 'first')) -ne 0) "the installer of $First doesn't take it away again"
    Assert ((Get-Current) -eq $Next) "it's still $Next"

    Say '== Back, and forward without an installer'
    Invoke-Sepulkit @('versions', 'back') | Write-Host
    Wait-Window $First
    Wait-Settled $First
    Assert ((Invoke-Setup (Setup 'first')) -eq 0) 'the installer agrees'
    Assert-Listed $First
    $server = Start-Process python -ArgumentList '-m', 'http.server', '8123', '--bind', '127.0.0.1', '--directory', "`"$Folder\next`"" -PassThru -WindowStyle Hidden
    try {
        $env:SEPULKIT_RELEASES = 'http://127.0.0.1:8123'
        Wait-Until 'the releases are there' { try { (Invoke-WebRequest "$env:SEPULKIT_RELEASES/release.json" -UseBasicParsing).StatusCode -eq 200 } catch { $false } }
        Assert ((Invoke-Sepulkit @('update', '--check')) -match "Sepulkit $Next is there") 'it finds the next one'
        Invoke-Sepulkit @('update') | Write-Host
    } finally {
        Remove-Item Env:SEPULKIT_RELEASES
        $server.Kill()
    }
    Wait-Window $Next
    Wait-Settled $Next
    Assert-Listed $Next


    Say '== It goes, and what the user has done stays'
    $code = Invoke-Setup "$setupFolder\unins000.exe" -then {
        Push-Button 'Sepulkit Uninstall' 'Yes'
        Wait-Until 'it asks about the sessions' { [Native]::Says('Uninstall', 'Your sessions') }
        Push-Button 'Uninstall' 'No'
        Push-Button 'Sepulkit Uninstall' 'OK' 120
    }
    Assert ($code -eq 0) "it's removed"
    Wait-Until 'the uninstaller is gone' { -not (Test-Path $setupFolder) }
    Assert (@(Get-Programs).Count -eq 0) 'nothing runs any more'
    Assert ((Get-RawPath) -eq $path) 'the PATH is as before'
    Assert (-not (Test-Path $shortcut) -and -not (Test-Path $listed)) "Windows doesn't know it any more"
    $left = @(Get-ChildItem $sepulkitFolder -Force | ForEach-Object Name)
    Say "left: $left"
    Assert (-not ($left | Where-Object { $_ -in 'bin', 'versions', 'logs', 'lock' })) 'no program is left'
    Assert ($left -contains 'sessions') 'the sessions are'

    Say '== It comes back, and goes with everything, although a virus scanner has been there'
    Assert ((Invoke-Setup (Setup 'next')) -eq 0) 'it installs'
    Assert ((Invoke-Sepulkit @('show', $session)) -match 'Hello!') 'the session is there again'
    Remove-Item "$bin\sepulkit.exe"
    Assert ((Invoke-Setup "$setupFolder\unins000.exe" @('/WITHDATA')) -eq 0) "it's removed"
    Wait-Until 'the uninstaller is gone' { -not (Test-Path $setupFolder) }
    # Sepulkit asks the GitHub CLI for a sign-in, and that makes its own folder. The other one belongs to
    # Windows, for the programs of this user.
    $others = "$env:LOCALAPPDATA\GitHub CLI", "$env:LOCALAPPDATA\Programs"
    $after = Get-Traces | Where-Object { $_ -notin $others }
    $before = $before | Where-Object { $_ -notin $others }
    $traces = @(Compare-Object $before $after | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })
    $traces | ForEach-Object { Say "trace: $_" }
    Assert ($traces.Count -eq 0) 'nothing of it is left'

    Say '== Somebody has only tried it so far, in a folder of their own, and takes everything along'
    $try = "$env:USERPROFILE\Sepulkit-try"
    $data = "$try\data"
    New-Item -ItemType Directory $try | Out-Null
    tar -xzf "$Folder\first\sepulkit-windows-x86_64.tar.gz" -C $try
    Use-Copilot
    $env:SEPULKIT_FOLDER = $data
    $env:SEPULKIT_PIPE = '\\.\pipe\sepulkit-try'
    foreach ($command in @('import'), @('rename', $session, 'From the try'), @('trust', $env:USERPROFILE), @('stop-host')) {
        & "$try\sepulkit-windows-x86_64\sepulkit.exe" @command 2>&1 | Out-String | Write-Host
        Assert ($LASTEXITCODE -eq 0) "sepulkit $($command[0]) works there"
    }
    Remove-Item Env:SEPULKIT_FOLDER, Env:SEPULKIT_PIPE
    Assert (-not (Test-Path $sepulkitFolder)) 'there is nothing where Sepulkit usually is'
    robocopy $data $sepulkitFolder /E /XD "$data\logs" "$data\versions" "$data\bin" /XF "$data\lock" /NFL /NDL /NP | Out-String | Write-Host
    Assert ($LASTEXITCODE -lt 8) 'the data is copied'
    Assert ((Invoke-Setup (Setup 'first')) -eq 0) 'it installs'
    Assert ((Invoke-Sepulkit @('list', '--json')) -match 'From the try') 'the session is there, with its new name'
    Assert ((Invoke-Sepulkit @('show', $session)) -match 'Hello!') 'and with everything in it'
    Assert ((Invoke-Sepulkit @('versions')) -notmatch 'Sepulkit-try') 'the programs from the try are out of it'
    Assert ((Invoke-Setup "$setupFolder\unins000.exe" @('/WITHDATA')) -eq 0) "it's removed"
    Say 'All is well.'
} catch {
    Say "FAILED: $_"
    Say $_.ScriptStackTrace
    try { Save-Picture 'failed' } catch { Say "no picture: $_" }
    Get-Process | Where-Object { $_.Path -like "$sepulkitFolder\*" -or $_.Name -like '*setup*' -or $_.Name -like '*unins*' } |
        Format-Table Id, Name, MainWindowTitle, Path -AutoSize | Out-String -Width 200 | Write-Host
    if (Test-Path "$sepulkitFolder\logs") { Copy-Item "$sepulkitFolder\logs" "$Results\logs" -Recurse -Force }
    if (Test-Path "$sepulkitFolder\versions\state") { Copy-Item "$sepulkitFolder\versions\state" $Results }
    exit 1
}
