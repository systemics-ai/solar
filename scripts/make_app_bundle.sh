#!/usr/bin/env bash
# Assemble target/solar/Solar.app with embedded Chromium Embedded Framework 158,
# all 5 macOS helper bundles, solar-mcp, Dock identity, URL schemes, and app icon.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${1:-release}"
if [ -z "${SOLAR_SIGN_IDENTITY:-}" ] && [ -z "${SIGN_IDENTITY:-}" ]; then
  if [ "${SOLAR_DISTRIBUTION:-0}" = "1" ]; then
    AUTO_ID="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1 || true)"
  else
    AUTO_ID="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development: [^"]*\)".*/\1/p' | head -n 1 || true)"
  fi
  SIGN_IDENTITY="${AUTO_ID:--}"
else
  SIGN_IDENTITY="${SOLAR_SIGN_IDENTITY:-${SIGN_IDENTITY:--}}"
fi
APP="$ROOT/target/solar/Solar.app"
CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef-158}"

export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
if [ -d "$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin" ]; then
  export PATH="$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin:$PATH"
fi

# Ensure CEF 158 framework is present before building.
bash "$ROOT/scripts/fetch_cef.sh"
export CEF_PATH
export DYLD_FALLBACK_LIBRARY_PATH="${DYLD_FALLBACK_LIBRARY_PATH:-}:$CEF_PATH:$CEF_PATH/Chromium Embedded Framework.framework/Libraries"

if [ "$PROFILE" = "release" ]; then
  cargo build --release --bin solar --bin solar-helper --bin solar-mcp --manifest-path "$ROOT/Cargo.toml"
  BIN_DIR="$ROOT/target/release"
else
  cargo build --bin solar --bin solar-helper --bin solar-mcp --manifest-path "$ROOT/Cargo.toml"
  BIN_DIR="$ROOT/target/debug"
fi

# Extract workspace version from Cargo.toml
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
VERSION="${VERSION:-0.1.0}"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$APP/Contents/Frameworks"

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

# Copy Chromium Embedded Framework.framework preserving symlinks
ditto "$CEF_PATH/Chromium Embedded Framework.framework" \
  "$APP/Contents/Frameworks/Chromium Embedded Framework.framework"

# Build all 5 macOS CEF subprocess helper app bundles
make_helper_bundle() {
  local helper_name="$1"
  local bundle_id="$2"
  local bundle_dir="$APP/Contents/Frameworks/${helper_name}.app"
  mkdir -p "$bundle_dir/Contents/MacOS"
  cp "$BIN_DIR/solar-helper" "$bundle_dir/Contents/MacOS/${helper_name}"
  chmod +x "$bundle_dir/Contents/MacOS/${helper_name}"
  if [ "$PROFILE" = "release" ]; then
    strip -x "$bundle_dir/Contents/MacOS/${helper_name}" 2>/dev/null || true
  fi
  printf 'APPL????' > "$bundle_dir/Contents/PkgInfo"
  cat > "$bundle_dir/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>${helper_name}</string>
	<key>CFBundleExecutable</key>
	<string>${helper_name}</string>
	<key>CFBundleIdentifier</key>
	<string>${bundle_id}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>${helper_name}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${VERSION}</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>LSBackgroundOnly</key>
	<true/>
	<key>LSMinimumSystemVersion</key>
	<string>14.0</string>
	<key>LSUIElement</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
	<key>NSBluetoothAlwaysUsageDescription</key>
	<string>Solar Helper uses Bluetooth for passkeys and Web Bluetooth.</string>
</dict>
</plist>
PLIST
}

make_helper_bundle "Solar Helper"            "com.solar.browser.helper"
make_helper_bundle "Solar Helper (GPU)"      "com.solar.browser.helper.gpu"
make_helper_bundle "Solar Helper (Renderer)" "com.solar.browser.helper.renderer"
make_helper_bundle "Solar Helper (Plugin)"   "com.solar.browser.helper.plugin"
make_helper_bundle "Solar Helper (Alerts)"   "com.solar.browser.helper.alerts"

# Sign inside-out (local dev builds prefer Apple Development for persistent Keychain/Touch ID trust;
# portable distribution builds with SOLAR_DISTRIBUTION=1 only auto-select Developer ID Application).
ENTITLEMENTS="$ROOT/crates/solar-app/Solar.entitlements"
HELPER_RENDERER_ENTITLEMENTS="$ROOT/crates/solar-app/SolarHelperRenderer.entitlements"
HELPER_UTILITY_ENTITLEMENTS="$ROOT/crates/solar-app/SolarHelperUtility.entitlements"
BIN_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --entitlements "$ENTITLEMENTS")
HELPER_RENDERER_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --entitlements "$HELPER_RENDERER_ENTITLEMENTS")
HELPER_UTILITY_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --entitlements "$HELPER_UTILITY_ENTITLEMENTS")
FW_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [ "$SIGN_IDENTITY" != "-" ]; then
  BIN_SIGN_ARGS+=(--options runtime)
  HELPER_RENDERER_SIGN_ARGS+=(--options runtime)
  HELPER_UTILITY_SIGN_ARGS+=(--options runtime)
  FW_SIGN_ARGS+=(--options runtime)
  if [[ "$SIGN_IDENTITY" == Developer\ ID* ]]; then
    BIN_SIGN_ARGS+=(--timestamp)
    HELPER_RENDERER_SIGN_ARGS+=(--timestamp)
    HELPER_UTILITY_SIGN_ARGS+=(--timestamp)
    FW_SIGN_ARGS+=(--timestamp)
  fi
fi

codesign "${HELPER_UTILITY_SIGN_ARGS[@]}" "$APP/Contents/Frameworks/Solar Helper.app"
for helper in \
  "Solar Helper (GPU).app" \
  "Solar Helper (Renderer).app" \
  "Solar Helper (Plugin).app" \
  "Solar Helper (Alerts).app"; do
  codesign "${HELPER_RENDERER_SIGN_ARGS[@]}" "$APP/Contents/Frameworks/$helper"
done

# Resolve Team ID and macOS provisioning profile before signing CEF so we can align
# Chromium's WebAuthn Keychain access group constants on the copied framework binary.
FW="$APP/Contents/Frameworks/Chromium Embedded Framework.framework"
MAIN_SIGN_ARGS=("${BIN_SIGN_ARGS[@]}")
TMP_ENT=""
TEAM_ID=""
PROFILE_PATH=""
if [ "$SIGN_IDENTITY" != "-" ]; then
  TEAM_ID="$(security find-certificate -c "$SIGN_IDENTITY" -p 2>/dev/null \
    | openssl x509 -noout -subject -nameopt sep_multiline 2>/dev/null \
    | sed -n 's/^[[:space:]]*OU=//p' | head -n 1 || true)"
  if [ -n "${SOLAR_PROVISION_PROFILE:-}" ] && [ -f "$SOLAR_PROVISION_PROFILE" ]; then
    PROFILE_PATH="$SOLAR_PROVISION_PROFILE"
  elif [ -n "$TEAM_ID" ] && [ "${SOLAR_DISTRIBUTION:-0}" != "1" ]; then
    PROFILE_PATH="$(bash "$ROOT/scripts/fetch_macos_profile.sh" "$TEAM_ID" "com.solar.browser" 2>/dev/null || true)"
  fi
  if [ -n "$PROFILE_PATH" ] && [ -f "$PROFILE_PATH" ] && [ "${SOLAR_DISTRIBUTION:-0}" = "1" ]; then
    if ! python3 - "$PROFILE_PATH" <<'PY'
import plistlib, subprocess, sys
raw = subprocess.check_output(["security", "cms", "-D", "-i", sys.argv[1]], stderr=subprocess.DEVNULL)
data = plistlib.loads(raw)
sys.exit(0 if data.get("ProvisionsAllDevices") is True else 1)
PY
    then
      echo "Skipping device-restricted provisioning profile for portable distribution build"
      PROFILE_PATH=""
    fi
  fi
  if [ -n "$TEAM_ID" ] && [ -n "$PROFILE_PATH" ] && [ -f "$PROFILE_PATH" ]; then
    if [[ "$TEAM_ID" =~ ^[A-Z0-9]{10}$ ]]; then
      python3 - "$FW/Chromium Embedded Framework" "$TEAM_ID" <<'PY'
import sys

fw_bin, team_id = sys.argv[1], sys.argv[2]
replacements = [
    (b".org.chromium.Chromium.webauthn\x00", f"{team_id}.com.solar.b.webauthn\x00".encode("ascii")),
    (b".org.chromium.Chromium.webauthn-uvk\x00", f"{team_id}.com.solar.b.webauthn-uvk\x00".encode("ascii")),
]
with open(fw_bin, "rb") as f:
    data = bytearray(f.read())
for old, new in replacements:
    assert len(old) == len(new), f"Length mismatch: {len(old)} != {len(new)}"
    count = data.count(old)
    assert count == 1, f"Expected exactly 1 occurrence of {old!r}, found {count}"
    idx = data.find(old)
    data[idx:idx + len(old)] = new
with open(fw_bin, "wb") as f:
    f.write(data)
print(f"Configured CEF WebAuthn keychain access groups for Team {team_id}")
PY
    else
      echo "Error: invalid Apple Team ID format '$TEAM_ID' (expected 10 uppercase alphanumeric chars)" >&2
      exit 1
    fi
  fi
fi

# Sign CEF framework libraries and framework bundle
if [ -d "$FW/Libraries" ]; then
  find "$FW/Libraries" -maxdepth 1 -type f -name '*.dylib' -exec codesign "${FW_SIGN_ARGS[@]}" {} \;
fi
codesign "${FW_SIGN_ARGS[@]}" "$FW"

# Sign helper CLI tool and main app bundle
codesign "${BIN_SIGN_ARGS[@]}" "$APP/Contents/MacOS/solar-mcp"

if [ -n "$TEAM_ID" ]; then
  if [ -n "$PROFILE_PATH" ] && [ -f "$PROFILE_PATH" ]; then
    cp "$PROFILE_PATH" "$APP/Contents/embedded.provisionprofile"
    TMP_ENT="$(mktemp "${TMPDIR:-/tmp}/solar-entitlements.XXXXXX.plist")"
    python3 - "$ENTITLEMENTS" "$TMP_ENT" "$TEAM_ID" <<'PY'
import sys, plistlib
src, dst, team_id = sys.argv[1], sys.argv[2], sys.argv[3]
with open(src, "rb") as f:
    ent = plistlib.load(f)
ent["com.apple.application-identifier"] = f"{team_id}.com.solar.browser"
ent["com.apple.developer.team-identifier"] = team_id
ent["keychain-access-groups"] = [
    f"{team_id}.com.solar.browser",
    f"{team_id}.com.solar.b.webauthn",
    f"{team_id}.com.solar.b.webauthn-uvk",
]
with open(dst, "wb") as f:
    plistlib.dump(ent, f)
PY
    MAIN_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --options runtime --entitlements "$TMP_ENT")
    if [[ "$SIGN_IDENTITY" == Developer\ ID* ]]; then
      MAIN_SIGN_ARGS+=(--timestamp)
    fi
    echo "Embedded macOS provisioning profile: $PROFILE_PATH (Team $TEAM_ID)"
  else
    echo "Note: no macOS .provisionprofile found for Team $TEAM_ID; signing without keychain-access-groups"
  fi
fi

codesign "${MAIN_SIGN_ARGS[@]}" "$APP"
if [ -n "$TMP_ENT" ] && [ -f "$TMP_ENT" ]; then
  rm -f "$TMP_ENT"
fi

codesign --verify --deep --strict "$APP"
echo "Built $APP ($PROFILE, v$VERSION, CEF 158, signed: $SIGN_IDENTITY)"
