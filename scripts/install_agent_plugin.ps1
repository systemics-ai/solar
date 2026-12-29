# Install Solar's native MCP server (`solar-mcp.exe`) and `solar-browser` agent skill
# across Antigravity (`agy` / Orca), Codex, Cursor, OpenCode, and shared ~/.agents on Windows.
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir

$Candidates = @(
    (Join-Path $ScriptDir "solar-mcp.exe"),
    (Join-Path $env:LOCALAPPDATA "Programs\Solar\solar-mcp.exe"),
    (Join-Path $RepoRoot "target\solar-windows\Solar\solar-mcp.exe"),
    (Join-Path $RepoRoot "target\release\solar-mcp.exe")
)

$SrcMcp = $Candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $SrcMcp) {
    throw "solar-mcp.exe not found. Install Solar or run: pwsh scripts/package_windows.ps1 release"
}

$SkillSrcCandidates = @(
    (Join-Path $ScriptDir "skills\solar-browser\SKILL.md"),
    (Join-Path $RepoRoot "skills\solar-browser\SKILL.md")
)
$SkillSrc = $SkillSrcCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1

$LocalBin = Join-Path $HOME ".local\bin"
New-Item -ItemType Directory -Force -Path $LocalBin | Out-Null
$McpBin = Join-Path $LocalBin "solar-mcp.exe"
Copy-Item -Force $SrcMcp $McpBin
Write-Host "Installed binary -> $McpBin"

# 1. Install/sync `solar-browser` skill into detected local agent skill directories
if ($SkillSrc) {
    $SkillBases = @(
        (Join-Path $HOME ".agents\skills"),
        (Join-Path $HOME ".gemini\config\skills"),
        (Join-Path $HOME ".gemini\antigravity\skills"),
        (Join-Path $HOME ".gemini\antigravity-cli\skills"),
        (Join-Path $HOME ".codex\skills"),
        (Join-Path $HOME ".cursor\skills"),
        (Join-Path $HOME ".config\opencode\skills")
    )
    foreach ($Base in $SkillBases) {
        $Parent = Split-Path -Parent $Base
        if ((Test-Path $Base) -or (Test-Path $Parent)) {
            $DestDir = Join-Path $Base "solar-browser"
            New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
            Copy-Item -Force $SkillSrc (Join-Path $DestDir "SKILL.md")
            Write-Host "Installed skill  -> $(Join-Path $DestDir 'SKILL.md')"
        }
    }
}

# 2. Register/update MCP server with Antigravity / Orca (`agy mcp add`)
$AgyCmd = Get-Command agy -ErrorAction SilentlyContinue
if ($AgyCmd) {
    try { & $AgyCmd.Source mcp remove solar 2>$null | Out-Null } catch {}
    try {
        & $AgyCmd.Source mcp add solar -- $McpBin serve 2>$null | Out-Null
        Write-Host "Registered MCP   -> Antigravity / Orca ($($AgyCmd.Source))"
    } catch {}
}

function Update-JsonMcpConfig([string]$Path, [string]$ServerKey, [hashtable]$Entry, [string]$RootKey = "mcpServers") {
    $Data = @{}
    if (Test-Path $Path) {
        try {
            $Parsed = Get-Content -Raw -Path $Path | ConvertFrom-Json -AsHashtable
            if ($Parsed -is [hashtable]) { $Data = $Parsed }
        } catch {
            $Data = @{}
        }
    }
    if (-not $Data.ContainsKey($RootKey) -or $Data[$RootKey] -isnot [hashtable]) {
        $Data[$RootKey] = @{}
    }
    $Data[$RootKey][$ServerKey] = $Entry
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
    $Data | ConvertTo-Json -Depth 16 | Set-Content -Path $Path -Encoding UTF8
}

$GeminiConfig = Join-Path $HOME ".gemini\config\mcp_config.json"
if (Test-Path (Split-Path -Parent $GeminiConfig)) {
    Update-JsonMcpConfig -Path $GeminiConfig -ServerKey "solar" -Entry @{
        command  = $McpBin
        args     = @("serve")
        disabled = $false
    }
    Write-Host "Synced MCP       -> Gemini / Antigravity config ($GeminiConfig)"
}

$CursorConfig = Join-Path $HOME ".cursor\mcp.json"
if (Test-Path (Split-Path -Parent $CursorConfig)) {
    Update-JsonMcpConfig -Path $CursorConfig -ServerKey "solar" -Entry @{
        command = $McpBin
        args    = @("serve")
    }
    Write-Host "Registered MCP   -> Cursor ($CursorConfig)"
}

$OpenCodeConfig = Join-Path $HOME ".config\opencode\opencode.json"
if (Test-Path (Split-Path -Parent $OpenCodeConfig)) {
    Update-JsonMcpConfig -Path $OpenCodeConfig -RootKey "mcp" -ServerKey "solar" -Entry @{
        type    = "local"
        command = @($McpBin, "serve")
        enabled = $true
    }
    Write-Host "Registered MCP   -> OpenCode ($OpenCodeConfig)"
}

$CodexConfig = Join-Path $HOME ".codex\config.toml"
if (Test-Path (Split-Path -Parent $CodexConfig)) {
    $Content = if (Test-Path $CodexConfig) { Get-Content -Raw -Path $CodexConfig } else { "" }
    $Escaped = $McpBin.Replace("\", "\\")
    $Block = "[mcp_servers.solar]`ncommand = `"$Escaped`"`nargs = [`"serve`"]`n"
    $Pattern = "(?ms)^\[mcp_servers\.solar\]\s*\r?\n.*?(?=^\[|\z)"
    if ([regex]::IsMatch($Content, $Pattern)) {
        $NewContent = [regex]::Replace($Content, $Pattern, $Block)
    } else {
        $Sep = if (-not $Content -or $Content.EndsWith("`n`n")) { "" } elseif ($Content.EndsWith("`n")) { "`n" } else { "`n`n" }
        $NewContent = $Content + $Sep + $Block
    }
    Set-Content -Path $CodexConfig -Value $NewContent -Encoding UTF8 -NoNewline
    Write-Host "Registered MCP   -> Codex ($CodexConfig)"
}

# 3. Fast stdio JSON-RPC self-check
$Req = @(
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"install-check","version":"0.1"}}}',
    '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
) -join "`n"

$Output = $Req | & $McpBin serve
$ToolCount = 0
foreach ($Line in ($Output -split "`r?`n")) {
    if (-not $Line.Trim()) { continue }
    $Msg = $Line | ConvertFrom-Json
    if ($Msg.id -eq 2) {
        $ToolCount = @($Msg.result.tools).Count
        break
    }
}
Write-Host "Verified MCP     -> stdio tools/list returned $ToolCount tools"
if ($ToolCount -lt 1) {
    throw "solar-mcp.exe stdio self-check returned 0 tools!"
}
Write-Host "Done! Local Windows tools now have the 'solar' MCP server ($ToolCount tools) and 'solar-browser' skill."
