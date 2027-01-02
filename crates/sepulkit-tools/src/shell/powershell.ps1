# PowerShell gets this as its `-Command`, without the comments and the indentation. It waits for one
# command, runs it as if it had been started with it, and reports what the command has changed.
#
# It can't contain a double quote, because Windows PowerShell gets those wrong.

# PowerShell asks the console something for every line it writes. When the CPU is busy, waiting for
# a turn after each answer can make it a hundred times slower. This only concerns PowerShell's own
# main thread and none of the programs it starts.
[Threading.Thread]::CurrentThread.Priority = 'AboveNormal'

[Console]::OutputEncoding = $OutputEncoding = [Text.UTF8Encoding]::new($false)
$ProgressPreference = 'SilentlyContinue'
if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }

# Windows protects the folder of a process, and by itself, PowerShell leaves that one where it was when a command
# goes to another folder. So nobody could delete the one in which the command has started, not even the command.
# .NET also starts there with relative paths. Windows PowerShell has no way to change that.
if ($PSVersionTable.PSVersion.Major -ge 7) {
    $ExecutionContext.InvokeCommand.LocationChangedAction = {
        try {
            [Environment]::CurrentDirectory = $ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
        } catch { $Error.RemoveAt(0) }
    }
}

# Everything of ours is in this one variable, so that commands don't run into it, and none of them
# can remove it. The encoding replaces what isn't valid, such as half an emoji. By default that would
# be an error.
New-Variable __sepulkit -Option Constant -Value @{
    in = [IO.Pipes.AnonymousPipeClientStream]::new('In', '{message}')
    out = [IO.BinaryWriter]::new([IO.Pipes.AnonymousPipeClientStream]::new('Out', '{notes}'), [Text.UTF8Encoding]::new($false))
    command = $null
    worked = $null
    # An error from `Write-Error` shows the line that has called the command. Only for the first line
    # of a script it doesn't, and so this one is a script of its own. With the explicit `Out-Default`,
    # everything is written once it's done, even a table that PowerShell was still laying out.
    run = [scriptblock]::Create('. $__sepulkit.command | Out-Default')

    # Reads a message, does what it says and returns the command. If anything goes wrong, nothing
    # may run.
    prepare = {
        param($stream)
        trap { break }
        $in = [IO.BinaryReader]::new($stream)
        $folder = $in.ReadString()
        for ($left = $in.ReadInt32(); $left -gt 0; $left--) {
            $name = $in.ReadString()
            $value = $in.ReadString()
            if ($value[0] -eq '=') { $value = $value.Substring(1) } else { $value = [NullString]::Value }
            [Environment]::SetEnvironmentVariable($name, $value)
        }
        $text = $in.ReadString()
        $in.Dispose()
        try {
            Set-Location -LiteralPath $folder -ErrorAction Stop
            [Environment]::CurrentDirectory = $folder
        } catch {
            $__sepulkit.out.Write('folder')
            throw
        }
        # The additional line keeps whether the last statement worked. That can't be seen from
        # outside. It doesn't fit behind every command, so there's another try without it. The
        # empty line in between is for a command that ends in a backtick.
        $keep = '$__sepulkit.worked = $?'
        $tries = @(($text + [string]::new([char]10, 2) + $keep), $text)
        if ($text -match '\breturn\b') {
            # That line would never run, so there's one in front of each `return`, too.
            $tree = [Management.Automation.Language.Parser]::ParseInput($text, [ref]$null, [ref]$null)
            $changed = $tries[0]
            $returns = @($tree.FindAll({
                param($it)
                $it -is [Management.Automation.Language.ReturnStatementAst] -and
                    ($it.Parent -is [Management.Automation.Language.StatementBlockAst] -or
                        $it.Parent -is [Management.Automation.Language.NamedBlockAst])
            }, $false))
            [array]::Reverse($returns)
            foreach ($return in $returns) {
                $what = if ($return.Pipeline) { $return.Pipeline.Extent.Text + '; ' }
                $start = $return.Extent.StartOffset
                $changed = $changed.Remove($start, $return.Extent.EndOffset - $start).Insert($start, $what + $keep + '; return')
            }
            $tries = @($changed) + $tries
        }
        foreach ($try in $tries) {
            $problems = $null
            $tree = [Management.Automation.Language.Parser]::ParseInput($try, [ref]$null, [ref]$problems)
            if (-not $problems) { return $tree.GetScriptBlock() }
        }
        foreach ($problem in $problems) { [Console]::Error.WriteLine($problem) }
        $__sepulkit.worked = $false
    }

    # Writes an exit code, if it's known, then the current folder and all environment variables. A `!`
    # behind the code means that it's about PowerShell itself, and not from a program. A loop over the
    # variables would take several milliseconds.
    report = {
        param($out, $code)
        $all = [Environment]::GetEnvironmentVariables()
        $names = [object[]]::new($all.Count)
        $values = [object[]]::new($all.Count)
        $all.Keys.CopyTo($names, 0)
        $all.Values.CopyTo($values, 0)
        $out.Write([string]$code)
        $out.Write($ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath)
        $out.Write([string]::Join([string][char]0, $names))
        $out.Write([string]::Join([string][char]0, $values))
        $out.Flush()
    }
}

# After `exit` and `throw` nothing below runs any more, but this does. A `try` around the command
# would catch these too, but it changes how PowerShell deals with other errors.
$null = Register-EngineEvent PowerShell.Exiting -SupportEvent -Action { & $__sepulkit.report $__sepulkit.out }

# PowerShell is slow at everything it does for the first time. So it practises until the first byte
# of a message arrives. None of this has any effect.
& {
    $knock = $__sepulkit.in.ReadAsync([byte[]]::new(1), 0, 1)
    $steps = {
        $message = [IO.MemoryStream]::new()
        $writer = [IO.BinaryWriter]::new($message)
        $writer.Write($pwd.ProviderPath)
        $writer.Write(1)
        $writer.Write('SEPULKIT_PRACTICE')
        $writer.Write('-')
        $writer.Write('')
        $message.Position = 0
        . (& $__sepulkit.prepare $message) | Out-Default
        & $__sepulkit.report ([IO.BinaryWriter]::new([IO.MemoryStream]::new()))
    }, {
        cmd /d /c exit 0
    }, {
        Get-ChildItem $PSHOME | Select-Object -First 1
    }, {
        Get-Item nowhere
    }, {
        Get-Content $env:windir\win.ini | Select-String sepulkit | Where-Object { $_ } | ForEach-Object { $_ }
    }, {
        Get-Item . | Select-Object Name | Format-Table
        Test-Path nowhere
    }
    foreach ($step in $steps) {
        if ($knock.IsCompleted) { break }
        $null = & $step *>&1 | Out-String
    }
    $Error.Clear()
    $global:LASTEXITCODE = 0
    $__sepulkit.worked = $null
    # PowerShell itself changes variables when it starts, so this is what to compare with later. There's
    # no exit code yet. In its place is the number of this process, by which others find what it has
    # started.
    & $__sepulkit.report $__sepulkit.out $PID
    # Otherwise .NET would do this just when the command arrives.
    if (-not $knock.IsCompleted) { [GC]::Collect() }
    $null = $knock.Result
}

try { $__sepulkit.command = & $__sepulkit.prepare $__sepulkit.in } catch {
    [Console]::Error.WriteLine($_)
    $__sepulkit.out.Flush()
    # Unlike `exit`, this reports nothing.
    [Environment]::Exit(1)
}
# From here on, the command may have done something.
$__sepulkit.out.Write('started')
$__sepulkit.out.Flush()
if ($__sepulkit.command) { . $__sepulkit.run }
& $__sepulkit.report $__sepulkit.out $(
    if ($__sepulkit.worked -ne $false) { 0 }
    elseif ($LASTEXITCODE) { $LASTEXITCODE }
    # For Windows PowerShell, a program has failed as soon as it writes to a redirected `2>`.
    elseif ($PSVersionTable.PSVersion.Major -lt 6 -and $Error.Count -and $Error[0].FullyQualifiedErrorId -like 'NativeCommandError*') { 0 }
    else { '1!' }
)
