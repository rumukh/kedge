# How much the transpiler and the type checker add to a program, in MB.
param([string[]]$Profiles = @('release', 'small'))

$name = if ($IsWindows) { 'size.exe' } else { 'size' }
foreach ($build in $Profiles) {
    foreach ($features in '', 'oxc', 'tsrs', 'oxc,tsrs') {
        cargo build --quiet --profile $build --manifest-path "$PSScriptRoot/Cargo.toml" --example size --no-default-features --features $features
        $size = (Get-Item "$PSScriptRoot/../target/$build/examples/$name").Length / 1MB
        '{0,-8} {1,-10} {2,6:N2}' -f $build, $(if ($features) { $features } else { 'nothing' }), $size
    }
}
