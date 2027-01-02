<#
Waits for runs on GitHub, and ends as soon as it's clear how they go. The Mac often gets no machine, so nobody waits for
it. At the end, it says what has become of that one so far.

    wait-runs.ps1 -Runs 53239619581,53239616907

0: everything that counts is green. 1: something has failed. 3: a job that tries out a release hangs. 4: it takes too long.
#>
param([Parameter(Mandatory)][long[]]$Runs, [int]$Minutes = 120)
$end = (Get-Date).AddMinutes($Minutes)
$last = ''
while ((Get-Date) -lt $end) {
    $jobs = foreach ($run in $Runs) {
        $text = gh run view $run --repo rumukh/sepulkit --json workflowName,status,conclusion,jobs 2>$null
        if ($LASTEXITCODE) { [pscustomobject]@{ Name = "$run"; Status = 'unknown'; Conclusion = ''; Since = $null }; continue }
        $about = $text | ConvertFrom-Json
        # As long as there are no jobs yet, the run itself stands for them.
        if (-not $about.jobs) { [pscustomobject]@{ Name = $about.workflowName; Status = $about.status; Conclusion = $about.conclusion; Since = $null }; continue }
        # Later jobs only appear when the ones before are done.
        if ($about.status -ne 'completed' -and $about.workflowName -eq 'release') {
            [pscustomobject]@{ Name = 'release: the rest'; Status = 'waiting'; Conclusion = ''; Since = $null }
        }
        foreach ($job in $about.jobs) {
            [pscustomobject]@{ Name = "$($about.workflowName): $($job.name)"; Status = $job.status; Conclusion = $job.conclusion; Since = $job.startedAt }
        }
    }
    $macs = @($jobs | Where-Object Name -Match 'macos')
    $jobs = @($jobs | Where-Object Name -NotMatch 'macos')
    $now = ($jobs | ForEach-Object { "$($_.Name)=$($_.Status)$($_.Conclusion)" }) -join ';'
    if ($now -ne $last) {
        $open = @($jobs | Where-Object Status -NE 'completed').Count
        "$(Get-Date -Format HH:mm)  $($jobs.Count - $open) of $($jobs.Count) done"
        $last = $now
    }
    $failed = @($jobs | Where-Object { $_.Status -eq 'completed' -and $_.Conclusion -cnotin 'success', 'skipped', 'neutral' })
    if ($failed) { $failed | ForEach-Object { "FAILED: $($_.Name) $($_.Conclusion)" }; exit 1 }
    if (-not @($jobs | Where-Object Status -NE 'completed')) {
        'Everything that counts is green.'
        $macs | ForEach-Object { "  $($_.Name): $(if ($_.Status -eq 'completed') { $_.Conclusion } else { $_.Status })" }
        exit 0
    }
    $stuck = @($jobs | Where-Object { $_.Status -eq 'in_progress' -and $_.Name -cmatch 'Try it on (Linux|Windows)' -and $_.Since -and ((Get-Date).ToUniversalTime() - ([datetime]$_.Since).ToUniversalTime()).TotalMinutes -gt 12 })
    if ($stuck) { $stuck | ForEach-Object { "HANGS: $($_.Name)" }; exit 3 }
    Start-Sleep -Seconds 45
}
'It takes too long.'
exit 4
