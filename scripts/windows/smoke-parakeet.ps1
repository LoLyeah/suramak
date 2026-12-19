<#
.SYNOPSIS
Clean-directory dynamic-load smoke test for Windows Parakeet/Diarization runtime.

.DESCRIPTION
Copies -StageDir into a fresh temporary directory, scrubs PATH down to Windows
system directories only, executes suramak-cli.exe doctor, and asserts that
Parakeet is compiled in and the sherpa-onnx runtime loads cleanly from the
application directory without dev/cargo paths.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$StageDir
)

$ErrorActionPreference = "Stop"

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("suramak-parakeet-smoke-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

$origPath = $env:PATH
try {
    Copy-Item -Path (Join-Path $StageDir "*") -Destination $tempDir -Recurse -Force
    $cli = Join-Path $tempDir "suramak-cli.exe"
    if (-not (Test-Path $cli)) {
        throw "suramak-cli.exe missing from staged directory $StageDir"
    }

    # Scrub PATH so no cargo/target/sherpa-rs directories can satisfy DLL loading.
    $sysRoot = if ($env:SystemRoot) { $env:SystemRoot } else { "C:\Windows" }
    $env:PATH = "$sysRoot\System32;$sysRoot"

    $output = & $cli doctor 2>&1 | Out-String
    $rc = $LASTEXITCODE
    Write-Host $output
    if ($rc -ne 0) {
        throw "suramak-cli.exe doctor exited with code $rc in clean directory"
    }
    if ($output -notmatch 'compiled in \(sherpa-onnx linked') {
        throw "Expected Parakeet to report compiled in; output did not match"
    }
    if ($output -notmatch 'runtime:\s+ok') {
        throw "Expected sherpa-onnx runtime to load cleanly in clean directory; output did not match"
    }
    Write-Host "PARAKEET-CLEAN-SMOKE-OK: sherpa-onnx runtime loaded cleanly from $tempDir"
} finally {
    $env:PATH = $origPath
    if (Test-Path $tempDir) {
        Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
