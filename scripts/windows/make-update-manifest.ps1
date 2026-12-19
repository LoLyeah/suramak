<#
.SYNOPSIS
Generates and Ed25519-signs update-windows-x86_64.json for GitHub Releases.

.DESCRIPTION
Builds the schema-v1 Windows update manifest from the release tag, the matching
CHANGELOG.md section, and the SHA-256 + byte size of the built installer and
portable zip. Signs the raw manifest bytes with Ed25519 using
$env:WINDOWS_UPDATE_ED_KEY (base64 32-byte PKCS#8 or 32-byte seed via Python
cryptography / OpenSSL — or skips with a GitHub Actions warning when unset,
matching scripts/make-appcast.sh).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,
    [Parameter(Mandatory = $true)]
    [string]$InstallerPath,
    [Parameter(Mandatory = $true)]
    [string]$PortablePath,
    [string]$OutDir = "build/windows-update"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $InstallerPath)) { throw "Installer not found: $InstallerPath" }
if (-not (Test-Path $PortablePath))  { throw "Portable zip not found: $PortablePath" }

$version = $Tag.TrimStart('v')
$repoUrl = "https://github.com/LoLyeah/suramak"

# Extract matching CHANGELOG.md section.
$notesLines = @()
if (Test-Path "CHANGELOG.md") {
    $inSection = $false
    foreach ($line in Get-Content "CHANGELOG.md") {
        if ($line -match "^## \[$([regex]::Escape($version))\]") {
            $inSection = $true
            continue
        }
        if ($inSection -and $line -match '^## \[') {
            break
        }
        if ($inSection) {
            $notesLines += $line
        }
    }
}
$notesMd = ($notesLines -join "`n").Trim()
if ([string]::IsNullOrWhiteSpace($notesMd)) {
    $notesMd = "See CHANGELOG.md."
}

$instItem = Get-Item $InstallerPath
$portItem = Get-Item $PortablePath
$instSha  = (Get-FileHash -Path $InstallerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$portSha  = (Get-FileHash -Path $PortablePath  -Algorithm SHA256).Hash.ToLowerInvariant()

$manifest = [ordered]@{
    schema       = 1
    version      = $version
    tag          = $Tag
    published_at = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    notes_md     = $notesMd
    installer    = [ordered]@{
        url    = "$repoUrl/releases/download/$Tag/$($instItem.Name)"
        sha256 = $instSha
        bytes  = [int64]$instItem.Length
    }
    portable     = [ordered]@{
        url    = "$repoUrl/releases/download/$Tag/$($portItem.Name)"
        sha256 = $portSha
        bytes  = [int64]$portItem.Length
    }
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$manifestPath = Join-Path $OutDir "update-windows-x86_64.json"
$sigPath      = Join-Path $OutDir "update-windows-x86_64.json.sig"

$json = $manifest | ConvertTo-Json -Depth 5
[System.IO.File]::WriteAllText((Resolve-Path $OutDir).Path + "\update-windows-x86_64.json", $json, [System.Text.UTF8Encoding]::new($false))
Write-Host "update-manifest: wrote $manifestPath"

if ([string]::IsNullOrWhiteSpace($env:WINDOWS_UPDATE_ED_KEY)) {
    Write-Host "::warning::WINDOWS_UPDATE_ED_KEY is not set — skipping Windows update manifest signing. The release ships without a signed Windows update feed and the Windows updater stays dormant."
    Remove-Item -Path $manifestPath -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $sigPath -Force -ErrorAction SilentlyContinue
    exit 0
}

# Sign with OpenSSL (raw Ed25519 PEM passed via env var -> temp file deleted immediately).
$keyTmp = Join-Path ([System.IO.Path]::GetTempPath()) ("suramak-ed-" + [guid]::NewGuid().ToString("N") + ".pem")
$sigBin = Join-Path ([System.IO.Path]::GetTempPath()) ("suramak-sig-" + [guid]::NewGuid().ToString("N") + ".bin")
try {
    $pemBytes = [System.Convert]::FromBase64String($env:WINDOWS_UPDATE_ED_KEY.Trim())
    [System.IO.File]::WriteAllBytes($keyTmp, $pemBytes)
    $openssl = Get-Command openssl.exe -ErrorAction SilentlyContinue
    if (-not $openssl) {
        $gitOpenssl = "C:\Program Files\Git\usr\bin\openssl.exe"
        if (Test-Path $gitOpenssl) { $openssl = Get-Item $gitOpenssl }
        else { throw "openssl.exe not found to sign Windows update manifest" }
    }
    $opensslPath = if ($openssl -is [System.IO.FileInfo]) { $openssl.FullName } else { $openssl.Source }
    & $opensslPath pkeyutl -sign -inkey $keyTmp -rawin -in $manifestPath -out $sigBin
    if ($LASTEXITCODE -ne 0) { throw "openssl Ed25519 sign failed with exit code $LASTEXITCODE" }
    $sigB64 = [System.Convert]::ToBase64String([System.IO.File]::ReadAllBytes($sigBin))
    [System.IO.File]::WriteAllText((Resolve-Path $OutDir).Path + "\update-windows-x86_64.json.sig", "$sigB64`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "update-manifest: wrote $sigPath"
} finally {
    Remove-Item -Path $keyTmp -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $sigBin -Force -ErrorAction SilentlyContinue
}
