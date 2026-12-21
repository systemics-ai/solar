#!/usr/bin/env bash
# Install Solar's native MCP server (`solar-mcp`) and `solar-browser` agent skill
# for Claude Code, Antigravity (`agy`), and other local AI coding agents.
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

# 1. Install CLI symlink/binary into ~/.local/bin/solar-mcp
mkdir -p "$HOME/.local/bin"
cp "$SRC_MCP" "$HOME/.local/bin/solar-mcp"
chmod +x "$HOME/.local/bin/solar-mcp"
echo "Installed $HOME/.local/bin/solar-mcp"

# 2. Install `solar-browser` skill into ~/.agents/skills and ~/.claude/skills
for SKILL_BASE in "$HOME/.agents/skills" "$HOME/.claude/skills"; do
  if [ -d "$SKILL_BASE" ]; then
    mkdir -p "$SKILL_BASE/solar-browser"
    cp "$ROOT/skills/solar-browser/SKILL.md" "$SKILL_BASE/solar-browser/SKILL.md"
    echo "Installed skill -> $SKILL_BASE/solar-browser/SKILL.md"
  fi
done

# 3. Register MCP server with Claude Code (`claude mcp add`) if available
if command -v claude >/dev/null 2>&1; then
  claude mcp remove solar -s user >/dev/null 2>&1 || true
  claude mcp add solar -s user -- "$HOME/.local/bin/solar-mcp" serve >/dev/null 2>&1 && \
    echo "Registered MCP server 'solar' in Claude Code (user scope)" || true
fi

# 4. Register MCP server with Antigravity (`agy mcp add`) if available
if command -v agy >/dev/null 2>&1; then
  agy mcp remove solar >/dev/null 2>&1 || true
  agy mcp add solar -- "$HOME/.local/bin/solar-mcp" serve >/dev/null 2>&1 && \
    echo "Registered MCP server 'solar' in Antigravity (agy)" || true
fi

echo "Done! Agents can now control Solar Browser via the 'solar' MCP server or 'solar-mcp' CLI."
