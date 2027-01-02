<#
Says which tests have failed in a run on GitHub, and what each of them has said.

    why-failed.ps1 -Run 53245772533
#>
param([Parameter(Mandatory)][long]$Run, [int]$Lines = 20, [int]$Attempt)
$repository = 'rumukh/sepulkit'
$runs = "repos/$repository/actions/runs/$Run"
if ($Attempt) { $runs += "/attempts/$Attempt" }
$jobs = gh api --paginate "$runs/jobs?per_page=100" --jq '.jobs[] | select(.conclusion == "failure") | "\(.id) \(.name)"'
if (-not $jobs) { 'No job has failed so far.'; return }
foreach ($job in $jobs) {
    $id, $name = $job -split ' ', 2
    "=== $name"
    $log = @(gh api "repos/$repository/actions/jobs/$id/logs" --allow-escape-sequences) -replace '^\S+Z ', ''
    $found = $false
    for ($at = 0; $at -lt $log.Count; $at++) {
        if ($log[$at] -match '^---- (\S+) stdout ----') {
            $found = $true
            "--- $($Matches[1])"
            $rest = $log[($at + 1)..([Math]::Min($log.Count, $at + $Lines) - 1)]
            foreach ($line in $rest) { if ($line -match '^(---- |failures:)') { break }; if ($line) { "    $line" } }
        } elseif ($log[$at] -match '^test (\S+) \.\.\. FAILED \(') {
            # A test of the window. What it has said comes before this line, and after the one of the test before.
            $found = $true
            "--- $($Matches[1])"
            $from = $at - 1
            while ($from -gt 0 -and $log[$from] -notmatch '^test \S+ \.\.\. ') { $from-- }
            for ($line = $from + 1; $line -lt $at; $line++) { if ($log[$line] -match 'panicked at') { "    $($log[$line])"; "    $($log[$line + 1])" } }
        }
    }
    if (-not $found) {
        # It wasn't a test.
        $errors = 0..($log.Count - 1) | Where-Object { $log[$_] -match '^##\[error\]|^error(\[|:)' } | Select-Object -First 3
        foreach ($at in $errors) { $log[[Math]::Max(0, $at - $Lines)..$at] | ForEach-Object { "    $_" } }
    }
}
