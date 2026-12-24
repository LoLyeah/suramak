<#
.SYNOPSIS
Validates a staged Windows Suramak package (pinned sherpa DLLs + static-CRT EXEs).

.DESCRIPTION
1. Asserts every DLL listed in packaging/sherpa-dlls-windows.tsv exists in
   -StageDir with exact matching byte size and SHA-256.
2. Runs dumpbin /dependents on suramak.exe and suramak-cli.exe to prove zero
   direct VCRUNTIME/MSVCP imports (static CRT invariant) and verifies
   sherpa-onnx-c-api.dll is delay-loaded rather than eagerly imported.
3. With -NegativeTest, temporarily hides each pinned DLL in turn and asserts
   that validation fails, then restores it and re-verifies pass.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$StageDir,
    [string]$Manifest = "packaging/sherpa-dlls-windows.tsv",
    [switch]$ExpectVulkan,
    [switch]$NegativeTest
)

$ErrorActionPreference = "Stop"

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

function Read-Manifest {
    param([string]$Path)
    if (-not (Test-Path $Path)) { throw "Manifest not found: $Path" }
    $rows = @()
    foreach ($line in Get-Content $Path) {
        $t = $line.Trim()
        if ($t.Length -eq 0 -or $t.StartsWith("#")) { continue }
        $p = $t -split "`t"
        if ($p.Count -ne 3) { throw "Malformed manifest line: $line" }
        $rows += [pscustomobject]@{
            Name  = $p[0].Trim()
            Bytes = [int64]$p[1].Trim()
            Sha   = $p[2].Trim().ToLowerInvariant()
        }
    }
    if ($rows.Count -eq 0) { throw "No entries in $Path" }
    return $rows
}

function Assert-DllsValid {
    param([string]$Dir, $Rows)
    foreach ($row in $Rows) {
        $p = Join-Path $Dir $row.Name
        if (-not (Test-Path $p)) {
            throw "Missing pinned DLL: $p"
        }
        $sz = (Get-Item $p).Length
        if ($sz -ne $row.Bytes) {
            throw "DLL size mismatch for $($row.Name): expected $($row.Bytes), got $sz"
        }
        $sha = (Get-FileHash -Path $p -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($sha -ne $row.Sha) {
            throw "DLL sha256 mismatch for $($row.Name): expected $($row.Sha), got $sha"
        }
    }
}

$rows = Read-Manifest -Path $Manifest
$dumpbin = Find-Dumpbin

Assert-DllsValid -Dir $StageDir -Rows $rows
Write-Host "DLL-PIN-OK: all $($rows.Count) sherpa-onnx DLL(s) verified in $StageDir"

foreach ($exe in @("suramak.exe", "suramak-cli.exe")) {
    $exePath = Join-Path $StageDir $exe
    if (-not (Test-Path $exePath)) {
        throw "Missing executable: $exePath"
    }
    $deps = & $dumpbin /dependents $exePath | Out-String
    if ($LASTEXITCODE -ne 0) { throw "dumpbin /dependents failed on $exePath" }
    if ($deps -match '(?im)^\s*(vcruntime|msvcp)') {
        throw "Dynamic VC++ runtime import found in $exe — static CRT (+crt-static) is broken!`n$deps"
    }
    if ($deps -notmatch '(?i)Image has the following delay load dependencies:[\s\S]*sherpa-onnx-c-api\.dll') {
        throw "Expected sherpa-onnx-c-api.dll to be delay-loaded in $exe!`n$deps"
    }
    if ($ExpectVulkan) {
        if ($deps -notmatch '(?i)Image has the following delay load dependencies:[\s\S]*vulkan-1\.dll') {
            throw "Expected vulkan-1.dll to be delay-loaded in $exe!`n$deps"
        }
        $eagerSection = ($deps -split '(?i)Image has the following delay load dependencies:')[0]
        if ($eagerSection -match '(?im)^\s*vulkan-1\.dll\s*$') {
            throw "vulkan-1.dll must be delay-loaded (not eagerly imported) in $exe!`n$deps"
        }
        Write-Host "PE-CRT-OK: $exe (no VCRUNTIME/MSVCP imports, sherpa-onnx-c-api.dll + vulkan-1.dll delay-loaded)"
    } else {
        Write-Host "PE-CRT-OK: $exe (no VCRUNTIME/MSVCP imports, sherpa-onnx-c-api.dll delay-loaded)"
    }
}

if ($NegativeTest) {
    foreach ($row in $rows) {
        $p = Join-Path $StageDir $row.Name
        $bak = "$p.hidden-test"
        Move-Item -Path $p -Destination $bak -Force
        $failed = $false
        try {
            Assert-DllsValid -Dir $StageDir -Rows $rows
        } catch {
            $failed = $true
        } finally {
            Move-Item -Path $bak -Destination $p -Force
        }
        if (-not $failed) {
            throw "Negative test FAILED: hiding $($row.Name) did not fail validation!"
        }
        Write-Host "NEGATIVE-TEST-OK: hiding $($row.Name) was rejected"
    }
    Assert-DllsValid -Dir $StageDir -Rows $rows
    Write-Host "NEGATIVE-TEST-RESTORE-OK: all DLLs restored and re-verified"
}
