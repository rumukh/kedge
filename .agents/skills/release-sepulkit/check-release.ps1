<#
Looks at what people can download: is it the latest version, is every file whole, has the app for phones the right key,
and does Windows Defender find nothing in it? It changes nothing.

    check-release.ps1 -Tag v0.9.1
#>
param([Parameter(Mandatory)][string]$Tag)
$ErrorActionPreference = 'Stop'
$repository = 'rumukh/sepulkit'
# Of the certificate that the app for phones is signed with. Everybody can read it in there, and phones refuse an update
# with another one.
$fingerprint = '37b3ef710b9f67927a07f3a1c87e738ccaa09cb8ed441a9238248ea19089891b'
$wrong = 0

function Check([bool]$isFine, [string]$text) {
    if (-not $isFine) { $script:wrong++ }
    "$(if ($isFine) { '  ok   ' } else { '  WRONG' }) $text"
}

$folder = Join-Path ([IO.Path]::GetTempPath()) "sepulkit-$Tag-$([guid]::NewGuid())"
New-Item -ItemType Directory $folder | Out-Null
try {
    $release = gh release view $Tag --repo $repository --json isDraft,isPrerelease,body | ConvertFrom-Json
    $latest = gh release view --repo $repository --json tagName --jq .tagName
    "--- $Tag"
    Check (-not $release.isDraft -and -not $release.isPrerelease) 'it is published'
    Check ($latest -eq $Tag) "the latest one is $latest"
    "        $(($release.body -split "`n")[0])"

    gh release download $Tag --repo $repository --dir $folder
    $number = (Get-Content (Join-Path $folder 'latest.json') -Raw | ConvertFrom-Json).number
    Check ("v$number" -eq $Tag) "an update gets $number"
    $sums = @{}
    Get-Content (Join-Path $folder 'SHA256SUMS') | ForEach-Object { $hash, $name = $_ -split '\s+\*?', 2; $sums[$name] = $hash }
    foreach ($file in Get-ChildItem $folder -File | Where-Object Name -NotIn 'SHA256SUMS', 'latest.json', 'release.json') {
        $hash = (Get-FileHash $file.FullName -Algorithm SHA256).Hash
        Check ($sums[$file.Name] -eq $hash) "$($file.Name) is whole ($([math]::Round($file.Length / 1MB)) MB)"
    }

    $signer = Get-ChildItem "$env:LOCALAPPDATA\Android\Sdk\build-tools" -Recurse -Filter apksigner.jar -ErrorAction SilentlyContinue | Sort-Object FullName | Select-Object -Last 1
    $java = 'C:\Program Files\Android\Android Studio\jbr\bin\java.exe'
    if ($signer -and (Test-Path $java)) {
        $signed = & $java -jar $signer.FullName verify --print-certs (Join-Path $folder 'sepulkit-android.apk') 2>&1 | Out-String
        Check ($signed -match $fingerprint) 'the app has the right key'
    } else {
        "  ?     Without Android Studio, nobody can look at the key of the app here."
    }

    $scanner = Get-ChildItem 'C:\ProgramData\Microsoft\Windows Defender\Platform\*\MpCmdRun.exe' -ErrorAction SilentlyContinue | Sort-Object FullName | Select-Object -Last 1
    foreach ($name in 'sepulkit-windows-x86_64-setup.exe', 'sepulkit-windows-x86_64.tar.gz', 'sepulkit-android.apk') {
        if (-not $scanner) { "  ?     There's no Defender here for $name."; continue }
        & $scanner -Scan -ScanType 3 -File (Join-Path $folder $name) -DisableRemediation | Out-Null
        Check ($LASTEXITCODE -eq 0) "Defender finds nothing in $name"
    }
} finally {
    Remove-Item $folder -Recurse -Force
}
"--- $(if ($wrong) { "Wrong: $wrong." } else { 'Everything is right.' })"
exit $wrong
