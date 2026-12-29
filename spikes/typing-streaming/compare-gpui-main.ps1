# Builds the spike against GPUI's main branch, for comparison with the crates.io release.
#
# gpui-kit 1.1.0 is written for gpui 0.3.0. This ports the few places that changed, in copies
# outside the repository, and replaces its optional gpui-fast backend with empty crates: both
# declare the same native library, which Cargo rejects even though gpui-fast is never built.
param(
    [string]$Revision = '9b5c8f975d1888f4d4c343af726f7a463d027bba',
    [string]$Folder = "$env:TEMP\sepulkit-gpui-main"
)
$ErrorActionPreference = 'Stop'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$registry = (Get-ChildItem "$env:USERPROFILE\.cargo\registry\src" -Directory | Where-Object { Test-Path "$($_.FullName)\gpui-base-1.1.0" } | Select-Object -First 1).FullName
if (-not $registry) { throw 'build the spike once first, to download gpui-kit' }
Remove-Item -Recurse -Force "$Folder\patched", "$Folder\stubs", "$Folder\spike" -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$Folder\patched" | Out-Null

function Edit-Source([string]$File, [string]$From, [string]$To) {
    $path = "$Folder\patched\$File"
    $text = [IO.File]::ReadAllText($path).Replace("`r`n", "`n")
    if (-not $text.Contains($From)) { throw "$File isn't what this script expects" }
    [IO.File]::WriteAllText($path, $text.Replace($From, $To))
}
foreach ($crate in 'gpui-base', 'gpui-component') { Copy-Item -Recurse "$registry\$crate-1.1.0" "$Folder\patched\$crate" }
# Scroll deltas can now be whole pages, so converting them needs the size of the view.
Edit-Source 'gpui-base\src\event.rs' 'delta.pixel_delta(line_height)' 'delta.pixel_delta(line_height, viewport)'
Edit-Source 'gpui-base\src\scroll_bounce.rs' 'pixel_delta(px(1.))' 'pixel_delta(px(1.), gpui::size(px(1.), px(1.)))'
Edit-Source 'gpui-base\src\scrollable_mask.rs' "#[cfg(feature = `"gpui-fast`")]`n                            ScrollDelta::Pages" 'ScrollDelta::Pages'
Edit-Source 'gpui-component\src\carousel\scroll_mask.rs' 'event.delta.pixel_delta(line_height);' 'event.delta.pixel_delta(line_height, bounds.size);'
# The test scheduler is no longer reachable from here.
$scheduler = "        .scheduler_executor()`n        .scheduler()`n        .as_test()`n        .is_some()"
Edit-Source 'gpui-base\src\layout_direction.rs' $scheduler '        .is_test()'
Edit-Source 'gpui-base\src\reduce_motion.rs' $scheduler '        .is_test()'
# Font features got a constructor.
Edit-Source 'gpui-component\src\time\time_field.rs' 'FontFeatures(Arc::new(vec![("tnum".into(), 1)]))' 'FontFeatures::new([(gpui::FontFeatureTag::expect_valid(*b"tnum"), 1)])'
Edit-Source 'gpui-component\src\time\time_field.rs' "#[cfg(not(feature = `"gpui-fast`"))]`nuse std::sync::Arc;`n`n" ''

$features = 'inspector', 'test-support', 'hot-reload', 'profiler', 'bench-support', 'windows-manifest-provided-by-host', 'multithreaded', 'x11', 'font-kit', 'wayland', 'runtime_shaders'
$stubs = 'gpui-fast', 'gpui-fast-platform', 'gpui-fast-web'
foreach ($stub in $stubs) {
    New-Item -ItemType Directory -Force "$Folder\stubs\$stub\src" | Out-Null
    [IO.File]::WriteAllText("$Folder\stubs\$stub\src\lib.rs", '')
    [IO.File]::WriteAllText("$Folder\stubs\$stub\Cargo.toml", "[package]`nname = `"$stub`"`nversion = `"0.1.24`"`nedition = `"2024`"`n`n[features]`ndefault = []`n" + (($features | ForEach-Object { "$_ = []" }) -join "`n"))
}

robocopy $PSScriptRoot "$Folder\spike" /MIR /XD target results /XF Cargo.lock /NFL /NDL /NJH /NJS /NP | Out-Null
$gpui = 'gpui', 'gpui_platform', 'gpui-macros', 'gpui_platform_apple', 'gpui_platform_ios', 'gpui_platform_linux', 'gpui_platform_macos', 'gpui_platform_web', 'gpui_platform_windows', 'gpui_renderer_d3d11', 'gpui_renderer_metal', 'gpui_renderer_wgpu', 'gpui_scheduler', 'gpui_shared_string', 'gpui_util', 'gpui_http_client', 'gpui_refineable', 'gpui_derive_refineable', 'gpui_sum_tree'
$patches = @($gpui | ForEach-Object { "$_ = { git = `"https://github.com/zed-industries/gpui`", rev = `"$Revision`" }" })
$patches += 'gpui-base', 'gpui-component' | ForEach-Object { "$_ = { path = `"../patched/$_`" }" }
$patches += $stubs | ForEach-Object { "$_ = { path = `"../stubs/$_`" }" }
Add-Content "$Folder\spike\Cargo.toml" ("`n[patch.crates-io]`n" + ($patches -join "`n"))
Push-Location "$Folder\spike"
cargo build --release --target-dir "$Folder\target"
Pop-Location
if ($LASTEXITCODE) { throw 'the build failed' }
"$Folder\target\release\typing-streaming.exe"
