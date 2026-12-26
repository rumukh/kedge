# PowerShell gets this as its `-Command`, without the comments and the indentation. It waits for one
# command, runs it as if it had been started with it, and reports what the command has changed.
#
# It can't contain a double quote, because Windows PowerShell gets those wrong.

[Console]::OutputEncoding = $OutputEncoding = [Text.UTF8Encoding]::new($false)
$ProgressPreference = 'SilentlyContinue'
if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }

# Everything of ours is in this one variable, so that commands don't run into it.
$__kedge = @{
    in = [IO.Pipes.AnonymousPipeClientStream]::new('In', '{message}')
    out = [IO.BinaryWriter]::new([IO.Pipes.AnonymousPipeClientStream]::new('Out', '{notes}'))
    command = $null
    worked = $null

    # Reads a message, does what it says and returns the command.
    prepare = {
        param($stream)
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
        Set-Location -LiteralPath $folder
        [Environment]::CurrentDirectory = $folder
        # The additional line keeps whether the last statement worked. That can't be seen from
        # outside. It doesn't fit behind every command, so there's a second try without it.
        foreach ($end in ([char]10 + '$__kedge.worked = $?'), '') {
            $problems = $null
            $tree = [Management.Automation.Language.Parser]::ParseInput($text + $end, [ref]$null, [ref]$problems)
            if (-not $problems) { return $tree.GetScriptBlock() }
        }
        foreach ($problem in $problems) { [Console]::Error.WriteLine($problem) }
        $__kedge.worked = $false
    }

    # Writes an exit code, if it's known, then the current folder and all environment variables.
    # A loop over the variables would take several milliseconds.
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
$null = Register-EngineEvent PowerShell.Exiting -SupportEvent -Action { & $__kedge.report $__kedge.out }

# PowerShell is slow at everything it does for the first time. So it practises until the first byte
# of a message arrives. None of this has any effect.
& {
    $knock = $__kedge.in.ReadAsync([byte[]]::new(1), 0, 1)
    $steps = {
        $message = [IO.MemoryStream]::new()
        $writer = [IO.BinaryWriter]::new($message)
        $writer.Write($pwd.ProviderPath)
        $writer.Write(1)
        $writer.Write('KEDGE_PRACTICE')
        $writer.Write('-')
        $writer.Write('')
        $message.Position = 0
        . (& $__kedge.prepare $message) | Out-Default
        & $__kedge.report ([IO.BinaryWriter]::new([IO.MemoryStream]::new()))
    }, {
        cmd /d /c exit 0
    }, {
        Get-ChildItem $PSHOME | Select-Object -First 1
    }, {
        Get-Item nowhere
    }, {
        Get-Content $env:windir\win.ini | Select-String kedge | Where-Object { $_ } | ForEach-Object { $_ }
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
    $__kedge.worked = $null
    # PowerShell itself changes variables when it starts, so this is what to compare with later.
    & $__kedge.report $__kedge.out
    # Otherwise .NET would do this just when the command arrives.
    if (-not $knock.IsCompleted) { [GC]::Collect() }
    $null = $knock.Result
}

$__kedge.command = & $__kedge.prepare $__kedge.in
# From here on, the command may have done something.
$__kedge.out.Write('started')
$__kedge.out.Flush()
# With the explicit `Out-Default`, everything is written once this line is done, even a table that
# PowerShell was still laying out.
if ($__kedge.command) { . $__kedge.command | Out-Default }
& $__kedge.report $__kedge.out $(if ($__kedge.worked -ne $false) { 0 } elseif ($LASTEXITCODE) { $LASTEXITCODE } else { 1 })
