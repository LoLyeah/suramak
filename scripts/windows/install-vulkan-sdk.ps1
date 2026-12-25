<#
.SYNOPSIS
Installs the pinned LunarG Vulkan SDK (Windows x64) silently with SHA-256 verification.

.DESCRIPTION
Used by Windows CI/release workflows (and optionally local Windows developers)
to provide `VULKAN_SDK`, `glslc.exe`, and `vulkan-1.lib` for `--features vulkan`.
No-ops cleanly when `$Root\Bin\glslc.exe` and `$Root\Lib\vulkan-1.lib` already
exist (e.g. restored from `actions/cache`), and exports `VULKAN_SDK` + `Bin` to
`GITHUB_ENV` / `GITHUB_PATH` when running under GitHub Actions.
#>
[CmdletBinding()]
param(
    [string]$Version = "1.4.370.0",
    [string]$ExpectedSha256 = "05b984f7279c82b5e4cee9db326ade1f759230fa07a37f5f1f486f158f3a4102",
    [string]$Root = ""
)

$ErrorActionPreference = "Stop"

if (-not $Root) {
    $Root = "C:\VulkanSDK\$Version"
}

$glslc = Join-Path $Root "Bin\glslc.exe"
$vkLib = Join-Path $Root "Lib\vulkan-1.lib"

if (-not (Test-Path $glslc) -or -not (Test-Path $vkLib)) {
    $url = "https://sdk.lunarg.com/sdk/download/$Version/windows/vulkan_sdk.exe"
    $tempDir = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [System.IO.Path]::GetTempPath() }
    $installer = Join-Path $tempDir "vulkansdk-windows-X64-$Version.exe"

    $downloaded = $false
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            Write-Host "Downloading LunarG Vulkan SDK $Version (attempt $attempt/3)..."
            $ProgressPreference = "SilentlyContinue"
            Invoke-WebRequest -Uri $url -OutFile $installer -UseBasicParsing
            $downloaded = $true
            break
        } catch {
            Write-Warning "Download attempt $attempt failed: $($_.Exception.Message)"
            if ($attempt -lt 3) { Start-Sleep -Seconds ($attempt * 10) }
        }
    }
    if (-not $downloaded) {
        throw "Failed to download LunarG Vulkan SDK $Version from $url"
    }

    $actualSha = (Get-FileHash -Path $installer -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -ne $ExpectedSha256.ToLowerInvariant()) {
        Remove-Item -Force -ErrorAction SilentlyContinue $installer
        throw "Vulkan SDK SHA-256 mismatch: expected $ExpectedSha256, got $actualSha"
    }
    Write-Host "Vulkan SDK $Version SHA-256 verified ($actualSha)"

    Write-Host "Installing LunarG Vulkan SDK $Version silently into $Root..."
    $proc = Start-Process -FilePath $installer `
        -ArgumentList "--root", $Root, "--accept-licenses", "--default-answer", "--confirm-command", "install" `
        -NoNewWindow -Wait -PassThru
    Remove-Item -Force -ErrorAction SilentlyContinue $installer
    if ($proc.ExitCode -ne 0) {
        throw "Vulkan SDK silent installer exited with code $($proc.ExitCode)"
    }
} else {
    Write-Host "LunarG Vulkan SDK $Version already present at $Root (cache hit)"
}

if (-not (Test-Path $glslc)) { throw "Expected glslc.exe not found at $glslc" }
if (-not (Test-Path $vkLib)) { throw "Expected vulkan-1.lib not found at $vkLib" }

if ($env:GITHUB_ENV) {
    "VULKAN_SDK=$Root" | Out-File -FilePath $env:GITHUB_ENV -Encoding utf8 -Append
}
if ($env:GITHUB_PATH) {
    (Join-Path $Root "Bin") | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
}

Write-Host "VULKAN_SDK=$Root"
& $glslc --version
if ($LASTEXITCODE -ne 0) { throw "glslc --version failed" }
