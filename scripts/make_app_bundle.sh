#!/usr/bin/env bash
# Assemble target/solar/Solar.app so macOS gives the Rust binary a real bundle,
# Dock identity, URL schemes, and the amber-sun app icon.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${1:-release}"
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
APP="$ROOT/target/solar/Solar.app"

export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
if [ -d "$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin" ]; then
  export PATH="$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin:$PATH"
fi

if [ "$PROFILE" = "release" ]; then
  cargo build --release --bin solar --bin solar-mcp --manifest-path "$ROOT/Cargo.toml"
  BIN_DIR="$ROOT/target/release"
else
  cargo build --bin solar --bin solar-mcp --manifest-path "$ROOT/Cargo.toml"
  BIN_DIR="$ROOT/target/debug"
fi

# Extract workspace version from Cargo.toml
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
VERSION="${VERSION:-0.1.0}"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN_DIR/solar" "$APP/Contents/MacOS/solar"
cp "$BIN_DIR/solar-mcp" "$APP/Contents/MacOS/solar-mcp"
chmod +x "$APP/Contents/MacOS/solar" "$APP/Contents/MacOS/solar-mcp"
if [ "$PROFILE" = "release" ]; then
  strip -x "$APP/Contents/MacOS/solar" "$APP/Contents/MacOS/solar-mcp" 2>/dev/null || true
fi

cp "$ROOT/crates/solar-app/Info.plist" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist" >/dev/null
cp "$ROOT/crates/solar-app/Resources/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# Sign bundle (ad-hoc by default; hardened runtime when using a Developer ID identity).
if [ "$SIGN_IDENTITY" = "-" ]; then
  codesign --force --sign - --deep "$APP"
else
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" --deep "$APP"
fi

codesign --verify --deep --strict "$APP"
echo "Built $APP ($PROFILE, v$VERSION)"
