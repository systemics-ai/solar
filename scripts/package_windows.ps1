# Package Solar Browser for Windows distribution:
#   1. Fetches CEF 158 Windows runtime (scripts/fetch_cef.ps1)
#   2. Builds solar.exe, solar-helper.exe, and solar-mcp.exe
#   3. Stages target/solar-windows/Solar/ with binaries + CEF DLLs/resources/locales
#   4. Optionally Authenticode-signs binaries if WINDOWS_PFX_PATH or WINDOWS_SIGN_THUMBPRINT is set
#   5. Creates Solar-<ver>-<arch>-portable.zip
#   6. Creates Solar-<ver>-<arch>-setup.exe via NSIS (makensis.exe)
#   7. Emits SHA256SUMS-windows.txt
param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",
    [string]$Arch = "x64",
    [string]$CefPath = $(if ($env:CEF_PATH) { $env:CEF_PATH } else { Join-Path $env:LOCALAPPDATA "cef-158" })
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$CargoToml = Get-Content -Raw -Path (Join-Path $Root "Cargo.toml")
$VersionMatch = [regex]::Match($CargoToml, '(?m)^version\s*=\s*"([^"]+)"')
$Version = if ($VersionMatch.Success) { $VersionMatch.Groups[1].Value } else { "0.1.0" }

$OutDir = Join-Path $Root "target\solar-windows"
$StageDir = Join-Path $OutDir "Solar"
$PortableZip = Join-Path $OutDir "Solar-$Version-$Arch-portable.zip"
$InstallerExe = Join-Path $OutDir "Solar-$Version-$Arch-setup.exe"
$ChecksumsFile = Join-Path $OutDir "SHA256SUMS-windows.txt"

Write-Host "==> Fetching CEF 158 Windows distribution..."
& (Join-Path $Root "scripts\fetch_cef.ps1") -CefPath $CefPath
$env:CEF_PATH = $CefPath

Write-Host "==> Building Solar ($Profile, v$Version, $Arch)..."
if ($Profile -eq "release") {
    cargo build --release --bin solar --bin solar-helper --bin solar-mcp --manifest-path (Join-Path $Root "Cargo.toml")
    $BinDir = Join-Path $Root "target\release"
} else {
    cargo build --bin solar --bin solar-helper --bin solar-mcp --manifest-path (Join-Path $Root "Cargo.toml")
    $BinDir = Join-Path $Root "target\debug"
}
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

# Resolve CEF runtime directory (flat export-cef-dir layout or Release/ subdir)
$CefRuntimeDir = if (Test-Path (Join-Path $CefPath "libcef.dll")) {
    $CefPath
} elseif (Test-Path (Join-Path $CefPath "Release\libcef.dll")) {
    Join-Path $CefPath "Release"
} else {
    throw "libcef.dll not found under $CefPath"
}
$CefResourcesDir = if (Test-Path (Join-Path $CefPath "Resources\icudtl.dat")) {
    Join-Path $CefPath "Resources"
} else {
    $CefRuntimeDir
}

Write-Host "==> Staging distribution -> $StageDir"
if (Test-Path $OutDir) {
    Remove-Item -Recurse -Force $OutDir
}
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

# 1. Copy compiled executables
foreach ($Exe in @("solar.exe", "solar-helper.exe", "solar-mcp.exe")) {
    Copy-Item -Force (Join-Path $BinDir $Exe) (Join-Path $StageDir $Exe)
}

# 2. Copy CEF runtime files (DLLs, snapshots, resources, vk_swiftshader, locales)
foreach ($Ext in @("*.dll", "*.bin", "*.dat", "*.pak", "*.json")) {
    Get-ChildItem -Path $CefRuntimeDir -Filter $Ext -File -ErrorAction SilentlyContinue | ForEach-Object {
        Copy-Item -Force $_.FullName (Join-Path $StageDir $_.Name)
    }
    if ($CefResourcesDir -ne $CefRuntimeDir) {
        Get-ChildItem -Path $CefResourcesDir -Filter $Ext -File -ErrorAction SilentlyContinue | ForEach-Object {
            Copy-Item -Force $_.FullName (Join-Path $StageDir $_.Name)
        }
    }
}

$LocalesSrc = Join-Path $CefResourcesDir "locales"
if (-not (Test-Path $LocalesSrc)) {
    $LocalesSrc = Join-Path $CefRuntimeDir "locales"
}
if (Test-Path $LocalesSrc) {
    Copy-Item -Recurse -Force $LocalesSrc (Join-Path $StageDir "locales")
}

# 3. Bundle license, agent skill, and PowerShell MCP installer helper
Copy-Item -Force (Join-Path $Root "LICENSE") (Join-Path $StageDir "LICENSE")
Copy-Item -Force (Join-Path $Root "scripts\install_agent_plugin.ps1") (Join-Path $StageDir "install_agent_plugin.ps1")
$SkillDest = Join-Path $StageDir "skills\solar-browser"
New-Item -ItemType Directory -Force -Path $SkillDest | Out-Null
Copy-Item -Force (Join-Path $Root "skills\solar-browser\SKILL.md") (Join-Path $SkillDest "SKILL.md")

# 4. Optional Authenticode signing helper
function Invoke-SignFile([string]$FilePath) {
    $SignTool = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if (-not $SignTool) {
        $KitRoots = @("${env:ProgramFiles(x86)}\Windows Kits\10\bin")
        foreach ($Kit in $KitRoots) {
            if (Test-Path $Kit) {
                $Found = Get-ChildItem -Path $Kit -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -match "\\x64\\signtool\.exe$" } |
                    Sort-Object FullName -Descending |
                    Select-Object -First 1
                if ($Found) { $SignTool = $Found; break }
            }
        }
    }
    if (-not $SignTool) {
        Write-Warning "signtool.exe not found; skipping signing for $FilePath"
        return
    }
    $TimestampUrl = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { "http://timestamp.digicert.com" }
    if ($env:WINDOWS_PFX_PATH) {
        $Args = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256", "/f", $env:WINDOWS_PFX_PATH)
        if ($env:WINDOWS_PFX_PASSWORD) { $Args += @("/p", $env:WINDOWS_PFX_PASSWORD) }
        $Args += $FilePath
        & $SignTool.Source @Args
    } elseif ($env:WINDOWS_SIGN_THUMBPRINT) {
        & $SignTool.Source sign /fd SHA256 /tr $TimestampUrl /td SHA256 /sha1 $env:WINDOWS_SIGN_THUMBPRINT $FilePath
    }
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed for $FilePath (exit $LASTEXITCODE)"
    }
}

if ($env:WINDOWS_PFX_PATH -or $env:WINDOWS_SIGN_THUMBPRINT) {
    Write-Host "==> Signing executables..."
    foreach ($Exe in @("solar.exe", "solar-helper.exe", "solar-mcp.exe")) {
        Invoke-SignFile (Join-Path $StageDir $Exe)
    }
}

# 5. Create portable ZIP archive
Write-Host "==> Creating portable archive: $PortableZip"
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $PortableZip -CompressionLevel Optimal -Force

# 6. Build NSIS setup installer (.exe)
$Makensis = Get-Command makensis.exe -ErrorAction SilentlyContinue
if (-not $Makensis) {
    $FallbackNsis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    if (Test-Path $FallbackNsis) {
        $Makensis = Get-Item $FallbackNsis
    } else {
        throw "makensis.exe not found. Install NSIS (e.g. choco install nsis -y or winget install NSIS.NSIS)."
    }
}
$NsisPath = if ($Makensis.Source) { $Makensis.Source } else { $Makensis.FullName }

Write-Host "==> Building NSIS installer: $InstallerExe"
& $NsisPath `
    "-DVERSION=$Version" `
    "-DARCH=$Arch" `
    "-DDIST_DIR=$StageDir" `
    "-DOUT_FILE=$InstallerExe" `
    "-DICON_FILE=$(Join-Path $Root 'crates\solar-app\Resources\AppIcon.ico')" `
    "-DLICENSE_FILE=$(Join-Path $Root 'LICENSE')" `
    (Join-Path $Root "installer\windows\solar.nsi")
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}

if ($env:WINDOWS_PFX_PATH -or $env:WINDOWS_SIGN_THUMBPRINT) {
    Invoke-SignFile $InstallerExe
}

# 7. Emit SHA256SUMS-windows.txt
$Lines = @()
foreach ($Artifact in @($InstallerExe, $PortableZip)) {
    $Hash = (Get-FileHash -Algorithm SHA256 -Path $Artifact).Hash.ToLower()
    $Name = Split-Path -Leaf $Artifact
    $Lines += "$Hash  $Name"
}
$Lines | Set-Content -Path $ChecksumsFile -Encoding ASCII

Write-Host ""
Write-Host "Windows packaging complete:"
Get-Item $InstallerExe, $PortableZip, $ChecksumsFile | Select-Object Name, Length
