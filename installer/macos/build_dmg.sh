#!/usr/bin/env bash
# Build, sign, optionally notarize/staple, and end-to-end verify the official
# macOS drag-to-Applications HiDPI DMG installer for Solar Browser.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEFAULT_VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
DEFAULT_VERSION="${DEFAULT_VERSION:-0.1.2}"

PROFILE="release"
ARCH="$(uname -m)"
VERSION="$DEFAULT_VERSION"
APP="$ROOT/target/solar/Solar.app"
DMG_FINAL=""
SKIP_VERIFY=0

while [ $# -gt 0 ]; do
  case "$1" in
    --app) APP="$2"; shift 2 ;;
    --out) DMG_FINAL="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --arch) ARCH="$2"; shift 2 ;;
    --profile) PROFILE="$2"; shift 2 ;;
    --skip-verify) SKIP_VERIFY=1; shift ;;
    -h|--help)
      echo "Usage: $0 [--app PATH] [--out PATH] [--version VER] [--arch ARCH] [--profile release|debug] [--skip-verify]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

if [ -z "$DMG_FINAL" ]; then
  DMG_FINAL="$ROOT/target/solar/Solar-${VERSION}-${ARCH}.dmg"
fi

export SOLAR_DISTRIBUTION=1

profile_allows_all_devices() {
  local profile_path="$1"
  python3 - "$profile_path" <<'PY'
import plistlib, subprocess, sys
raw = subprocess.check_output(["security", "cms", "-D", "-i", sys.argv[1]], stderr=subprocess.DEVNULL)
data = plistlib.loads(raw)
sys.exit(0 if data.get("ProvisionsAllDevices") is True else 1)
PY
}

# Build portable distribution Solar.app if missing
if [ ! -d "$APP" ]; then
  echo "==> Building portable distribution Solar.app ($PROFILE, v${VERSION})"
  SOLAR_DISTRIBUTION=1 bash "$ROOT/scripts/make_app_bundle.sh" "$PROFILE"
  APP="$ROOT/target/solar/Solar.app"
fi

# Never ship a single-device Apple Development provisioning profile inside a DMG
if [ -f "$APP/Contents/embedded.provisionprofile" ]; then
  if ! profile_allows_all_devices "$APP/Contents/embedded.provisionprofile"; then
    echo "==> Detected device-restricted embedded.provisionprofile; rebuilding portable Solar.app"
    SOLAR_DISTRIBUTION=1 bash "$ROOT/scripts/make_app_bundle.sh" "$PROFILE"
    APP="$ROOT/target/solar/Solar.app"
  fi
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/solar-dmg.XXXXXX")"
RW_MNT=""
VERIFY_MNT=""

cleanup() {
  if [ -n "$VERIFY_MNT" ] && mount | grep -q " on ${VERIFY_MNT} "; then
    hdiutil detach "$VERIFY_MNT" -quiet 2>/dev/null || hdiutil detach "$VERIFY_MNT" -force -quiet 2>/dev/null || true
  fi
  if [ -n "$RW_MNT" ] && mount | grep -q " on ${RW_MNT} "; then
    hdiutil detach "$RW_MNT" -quiet 2>/dev/null || hdiutil detach "$RW_MNT" -force -quiet 2>/dev/null || true
  fi
  rm -rf "$STAGE"
}
trap cleanup EXIT

mkdir -p "$STAGE/src/.background"

# 1. Render HiDPI multi-representation TIFF background (1x 660x420 + 2x 1320x840)
BG_REL=".background/background.tiff"
if command -v swift >/dev/null 2>&1; then
  swift "$ROOT/installer/macos/render_dmg_background.swift" \
    "$STAGE/src/$BG_REL" \
    "$VERSION" \
    "$ROOT/crates/solar-app/Resources/AppIcon.icns"
else
  BG_REL=".background/background.png"
  python3 "$ROOT/scripts/make_dmg_background.py" "$STAGE/src/$BG_REL"
fi

# 2. Populate DMG staging folder
ditto "$APP" "$STAGE/src/Solar.app"
ln -s /Applications "$STAGE/src/Applications"
cp "$ROOT/crates/solar-app/Resources/AppIcon.icns" "$STAGE/src/.VolumeIcon.icns"

# 3. Create HFS+ read-write image and attach headlessly
RW_DMG="$STAGE/Solar-rw.dmg"
hdiutil create \
  -volname "Solar" \
  -srcfolder "$STAGE/src" \
  -ov \
  -format UDRW \
  -fs HFS+ \
  "$RW_DMG" >/dev/null

RW_MNT="$STAGE/mnt"
mkdir -p "$RW_MNT"
hdiutil attach \
  -readwrite \
  -nobrowse \
  -noverify \
  -noautoopen \
  -mountpoint "$RW_MNT" \
  "$RW_DMG" >/dev/null

# 4. Set custom volume icon & hidden flags
SETFILE_BIN="$(command -v SetFile || xcrun --find SetFile 2>/dev/null || true)"
if [ -n "$SETFILE_BIN" ]; then
  "$SETFILE_BIN" -c icnC -a V "$RW_MNT/.VolumeIcon.icns" 2>/dev/null || true
  "$SETFILE_BIN" -a V "$RW_MNT/.background" 2>/dev/null || true
  "$SETFILE_BIN" -a C "$RW_MNT" 2>/dev/null || true
fi

# 5. Write deterministic Bud1 .DS_Store (works identically headless in CI and locally)
python3 "$ROOT/installer/macos/write_ds_store.py" write \
  --mount "$RW_MNT" \
  --volname "Solar" \
  --bg "$BG_REL"

if [ -n "$SETFILE_BIN" ]; then
  "$SETFILE_BIN" -a V "$RW_MNT/.DS_Store" 2>/dev/null || true
fi

sync
hdiutil detach "$RW_MNT" -quiet || hdiutil detach "$RW_MNT" -force -quiet
RW_MNT=""

# 6. Convert to compressed read-only UDZO DMG
rm -f "$DMG_FINAL"
mkdir -p "$(dirname "$DMG_FINAL")"
hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -o "$DMG_FINAL" >/dev/null

# 7. Optional Developer ID signing for the DMG container
DMG_SIGN_IDENTITY="${SOLAR_SIGN_IDENTITY:-${SIGN_IDENTITY:-}}"
if [ -z "$DMG_SIGN_IDENTITY" ]; then
  DMG_SIGN_IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1 || true)"
fi
if [ -n "$DMG_SIGN_IDENTITY" ] && [ "$DMG_SIGN_IDENTITY" != "-" ]; then
  echo "==> Signing DMG with: $DMG_SIGN_IDENTITY"
  codesign --force --sign "$DMG_SIGN_IDENTITY" --timestamp "$DMG_FINAL"
fi

# 8. Optional Apple notarization & stapling
if [ -n "${APPLE_NOTARY_PROFILE:-}" ]; then
  echo "==> Notarizing DMG with keychain profile: $APPLE_NOTARY_PROFILE"
  xcrun notarytool submit "$DMG_FINAL" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG_FINAL"
elif [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "${APPLE_API_ISSUER_ID:-}" ] && [ -n "${APPLE_API_KEY_PATH:-}" ]; then
  echo "==> Notarizing DMG with App Store Connect API key: $APPLE_API_KEY_ID"
  xcrun notarytool submit "$DMG_FINAL" \
    --key "$APPLE_API_KEY_PATH" \
    --key-id "$APPLE_API_KEY_ID" \
    --issuer "$APPLE_API_ISSUER_ID" \
    --wait
  xcrun stapler staple "$DMG_FINAL"
elif [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ] && [ -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" ]; then
  echo "==> Notarizing DMG with Apple ID"
  xcrun notarytool submit "$DMG_FINAL" \
    --apple-id "$APPLE_ID" \
    --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_SPECIFIC_PASSWORD" \
    --wait
  xcrun stapler staple "$DMG_FINAL"
fi

# 9. End-to-end read-only mount smoke verification
if [ "$SKIP_VERIFY" -eq 0 ]; then
  echo "==> Verifying DMG integrity and mounted contents: $DMG_FINAL"
  hdiutil verify "$DMG_FINAL" >/dev/null

  VERIFY_MNT="$STAGE/verify-mnt"
  mkdir -p "$VERIFY_MNT"
  hdiutil attach \
    -readonly \
    -nobrowse \
    -noverify \
    -noautoopen \
    -mountpoint "$VERIFY_MNT" \
    "$DMG_FINAL" >/dev/null

  [ -d "$VERIFY_MNT/Solar.app" ] || { echo "Missing Solar.app in DMG" >&2; exit 1; }
  [ "$(readlink "$VERIFY_MNT/Applications")" = "/Applications" ] || {
    echo "Applications symlink does not point to /Applications" >&2
    exit 1
  }
  [ -f "$VERIFY_MNT/.VolumeIcon.icns" ] || { echo "Missing .VolumeIcon.icns in DMG" >&2; exit 1; }
  [ -f "$VERIFY_MNT/$BG_REL" ] || { echo "Missing $BG_REL in DMG" >&2; exit 1; }
  [ -f "$VERIFY_MNT/.DS_Store" ] || { echo "Missing .DS_Store in DMG" >&2; exit 1; }

  # Verify .DS_Store structure and CoreFoundation AliasRecord resolution
  python3 "$ROOT/installer/macos/write_ds_store.py" verify --ds-store "$VERIFY_MNT/.DS_Store"
  ALIAS_HEX="$(python3 "$ROOT/installer/macos/write_ds_store.py" verify --ds-store "$VERIFY_MNT/.DS_Store" --print-alias-hex)"
  if command -v swift >/dev/null 2>&1; then
    RESOLVED_BG="$(printf '%s' "$ALIAS_HEX" | swift -e '
import Foundation
let raw = FileHandle.standardInput.readDataToEndOfFile()
let str = String(data: raw, encoding: .utf8)!.trimmingCharacters(in: .whitespacesAndNewlines)
var bytes = [UInt8]()
bytes.reserveCapacity(str.count / 2)
var idx = str.startIndex
while idx < str.endIndex {
    let next = str.index(idx, offsetBy: 2)
    guard let b = UInt8(str[idx..<next], radix: 16) else { exit(2) }
    bytes.append(b)
    idx = next
}
let aliasData = Data(bytes)
typealias CreateBM = @convention(c) (CFAllocator?, CFData) -> Unmanaged<CFData>?
guard let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "_CFURLCreateBookmarkDataFromAliasRecord") else {
    exit(3)
}
let fn = unsafeBitCast(sym, to: CreateBM.self)
guard let bm = fn(kCFAllocatorDefault, aliasData as CFData)?.takeRetainedValue() as Data? else {
    fputs("Failed to convert AliasRecord to bookmark data\n", stderr)
    exit(4)
}
var stale = false
let url = try URL(resolvingBookmarkData: bm, options: [.withoutUI, .withoutMounting], relativeTo: nil, bookmarkDataIsStale: &stale)
print(url.path)
')"
    case "$RESOLVED_BG" in
      *"/$BG_REL")
        echo "    Verified AliasRecord resolves -> $RESOLVED_BG"
        ;;
      *)
        echo "AliasRecord resolved to unexpected path: '$RESOLVED_BG' (expected suffix '/$BG_REL')" >&2
        exit 1
        ;;
    esac
  fi

  # Verify app signature integrity
  codesign --verify --deep --strict "$VERIFY_MNT/Solar.app"
  echo "    Verified Solar.app code signature"

  # Ensure zero single-device ProvisionedDevices lock exists in distributable DMG
  if [ -f "$VERIFY_MNT/Solar.app/Contents/embedded.provisionprofile" ]; then
    if ! profile_allows_all_devices "$VERIFY_MNT/Solar.app/Contents/embedded.provisionprofile"; then
      echo "ERROR: DMG Solar.app contains a single-device ProvisionedDevices profile!" >&2
      exit 1
    fi
  fi
  echo "    Verified portable distribution signing (no device UDID lock)"

  # Smoke-test bundled solar-mcp binary from mounted read-only DMG
  MCP_OUT="$(printf '%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"dmg-verify","version":"0.1"}}}' \
    '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
    | "$VERIFY_MNT/Solar.app/Contents/MacOS/solar-mcp" serve)"
  MCP_COUNT="$(printf '%s\n' "$MCP_OUT" | python3 -c '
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
')"
  if [ "$MCP_COUNT" -ne 17 ]; then
    echo "ERROR: Expected 17 MCP tools from mounted solar-mcp, got $MCP_COUNT" >&2
    exit 1
  fi
  echo "    Verified mounted solar-mcp tools/list -> $MCP_COUNT tools"

  hdiutil detach "$VERIFY_MNT" -quiet || hdiutil detach "$VERIFY_MNT" -force -quiet
  VERIFY_MNT=""
fi

echo "==> Built official DMG installer: $DMG_FINAL ($(du -h "$DMG_FINAL" | awk '{print $1}'))"
