# Whether the window of Sepulkit stays on its virtual desktop when Sepulkit changes to another version.
#
# Windows only answers questions about these desktops to the user who sees them. On the computers of
# CI, that's an administrator, so here, Sepulkit gets a folder of its own and is allowed to run as one.

param(
    # These have the archives of both releases, see `test.ps1`.
    [Parameter(Mandatory)] [string] $Folder,
    # For pictures.
    [Parameter(Mandatory)] [string] $Results
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This opens windows and virtual desktops. Only CI should do that.' }

$place = Join-Path ([IO.Path]::GetTempPath()) 'sepulkit-desktops'
New-Item -ItemType Directory "$place\sepulkit", $Results -Force | Out-Null
$env:SEPULKIT_FOLDER = "$place\sepulkit"
'{ "administrator": true }' | Set-Content "$env:SEPULKIT_FOLDER\settings.json"

function Say([string] $what) { Write-Host "$((Get-Date).ToString('HH:mm:ss')) $what" }
function Assert([bool] $isTrue, [string] $what) {
    if (-not $isTrue) { throw "This isn't true: $what" }
    Say "- $what"
}

function Save-Picture([string] $name) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = [System.Drawing.Bitmap]::new($screen.Width, $screen.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($picture)
    $graphics.CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
    $picture.Save("$Results\desktops $name.png")
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
[ComImport, Guid("a5cd92ff-29be-454c-8d04-d82879fb3f1b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IVirtualDesktopManager {
    [PreserveSig] int IsWindowOnCurrentVirtualDesktop(IntPtr window, out bool isThere);
    [PreserveSig] int GetWindowDesktopId(IntPtr window, out Guid desktop);
}
public static class Desktops {
    [DllImport("user32")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);

    static IVirtualDesktopManager Manager() {
        var type = Type.GetTypeFromCLSID(new Guid("aa509086-5ca9-4c25-8f95-589d3c07b48a"));
        return (IVirtualDesktopManager) Activator.CreateInstance(type);
    }

    public static bool IsHere(IntPtr window) {
        bool isHere;
        Marshal.ThrowExceptionForHR(Manager().IsWindowOnCurrentVirtualDesktop(window, out isHere));
        return isHere;
    }

    public static Guid Of(IntPtr window) {
        Guid desktop;
        Marshal.ThrowExceptionForHR(Manager().GetWindowDesktopId(window, out desktop));
        return desktop;
    }

    public static void Press(params byte[] keys) {
        foreach (byte key in keys) keybd_event(key, 0, 0, UIntPtr.Zero);
        Array.Reverse(keys);
        foreach (byte key in keys) keybd_event(key, 0, 2, UIntPtr.Zero);
    }
}
"@

# The window of this version, as soon as it's the only one.
function Get-Window([string] $version) {
    $end = (Get-Date).AddSeconds(90)
    while ((Get-Date) -lt $end) {
        $apps = @(Get-Process | Where-Object { $_.Path -like "$place\*\sepulkit-desktop.exe" -and $_.MainWindowHandle -ne 0 })
        if ($apps.Count -eq 1 -and $apps[0].Path -like "*\versions\$version\*") {
            Say "- the window of $version is the only one"
            return $apps[0].MainWindowHandle
        }
        Start-Sleep -Milliseconds 200
    }
    throw "There's no window of $version."
}

function Install([string] $which) {
    New-Item -ItemType Directory "$place\$which" | Out-Null
    tar -xzf "$Folder\$which\sepulkit-windows-x86_64.tar.gz" -C "$place\$which"
    & "$place\$which\sepulkit-windows-x86_64\sepulkit.exe" install 2>&1 | Write-Host
    if ($LASTEXITCODE -ne 0) { throw "$which can't be installed." }
    (Get-Content "$Folder\$which\release.json" | ConvertFrom-Json).number
}

try {
    $first = Install 'first'
    Start-Process "$env:SEPULKIT_FOLDER\bin\sepulkit-desktop.exe"
    $window = Get-Window $first
    Start-Sleep 2
    $desktop = [Desktops]::Of($window)
    Assert ([Desktops]::IsHere($window)) "it's on this desktop"
    Say 'The user opens another desktop.'
    [Desktops]::Press(0x5B, 0x11, 0x44) # Win+Ctrl+D
    Start-Sleep 3
    Assert (-not [Desktops]::IsHere($window)) "the window isn't on this one"
    Save-Picture 'before'

    $next = Install 'next'
    $window = Get-Window $next
    Assert (-not [Desktops]::IsHere($window)) "the next window isn't on this one either"
    Assert ([Desktops]::Of($window) -eq $desktop) "it's where the last one was"
    Save-Picture 'after'
    [Desktops]::Press(0x5B, 0x11, 0x25) # Win+Ctrl+Left
    Start-Sleep 3
    Assert ([Desktops]::IsHere($window)) 'there it is'
    Save-Picture 'back'
} catch {
    try { Save-Picture 'failed' } catch { Say "no picture: $_" }
    Copy-Item "$env:SEPULKIT_FOLDER\logs" "$Results\desktops-logs" -Recurse -Force -ErrorAction SilentlyContinue
    throw
} finally {
    & "$place\first\sepulkit-windows-x86_64\sepulkit.exe" uninstall --yes --with-data 2>&1 | Write-Host
    Remove-Item Env:SEPULKIT_FOLDER
}
Say 'All is well.'
