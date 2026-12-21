#!/usr/bin/env bash
# Install Solar's native MCP server (`solar-mcp`) and `solar-browser` agent skill
# across Claude Code, Claude Desktop, Antigravity (`agy` / Orca), Codex, and Cursor.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_MCP="/Applications/Solar.app/Contents/MacOS/solar-mcp"
TARGET_MCP="$ROOT/target/release/solar-mcp"

if [ -x "$APP_MCP" ]; then
  SRC_MCP="$APP_MCP"
elif [ -x "$TARGET_MCP" ]; then
  SRC_MCP="$TARGET_MCP"
else
  echo "solar-mcp binary not found. Build Solar first with: bash scripts/package_macos.sh release" >&2
  exit 1
fi

MCP_BIN="$HOME/.local/bin/solar-mcp"

# 1. Install CLI binary into ~/.local/bin/solar-mcp (unlink first + ad-hoc sign for Apple Silicon)
mkdir -p "$HOME/.local/bin"
rm -f "$MCP_BIN"
cp "$SRC_MCP" "$MCP_BIN"
chmod +x "$MCP_BIN"
codesign --force --sign - "$MCP_BIN" >/dev/null 2>&1 || true
echo "Installed binary -> $MCP_BIN"

# 2. Install `solar-browser` skill into every detected local agent skills directory
for SKILL_BASE in \
  "$HOME/.agents/skills" \
  "$HOME/.claude/skills" \
  "$HOME/.gemini/config/skills" \
  "$HOME/.cursor/skills" \
  "$HOME/.codex/skills"
do
  PARENT="$(dirname "$SKILL_BASE")"
  if [ -d "$SKILL_BASE" ] || [ -d "$PARENT" ]; then
    mkdir -p "$SKILL_BASE/solar-browser"
    cp "$ROOT/skills/solar-browser/SKILL.md" "$SKILL_BASE/solar-browser/SKILL.md"
    echo "Installed skill  -> $SKILL_BASE/solar-browser/SKILL.md"
  fi
done

# 3. Register MCP server with Claude Code (`claude mcp add`)
if command -v claude >/dev/null 2>&1; then
  claude mcp remove solar -s user >/dev/null 2>&1 || true
  claude mcp add solar -s user -- "$MCP_BIN" serve >/dev/null 2>&1 && \
    echo "Registered MCP   -> Claude Code (user scope)" || true
fi

# 4. Register MCP server with Antigravity / Orca (`agy mcp add`)
if command -v agy >/dev/null 2>&1; then
  agy mcp remove solar >/dev/null 2>&1 || true
  agy mcp add solar -- "$MCP_BIN" serve >/dev/null 2>&1 && \
    echo "Registered MCP   -> Antigravity / Orca (agy)" || true
fi

# 5. Register MCP server in Codex (`~/.codex/config.toml`)
if [ -f "$HOME/.codex/config.toml" ]; then
  if ! grep -q '^\[mcp_servers\.solar\]' "$HOME/.codex/config.toml"; then
    cat >> "$HOME/.codex/config.toml" <<EOF

[mcp_servers.solar]
command = "$MCP_BIN"
args = ["serve"]
EOF
    echo "Registered MCP   -> Codex ($HOME/.codex/config.toml)"
  else
    echo "MCP already set  -> Codex ($HOME/.codex/config.toml)"
  fi
fi

# 6. Register MCP server in Cursor (`~/.cursor/mcp.json`)
if [ -d "$HOME/.cursor" ]; then
  python3 - "$HOME/.cursor/mcp.json" "$MCP_BIN" <<'PY'
import json, os, sys
path, bin_path = sys.argv[1], sys.argv[2]
data = {}
if os.path.exists(path):
    try:
        with open(path) as f:
            data = json.load(f)
    except Exception:
        data = {}
data.setdefault("mcpServers", {})["solar"] = {
    "command": bin_path,
    "args": ["serve"],
}
with open(path, "w") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
  echo "Registered MCP   -> Cursor ($HOME/.cursor/mcp.json)"
fi

# 7. Register MCP server in Claude Desktop (`claude_desktop_config.json`)
CLAUDE_DESKTOP="$HOME/Library/Application Support/Claude/claude_desktop_config.json"
if [ -f "$CLAUDE_DESKTOP" ]; then
  python3 - "$CLAUDE_DESKTOP" "$MCP_BIN" <<'PY'
import json, sys
path, bin_path = sys.argv[1], sys.argv[2]
with open(path) as f:
    data = json.load(f)
data.setdefault("mcpServers", {})["solar"] = {
    "command": bin_path,
    "args": ["serve"],
}
with open(path, "w") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
  echo "Registered MCP   -> Claude Desktop ($CLAUDE_DESKTOP)"
fi

echo "Done! All local tools now have the 'solar' MCP server and 'solar-browser' skill."
