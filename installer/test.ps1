# Does everything with the installer for Windows that people do, on a computer that has never seen
# Kedge: install, open, install again, change to the next release, go back, and remove it all.
#
# It installs Kedge for real, opens windows and changes the PATH of this user. So only CI runs it, as
# an ordinary user who isn't an administrator, see `.github/workflows/release.yml`.

param(
    # Has everything of both releases, in the folders `first` and `next`.
    [Parameter(Mandatory)] [string] $Folder,
    [Parameter(Mandatory)] [string] $First,
    [Parameter(Mandatory)] [string] $Next,
    # For logs and pictures.
    [Parameter(Mandatory)] [string] $Results
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This installs and removes Kedge for real. Only CI should do that.' }

# Whoever starts this for another user passes on their own variables.
$env:USERNAME = [Environment]::UserName
$env:USERPROFILE = [Environment]::GetFolderPath('UserProfile')
$env:APPDATA = [Environment]::GetFolderPath('ApplicationData')
$env:LOCALAPPDATA = [Environment]::GetFolderPath('LocalApplicationData')
$env:TEMP = $env:TMP = "$env:LOCALAPPDATA\Temp"

$kedgeFolder = "$env:LOCALAPPDATA\Kedge"
$bin = "$kedgeFolder\bin"
$setupFolder = "$env:LOCALAPPDATA\Programs\Kedge"
$shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Kedge.lnk"
$listed = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Kedge_is1'
$logs = 0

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

# Returns the exit code.
function Invoke-Setup([string] $program, [string[]] $more = @()) {
    $script:logs++
    $log = "$Results\setup-$script:logs.log"
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$log`"") + $more
    $setup = Start-Process $program -ArgumentList $arguments -PassThru
    $setup.WaitForExit(300000) | Out-Null
    if (-not $setup.HasExited) { throw "$program doesn't end" }
    Say "$(Split-Path $program -Leaf) $more has ended with $($setup.ExitCode)"
    $setup.ExitCode
}

function Setup([string] $which) { "$Folder\$which\kedge-windows-x86_64-setup.exe" }

# The PATH of a terminal that somebody opens now.
function Get-UserPath { [string] [Environment]::GetEnvironmentVariable('Path', 'User') }

function Invoke-Kedge([string[]] $arguments, [switch] $MayFail) {
    $before = $env:Path
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + (Get-UserPath)
    try {
        $output = & kedge @arguments 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0 -and -not $MayFail) { throw "kedge $arguments has failed: $output" }
        $output
    } finally { $env:Path = $before }
}

function Get-Current {
    $all = Invoke-Kedge @('versions', '--json') | ConvertFrom-Json
    ($all | Where-Object isCurrent).name
}

function Get-Programs { Get-Process | Where-Object { $_.Path -like "$kedgeFolder\*" } }

# The windows of Kedge's app, by the version that they belong to.
function Get-Windows {
    Get-Programs | Where-Object { $_.Name -eq 'kedge-desktop' -and $_.MainWindowHandle -ne 0 } |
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
        (Get-Current) -eq $version -and (Invoke-Kedge @('versions')) -notmatch 'probation'
    } 180
}

function Save-Picture([string] $name) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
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
    @($files) + @($keys) + "PATH: $(Get-UserPath)" | Sort-Object -Unique
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Native {
    [DllImport("kernel32")] static extern IntPtr OpenProcess(uint access, bool inherit, int process);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32")] static extern bool GetProcessMitigationPolicy(IntPtr process, int policy, out uint flags, IntPtr size);
    [DllImport("user32")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);

    // Whether Windows keeps this process from following junctions.
    public static bool HasRedirectionGuard(int process) {
        IntPtr handle = OpenProcess(0x1000, false, process);
        try {
            uint flags;
            return GetProcessMitigationPolicy(handle, 16, out flags, (IntPtr) 4) && (flags & 1) != 0;
        } finally { CloseHandle(handle); }
    }

    public static void Press(params byte[] keys) {
        foreach (byte key in keys) keybd_event(key, 0, 0, UIntPtr.Zero);
        Array.Reverse(keys);
        foreach (byte key in keys) keybd_event(key, 0, 2, UIntPtr.Zero);
    }
}

[ComImport, Guid("a5cd92ff-29be-454c-8d04-d82879fb3f1b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IVirtualDesktopManager {
    [PreserveSig] int IsWindowOnCurrentVirtualDesktop(IntPtr window, out bool isThere);
    [PreserveSig] int GetWindowDesktopId(IntPtr window, out Guid desktop);
}

public static class Desktops {
    public static bool? IsHere(IntPtr window) {
        var type = Type.GetTypeFromCLSID(new Guid("aa509086-5ca9-4c25-8f95-589d3c07b48a"));
        var manager = (IVirtualDesktopManager) Activator.CreateInstance(type);
        bool isHere;
        return manager.IsWindowOnCurrentVirtualDesktop(window, out isHere) == 0 ? isHere : (bool?) null;
    }
}
'@

New-Item -ItemType Directory -Force $Results | Out-Null

try {
    $identity = [Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()
    Assert (-not $identity.IsInRole('Administrators')) "$env:USERNAME isn't an administrator"
    # Something of the user that has to stay.
    [Environment]::SetEnvironmentVariable('Path', "$env:USERPROFILE\my tools;%USERPROFILE%\other", 'User')
    $path = Get-UserPath
    $before = Get-Traces
    Use-Copilot

    Say "== Kedge $First gets onto the computer"
    Assert ((Invoke-Setup (Setup 'first')) -eq 0) 'it installs'
    Assert ((Get-UserPath) -eq "$path;$bin") 'the PATH has one part more'
    Assert ((Invoke-Kedge @('--version')) -match 'kedge') 'a new terminal finds it'
    Wait-Settled $First
    $entry = Get-ItemProperty $listed
    Assert ($entry.DisplayName -eq 'Kedge' -and $entry.DisplayVersion -eq $First) "it's in the list of apps"
    $apps = (New-Object -ComObject Shell.Application).NameSpace('shell:AppsFolder').Items()
    $app = $apps | Where-Object Name -eq 'Kedge'
    Assert ($null -ne $app -and $app.Path -eq 'Kedge.Desktop') "it's in the Start menu, and Windows knows which window belongs to it"
    foreach ($program in Get-Programs) {
        Assert (-not [Native]::HasRedirectionGuard($program.Id)) "$($program.Name) can follow junctions"
    }

    Say '== The user works with it'
    Invoke-Kedge @('import') | Write-Host
    # From now on, it's only in Kedge.
    Remove-Item "$env:USERPROFILE\.copilot" -Recurse
    Assert ((Invoke-Kedge @('list', '--json')) -match $session) 'it has the session of Copilot'
    Start-Process $shortcut
    Wait-Window $First
    Start-Sleep 3
    Save-Picture 'first'

    Say '== The same again'
    Assert ((Invoke-Setup (Setup 'first')) -eq 0) 'it installs'
    Assert ((Get-Current) -eq $First) "it's still $First"
    Assert ((Get-UserPath) -eq "$path;$bin") 'the PATH is the same'

    Say "== Kedge $Next comes while the window is open"
    Assert ((Invoke-Setup (Setup 'next')) -eq 0) 'it installs'
    Wait-Window $Next
    Wait-Settled $Next
    Save-Picture 'next'
    Assert ((Get-ItemProperty $listed).DisplayVersion -eq $Next) 'the list of apps says so, too'
    Assert ((Invoke-Setup (Setup 'first')) -ne 0) "the installer of $First doesn't take it away again"
    Assert ((Get-Current) -eq $Next) "it's still $Next"

    Say '== Back, and forward without an installer'
    Invoke-Kedge @('versions', 'back') | Write-Host
    Wait-Window $First
    Wait-Settled $First
    $server = Start-Process python -ArgumentList '-m', 'http.server', '8123', '--bind', '127.0.0.1', '--directory', "`"$Folder\next`"" -PassThru -WindowStyle Hidden
    try {
        $env:KEDGE_RELEASES = 'http://127.0.0.1:8123'
        Wait-Until 'the releases are there' { try { (Invoke-WebRequest "$env:KEDGE_RELEASES/release.json" -UseBasicParsing).StatusCode -eq 200 } catch { $false } }
        Assert ((Invoke-Kedge @('update', '--check')) -match "Kedge $Next is there") 'it finds the next one'
        Invoke-Kedge @('update') | Write-Host
    } finally {
        Remove-Item Env:KEDGE_RELEASES
        $server.Kill()
    }
    Wait-Window $Next
    Wait-Settled $Next

    Say '== The window is on another virtual desktop'
    [Native]::Press(0x5B, 0x11, 0x44) # Win+Ctrl+D
    Start-Sleep 2
    $window = { (Get-Programs | Where-Object { $_.Name -eq 'kedge-desktop' -and $_.MainWindowHandle -ne 0 }).MainWindowHandle }
    if ([Desktops]::IsHere((& $window)) -eq $false) {
        Invoke-Kedge @('versions', 'back') | Write-Host
        Wait-Window $First
        Assert ([Desktops]::IsHere((& $window)) -eq $false) "the next one is there, too"
        Wait-Settled $First
    } else {
        Say '- this computer has only one'
    }

    Say '== It goes, and what the user has done stays'
    Assert ((Invoke-Setup "$setupFolder\unins000.exe") -eq 0) "it's removed"
    Wait-Until 'the uninstaller is gone' { -not (Test-Path $setupFolder) }
    Assert (@(Get-Programs).Count -eq 0) 'nothing runs any more'
    Assert ((Get-UserPath) -eq $path) 'the PATH is as before'
    Assert (-not (Test-Path $shortcut) -and -not (Test-Path $listed)) "Windows doesn't know it any more"
    $left = @(Get-ChildItem $kedgeFolder -Force | ForEach-Object Name)
    Say "left: $left"
    Assert (-not ($left | Where-Object { $_ -in 'bin', 'versions', 'logs' })) 'no program is left'
    Assert ($left -contains 'sessions') 'the sessions are'

    Say '== It comes back, and goes with everything'
    Assert ((Invoke-Setup (Setup 'next')) -eq 0) 'it installs'
    Assert ((Invoke-Kedge @('show', $session)) -match 'Hello!') 'the session is there again'
    Assert ((Invoke-Setup "$setupFolder\unins000.exe" @('/WITHDATA')) -eq 0) "it's removed"
    Wait-Until 'the uninstaller is gone' { -not (Test-Path $setupFolder) }
    $after = Get-Traces
    $traces = @(Compare-Object $before $after | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })
    $traces | ForEach-Object { Say "trace: $_" }
    Assert ($traces.Count -eq 0) 'nothing of it is left'
    Say 'All is well.'
} catch {
    Say "FAILED: $_"
    Say $_.ScriptStackTrace
    try { Save-Picture 'failed' } catch { Say "no picture: $_" }
    Get-Process | Where-Object { $_.Path -like "$kedgeFolder\*" -or $_.Name -like '*setup*' } | Format-Table Id, Name, MainWindowTitle, Path -AutoSize | Out-String -Width 200 | Write-Host
    if (Test-Path "$kedgeFolder\logs") { Copy-Item "$kedgeFolder\logs" "$Results\logs" -Recurse -Force }
    if (Test-Path "$kedgeFolder\versions\state") { Copy-Item "$kedgeFolder\versions\state" $Results }
    exit 1
}
