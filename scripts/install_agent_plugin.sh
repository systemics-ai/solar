#!/usr/bin/env bash
# Install Solar's native MCP server (`solar-mcp`) and `solar-browser` agent skill
# across Antigravity (`agy` / Orca), Codex, Cursor, OpenCode, and shared ~/.agents.
set -euo pipefail

export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_MCP="/Applications/Solar.app/Contents/MacOS/solar-mcp"
LINUX_MCP="$HOME/.local/share/solar/solar-mcp"
TARGET_MCP="$ROOT/target/release/solar-mcp"
DEBUG_MCP="$ROOT/target/debug/solar-mcp"

if [ -x "$APP_MCP" ]; then
  SRC_MCP="$APP_MCP"
elif [ -x "$LINUX_MCP" ]; then
  SRC_MCP="$LINUX_MCP"
elif [ -x "$TARGET_MCP" ]; then
  SRC_MCP="$TARGET_MCP"
elif [ -x "$DEBUG_MCP" ]; then
  SRC_MCP="$DEBUG_MCP"
else
  echo "solar-mcp binary not found. Build Solar first with: cargo build --release -p solar-mcp (or bash scripts/package_macos.sh / bash scripts/package_linux.sh)" >&2
  exit 1
fi

MCP_BIN="$HOME/.local/bin/solar-mcp"

# 1. Install CLI binary into ~/.local/bin/solar-mcp (unlink first + ad-hoc sign on macOS)
mkdir -p "$HOME/.local/bin"
rm -f "$MCP_BIN"
cp "$SRC_MCP" "$MCP_BIN"
chmod +x "$MCP_BIN"
if [ "$(uname -s)" = "Darwin" ]; then
  codesign --force --sign - "$MCP_BIN" >/dev/null 2>&1 || true
fi
echo "Installed binary -> $MCP_BIN"

# 2. Install/sync `solar-browser` skill into every detected local agent skills directory
for SKILL_BASE in \
  "$HOME/.agents/skills" \
  "$HOME/.gemini/config/skills" \
  "$HOME/.codex/skills" \
  "$HOME/.cursor/skills" \
  "$HOME/.config/opencode/skills"
do
  PARENT="$(dirname "$SKILL_BASE")"
  if [ -d "$SKILL_BASE" ] || [ -d "$PARENT" ]; then
    mkdir -p "$SKILL_BASE/solar-browser"
    cp "$ROOT/skills/solar-browser/SKILL.md" "$SKILL_BASE/solar-browser/SKILL.md"
    echo "Installed skill  -> $SKILL_BASE/solar-browser/SKILL.md"
  fi
done

# Ensure Antigravity desktop & CLI skill directories point at ~/.agents/skills/solar-browser
for AGY_DIR in "$HOME/.gemini/antigravity" "$HOME/.gemini/antigravity-cli"; do
  if [ -d "$AGY_DIR" ]; then
    mkdir -p "$AGY_DIR/skills"
    if [ -d "$HOME/.agents/skills/solar-browser" ]; then
      rm -rf "$AGY_DIR/skills/solar-browser"
      ln -s "$HOME/.agents/skills/solar-browser" "$AGY_DIR/skills/solar-browser"
      echo "Linked skill     -> $AGY_DIR/skills/solar-browser -> ~/.agents/skills/solar-browser"
    else
      mkdir -p "$AGY_DIR/skills/solar-browser"
      cp "$ROOT/skills/solar-browser/SKILL.md" "$AGY_DIR/skills/solar-browser/SKILL.md"
      echo "Installed skill  -> $AGY_DIR/skills/solar-browser/SKILL.md"
    fi
  fi
done

# 3. Register/update MCP server with Antigravity / Orca (`agy mcp add` + ~/.gemini/config/mcp_config.json)
AGY_BIN=""
if command -v agy >/dev/null 2>&1; then
  AGY_BIN="$(command -v agy)"
elif [ -x "$HOME/.local/bin/agy" ]; then
  AGY_BIN="$HOME/.local/bin/agy"
fi
if [ -n "$AGY_BIN" ]; then
  "$AGY_BIN" mcp remove solar >/dev/null 2>&1 || true
  "$AGY_BIN" mcp add solar -- "$MCP_BIN" serve >/dev/null 2>&1 && \
    echo "Registered MCP   -> Antigravity / Orca ($AGY_BIN)" || true
fi

if [ -d "$HOME/.gemini/config" ]; then
  python3 - "$HOME/.gemini/config/mcp_config.json" "$MCP_BIN" <<'PY'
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
    "disabled": False,
}
with open(path, "w") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
  echo "Synced MCP       -> Gemini / Antigravity config ($HOME/.gemini/config/mcp_config.json)"
fi

# 4. Register/update MCP server in Codex (`~/.codex/config.toml`)
if [ -d "$HOME/.codex" ]; then
  python3 - "$HOME/.codex/config.toml" "$MCP_BIN" <<'PY'
import os, re, sys
path, bin_path = sys.argv[1], sys.argv[2]
content = ""
if os.path.exists(path):
    with open(path) as f:
        content = f.read()
block = f'[mcp_servers.solar]\ncommand = "{bin_path}"\nargs = ["serve"]\n'
pattern = re.compile(r'(?ms)^\[mcp_servers\.solar\]\s*\n.*?(?=^\[|\Z)')
if pattern.search(content):
    new_content = pattern.sub(block, content)
else:
    sep = "" if (not content or content.endswith("\n\n")) else ("\n" if content.endswith("\n") else "\n\n")
    new_content = content + sep + block
with open(path, "w") as f:
    f.write(new_content)
PY
  echo "Registered MCP   -> Codex ($HOME/.codex/config.toml)"
fi

# 5. Register/update MCP server in Cursor (`~/.cursor/mcp.json`)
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

# 6. Register/update MCP server in OpenCode (`~/.config/opencode/opencode.json`)
if [ -d "$HOME/.config/opencode" ]; then
  python3 - "$HOME/.config/opencode/opencode.json" "$MCP_BIN" <<'PY'
import json, os, sys
path, bin_path = sys.argv[1], sys.argv[2]
data = {}
if os.path.exists(path):
    try:
        with open(path) as f:
            data = json.load(f)
    except Exception:
        data = {}
data.setdefault("mcp", {})["solar"] = {
    "type": "local",
    "command": [bin_path, "serve"],
    "enabled": True,
}
with open(path, "w") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
  echo "Registered MCP   -> OpenCode ($HOME/.config/opencode/opencode.json)"
fi

# 7. Fast stdio JSON-RPC self-check
TOOL_COUNT="$(
  printf '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"install-check","version":"0.1"}}}\n{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}\n' \
  | "$MCP_BIN" serve \
  | python3 -c '
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("id") == 2:
        print(len(msg.get("result", {}).get("tools", [])))
        sys.exit(0)
print(0)
'
)"
echo "Verified MCP     -> stdio tools/list returned ${TOOL_COUNT} tools"
if [ "$TOOL_COUNT" -lt 1 ]; then
  echo "Error: solar-mcp stdio self-check returned 0 tools!" >&2
  exit 1
fi
echo "Done! All local tools now have the 'solar' MCP server (${TOOL_COUNT} tools) and 'solar-browser' skill."
