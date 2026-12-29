# Idempotently fetch and unpack the CEF 158 Windows distribution into $env:CEF_PATH.
param(
    [string]$CefVersion = $(if ($env:CEF_CRATE_VERSION) { $env:CEF_CRATE_VERSION } else { "158.1.1+158.0.7" }),
    [string]$CefPath = $(if ($env:CEF_PATH) { $env:CEF_PATH } else { Join-Path $env:LOCALAPPDATA "cef-158" }),
    [string]$Target = "x86_64-pc-windows-msvc"
)

$ErrorActionPreference = "Stop"

function Test-CefDist([string]$Dir) {
    $dll = Join-Path $Dir "libcef.dll"
    $hdr = Join-Path $Dir "include\cef_api_versions.h"
    $loc = Join-Path $Dir "locales\en-US.pak"
    return (Test-Path $dll) -and (Test-Path $hdr) -and (Test-Path $loc)
}

if (Test-CefDist $CefPath) {
    Write-Host "CEF already present at $CefPath"
    exit 0
}

# Support raw CEF archive layout where binaries sit under Release/
$releaseSub = Join-Path $CefPath "Release"
if ((Test-Path (Join-Path $releaseSub "libcef.dll")) -and (Test-Path (Join-Path $CefPath "include\cef_api_versions.h"))) {
    Write-Host "CEF already present (Release/ layout) at $CefPath"
    exit 0
}

Write-Host "==> Exporting CEF $CefVersion ($Target) to $CefPath..."
$ParentDir = Split-Path -Parent $CefPath
if ($ParentDir) {
    New-Item -ItemType Directory -Force -Path $ParentDir | Out-Null
}
if (Test-Path $CefPath) {
    Remove-Item -Recurse -Force $CefPath
}

if (-not (Get-Command export-cef-dir -ErrorAction SilentlyContinue)) {
    cargo install --locked export-cef-dir --version $CefVersion
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to install export-cef-dir $CefVersion"
    }
}

export-cef-dir -t $Target --force $CefPath
if ($LASTEXITCODE -ne 0) {
    throw "export-cef-dir failed with exit code $LASTEXITCODE"
}

if (-not (Test-CefDist $CefPath)) {
    throw "ERROR: Expected CEF Windows files (libcef.dll, include\cef_api_versions.h, locales\en-US.pak) missing in $CefPath"
}

Write-Host "==> Verified CEF Windows distribution at $CefPath"
Get-Item (Join-Path $CefPath "libcef.dll") | Select-Object FullName, Length
