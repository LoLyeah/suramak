<#
.SYNOPSIS
Verifies and copies the pinned sherpa-onnx Windows DLLs into a staging directory.

.DESCRIPTION
Reads packaging/sherpa-dlls-windows.tsv, looks for each DLL in -SourceDir (with
fallback recovery from $env:LOCALAPPDATA\sherpa-rs and target\release\deps),
verifies exact byte size and SHA-256 against the manifest, and copies them to
-DestDir. Refuses to copy unverified or mismatched binaries.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$DestDir,
    [string]$SourceDir = "target/release",
    [string]$Manifest = "packaging/sherpa-dlls-windows.tsv"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $Manifest)) {
    throw "Manifest not found: $Manifest"
}

New-Item -ItemType Directory -Force -Path $DestDir | Out-Null

$searchDirs = @($SourceDir, (Join-Path $SourceDir "deps"))
if ($env:LOCALAPPDATA) {
    $cacheRoot = Join-Path $env:LOCALAPPDATA "sherpa-rs"
    if (Test-Path $cacheRoot) {
        $searchDirs += $cacheRoot
    }
}

$entries = Get-Content $Manifest | Where-Object {
    $trimmed = $_.Trim()
    $trimmed.Length -gt 0 -and -not $trimmed.StartsWith("#")
}

if (-not $entries) {
    throw "No DLL entries found in $Manifest"
}

foreach ($line in $entries) {
    $parts = $line -split "`t"
    if ($parts.Count -ne 3) {
        throw "Malformed manifest line: $line"
    }
    $name = $parts[0].Trim()
    $expectedBytes = [int64]$parts[1].Trim()
    $expectedSha = $parts[2].Trim().ToLowerInvariant()

    $found = $null
    foreach ($dir in $searchDirs) {
        if (-not (Test-Path $dir)) { continue }
        $direct = Join-Path $dir $name
        if (Test-Path $direct) {
            $found = $direct
            break
        }
        $nested = Get-ChildItem -Path $dir -Recurse -File -Filter $name -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($nested) {
            $found = $nested.FullName
            break
        }
    }

    if (-not $found) {
        throw "$name not found in search paths: $($searchDirs -join ', ') (build with --features parakeet first)"
    }

    $actualBytes = (Get-Item $found).Length
    if ($actualBytes -ne $expectedBytes) {
        throw "$name size mismatch: expected $expectedBytes bytes, got $actualBytes bytes ($found)"
    }

    $actualSha = (Get-FileHash -Path $found -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -ne $expectedSha) {
        throw "$name sha256 mismatch: expected $expectedSha, got $actualSha ($found)"
    }

    $dest = Join-Path $DestDir $name
    Copy-Item -Path $found -Destination $dest -Force
    Write-Host "sherpa: bundled $name ($actualBytes bytes, sha256 verified) -> $dest"
}
