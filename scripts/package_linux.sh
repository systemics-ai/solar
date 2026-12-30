#!/usr/bin/env bash
# Package Solar Browser for Linux distribution:
#   1. Ensures CEF 158 Linux runtime is available in CEF_PATH
#   2. Builds solar, solar-helper, and solar-mcp
#   3. Stages target/solar-linux/Solar/ with binaries, CEF 158 runtime, skill & LICENSE
#   4. Emits target/solar-linux/Solar-<ver>-linux-<arch>.tar.gz and SHA256SUMS-linux.txt
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${1:-release}"
ARCH="$(uname -m)"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
VERSION="${VERSION:-0.1.1}"
CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef-158}"

export CEF_PATH
bash "$ROOT/scripts/fetch_cef.sh"

CARGO_FLAGS=()
if [ "$PROFILE" = "release" ]; then
  CARGO_FLAGS+=(--release)
fi

echo "==> Building Solar for Linux ($PROFILE, v${VERSION}, ${ARCH})..."
(
  cd "$ROOT"
  cargo build "${CARGO_FLAGS[@]}" -p solar-app -p solar-cef-helper -p solar-mcp
)

BIN_DIR="$ROOT/target/$PROFILE"
OUT_DIR="$ROOT/target/solar-linux"
STAGE="$OUT_DIR/Solar"
TARBALL="$OUT_DIR/Solar-${VERSION}-linux-${ARCH}.tar.gz"

rm -rf "$STAGE" "$TARBALL"
mkdir -p "$STAGE/locales" "$STAGE/skills/solar-browser"

cp "$BIN_DIR/solar" "$STAGE/solar"
cp "$BIN_DIR/solar-helper" "$STAGE/solar-helper"
cp "$BIN_DIR/solar-mcp" "$STAGE/solar-mcp"
chmod +x "$STAGE/solar" "$STAGE/solar-helper" "$STAGE/solar-mcp"

# Copy CEF 158 runtime files beside binaries ($ORIGIN rpath resolves libcef.so automatically)
for item in \
  libcef.so \
  libEGL.so \
  libGLESv2.so \
  libvk_swiftshader.so \
  libvulkan.so.1 \
  vk_swiftshader_icd.json \
  icudtl.dat \
  v8_context_snapshot.bin \
  chrome_100_percent.pak \
  chrome_200_percent.pak \
  resources.pak \
  chrome-sandbox
do
  if [ -f "$CEF_PATH/$item" ]; then
    cp -a "$CEF_PATH/$item" "$STAGE/$item"
  fi
done

if [ -d "$CEF_PATH/locales" ]; then
  cp -a "$CEF_PATH/locales/." "$STAGE/locales/"
fi

cp "$ROOT/LICENSE" "$STAGE/LICENSE"
cp "$ROOT/skills/solar-browser/SKILL.md" "$STAGE/skills/solar-browser/SKILL.md"
cp "$ROOT/scripts/install_agent_plugin.sh" "$STAGE/install_agent_plugin.sh"
chmod +x "$STAGE/install_agent_plugin.sh"

cat > "$STAGE/solar.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Solar
Comment=Native agent-first browser with embedded Chromium 158 and MCP automation
Exec=solar %u
Terminal=false
Categories=Network;WebBrowser;
MimeType=x-scheme-handler/http;x-scheme-handler/https;x-scheme-handler/solar;
StartupNotify=true
DESKTOP

echo "==> Creating Linux archive: $TARBALL"
tar -C "$OUT_DIR" -czf "$TARBALL" Solar

(
  cd "$OUT_DIR"
  sha256sum "$(basename "$TARBALL")" > SHA256SUMS-linux.txt
)

echo "==> Packaged Linux build:"
ls -lh "$TARBALL" "$OUT_DIR/SHA256SUMS-linux.txt"
