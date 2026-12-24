<#
.SYNOPSIS
Builds and benchmarks the opt-in Windows Vulkan GPU backend (M29.1) against CPU.

.DESCRIPTION
Requires the LunarG Vulkan SDK (sets $env:VULKAN_SDK and provides glslc.exe +
vulkan-1.lib) and a Visual Studio C++ Build Tools / Ninja environment.

1. Verifies VULKAN_SDK, glslc, and dumpbin are available.
2. Builds `suramak-cli --release --features vulkan` with `+crt-static`.
3. Runs `dumpbin /dependents` to prove zero VCRUNTIME/MSVCP imports and that
   `vulkan-1.dll` is delay-loaded (never eagerly imported).
4. Runs `suramak-cli doctor` to record detected Vulkan devices and VRAM.
5. Benchmarks `--engine cpu` vs `--engine vulkan` on `fixtures/audio/en.wav` and
   `fixtures/audio/id.wav` for each requested model id (default: tiny, small,
   turbo-q5-0) and prints a Markdown summary table for `docs/reports/M29a-vulkan-gate.md`.
#>
[CmdletBinding()]
param(
    [string[]]$Models = @("tiny", "small", "turbo-q5-0"),
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

if (-not $env:VULKAN_SDK -or -not (Test-Path $env:VULKAN_SDK)) {
    throw "VULKAN_SDK is not set or does not exist. Install the LunarG Vulkan SDK (1.3+) and reopen PowerShell."
}

$glslc = Get-Command glslc.exe -ErrorAction SilentlyContinue
if (-not $glslc) {
    $candidate = Join-Path $env:VULKAN_SDK "Bin\glslc.exe"
    if (Test-Path $candidate) {
        $env:PATH = "$(Join-Path $env:VULKAN_SDK 'Bin');$env:PATH"
    } else {
        throw "glslc.exe not found on PATH or under $env:VULKAN_SDK\Bin"
    }
}

function Find-Dumpbin {
    $cmd = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $roots = @(
        "${env:ProgramFiles}\Microsoft Visual Studio",
        "${env:ProgramW6432}\Microsoft Visual Studio",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio"
    ) | Where-Object { $_ -and (Test-Path $_) }
    foreach ($root in $roots) {
        $hit = Get-ChildItem -Path $root -Recurse -File -Filter dumpbin.exe -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match 'Hostx64\\x64\\dumpbin\.exe$' } |
            Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    throw "dumpbin.exe not found (run from Visual Studio Developer PowerShell)"
}

$env:RUST_TEST_THREADS            = "1"
$env:CMAKE_POLICY_DEFAULT_CMP0091 = "NEW"
$env:CMAKE_MSVC_RUNTIME_LIBRARY   = "MultiThreaded"
$env:CMAKE_TOOLCHAIN_FILE         = Join-Path $PWD "scripts\windows\msvc-static-crt.cmake"
$env:GGML_NATIVE                  = "OFF"
$env:GGML_AVX2                    = "ON"

if (-not $SkipBuild) {
    Write-Host "Building suramak-cli --release --features vulkan ..."
    cargo build --release -p suramak-cli --features vulkan
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}

$cli = Join-Path $PWD "target\release\suramak-cli.exe"
if (-not (Test-Path $cli)) { throw "Expected binary not found: $cli" }

$dumpbin = Find-Dumpbin
$deps = & $dumpbin /dependents $cli | Out-String
if ($LASTEXITCODE -ne 0) { throw "dumpbin /dependents failed" }
if ($deps -match '(?im)^\s*(vcruntime|msvcp)') {
    throw "Dynamic VC++ runtime import found in suramak-cli.exe!`n$deps"
}
if ($deps -notmatch '(?i)Image has the following delay load dependencies:[\s\S]*vulkan-1\.dll') {
    throw "Expected vulkan-1.dll to be delay-loaded in suramak-cli.exe!`n$deps"
}
$eagerSection = ($deps -split '(?i)Image has the following delay load dependencies:')[0]
if ($eagerSection -match '(?im)^\s*vulkan-1\.dll\s*$') {
    throw "vulkan-1.dll is eagerly imported instead of delay-loaded!`n$deps"
}
$sizeMb = [math]::Round((Get-Item $cli).Length / 1MB, 2)
Write-Host "PE-OK: suramak-cli.exe ($sizeMb MiB, +crt-static, vulkan-1.dll delay-loaded)"

Write-Host "`n--- suramak-cli doctor ---"
& $cli doctor
if ($LASTEXITCODE -ne 0) { throw "suramak-cli doctor failed" }

$outDir = Join-Path $PWD "build\bench-vulkan"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$fixtures = @(
    @{ Label = "en"; Path = "fixtures\audio\en.wav"; Lang = "en" },
    @{ Label = "id"; Path = "fixtures\audio\id.wav"; Lang = "id" }
)

$ModelList = @($Models | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })

Write-Host "`n| Model | Clip | CPU (s) | Vulkan (s) | Speedup |"
Write-Host "|---|---|---:|---:|---:|"

foreach ($model in $ModelList) {
    foreach ($fx in $fixtures) {
        $cpuSw = [System.Diagnostics.Stopwatch]::StartNew()
        & $cli transcribe $fx.Path --model $model --lang $fx.Lang --engine cpu --standalone --formats txt --out-dir $outDir | Out-Null
        $cpuSw.Stop()
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "Skipping $model / $($fx.Label): CPU run failed (is the model downloaded?)"
            continue
        }

        $vkSw = [System.Diagnostics.Stopwatch]::StartNew()
        & $cli transcribe $fx.Path --model $model --lang $fx.Lang --engine vulkan --standalone --formats txt --out-dir $outDir | Out-Null
        $vkSw.Stop()
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "Vulkan run failed for $model / $($fx.Label)"
            continue
        }

        $cpuS = [math]::Round($cpuSw.Elapsed.TotalSeconds, 3)
        $vkS  = [math]::Round($vkSw.Elapsed.TotalSeconds, 3)
        $speedup = if ($vkS -gt 0) { "{0:N2}x" -f ($cpuS / $vkS) } else { "n/a" }
        Write-Host "| $model | $($fx.Label) | $cpuS | $vkS | $speedup |"
    }
}
