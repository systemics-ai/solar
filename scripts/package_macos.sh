#!/usr/bin/env bash
# Package Solar Browser for macOS distribution:
#   1. Builds release target/solar/Solar.app
#   2. Creates a styled drag-to-Applications DMG (target/solar/Solar-<ver>-<arch>.dmg)
#   3. Creates a guided native macOS .pkg Installer (target/solar/Solar-<ver>-<arch>.pkg)
#   4. Emits target/solar/SHA256SUMS.txt
#
# Optional signing env vars:
#   SIGN_IDENTITY="Developer ID Application: ..."
#   INSTALLER_IDENTITY="Developer ID Installer: ..."
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${1:-release}"
ARCH="$(uname -m)"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
VERSION="${VERSION:-0.1.0}"

OUT_DIR="$ROOT/target/solar"
APP="$OUT_DIR/Solar.app"
STAGE="$OUT_DIR/.package-stage"
DMG_FINAL="$OUT_DIR/Solar-${VERSION}-${ARCH}.dmg"
PKG_FINAL="$OUT_DIR/Solar-${VERSION}-${ARCH}.pkg"

echo "==> Building Solar.app ($PROFILE, v${VERSION}, ${ARCH})"
bash "$ROOT/scripts/make_app_bundle.sh" "$PROFILE"

rm -rf "$STAGE" "$DMG_FINAL" "$PKG_FINAL"
mkdir -p "$STAGE/dmg/.background" "$STAGE/pkg-root/Applications" "$STAGE/pkg-resources"

# ---------------------------------------------------------------------------
# 1. Styled macOS Disk Image (.dmg)
# ---------------------------------------------------------------------------
echo "==> Creating macOS DMG installer: $DMG_FINAL"
python3 "$ROOT/scripts/make_dmg_background.py" "$STAGE/dmg/.background/background.png"
ditto "$APP" "$STAGE/dmg/Solar.app"
ln -s /Applications "$STAGE/dmg/Applications"
cp "$ROOT/crates/solar-app/Resources/AppIcon.icns" "$STAGE/dmg/.VolumeIcon.icns"

RW_DMG="$STAGE/Solar-rw.dmg"
hdiutil create \
  -volname "Solar" \
  -srcfolder "$STAGE/dmg" \
  -ov \
  -format UDRW \
  -fs HFS+ \
  "$RW_DMG" >/dev/null

MOUNT_DIR="$STAGE/mnt"
mkdir -p "$MOUNT_DIR"
hdiutil attach -readwrite -noverify -noautoopen -mountpoint "$MOUNT_DIR" "$RW_DMG" >/dev/null

# Ensure custom volume icon flag is set when SetFile is available
if command -v SetFile >/dev/null 2>&1; then
  SetFile -c icnC "$MOUNT_DIR/.VolumeIcon.icns" 2>/dev/null || true
  SetFile -a C "$MOUNT_DIR" 2>/dev/null || true
fi

# Best-effort Finder window layout (gracefully skipped in headless CI without Finder UI)
osascript <<EOF 2>/dev/null || true
tell application "Finder"
  tell disk "Solar"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {260, 180, 920, 600}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 104
    set background picture of viewOptions to file ".background:background.png"
    set position of item "Solar.app" of container window to {175, 200}
    set position of item "Applications" of container window to {485, 200}
    close
    open
    update without registering applications
    delay 1
    close
  end tell
end tell
EOF

sync
hdiutil detach "$MOUNT_DIR" -quiet || hdiutil detach "$MOUNT_DIR" -force -quiet
hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -o "$DMG_FINAL" >/dev/null

if [ -n "${SIGN_IDENTITY:-}" ] && [ "${SIGN_IDENTITY}" != "-" ]; then
  codesign --force --sign "$SIGN_IDENTITY" --timestamp "$DMG_FINAL"
fi

hdiutil verify "$DMG_FINAL" >/dev/null
echo "    Verified DMG: $DMG_FINAL ($(du -h "$DMG_FINAL" | awk '{print $1}'))"

# ---------------------------------------------------------------------------
# 2. Guided Native macOS Installer (.pkg)
# ---------------------------------------------------------------------------
echo "==> Creating macOS PKG installer: $PKG_FINAL"
ditto "$APP" "$STAGE/pkg-root/Applications/Solar.app"

# Component plist: disable relocation so macOS always installs to /Applications/Solar.app
cat > "$STAGE/component.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<array>
  <dict>
    <key>BundleHasStrictIdentifier</key>
    <true/>
    <key>BundleIsRelocatable</key>
    <false/>
    <key>BundleIsVersionChecked</key>
    <true/>
    <key>BundleOverwriteAction</key>
    <string>upgrade</string>
    <key>RootRelativeBundlePath</key>
    <string>Applications/Solar.app</string>
  </dict>
</array>
</plist>
PLIST

COMPONENT_PKG="$STAGE/Solar-component.pkg"
pkgbuild \
  --root "$STAGE/pkg-root" \
  --component-plist "$STAGE/component.plist" \
  --identifier "com.solar.browser" \
  --version "$VERSION" \
  --install-location "/" \
  "$COMPONENT_PKG" >/dev/null

cat > "$STAGE/pkg-resources/welcome.html" <<HTML
<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<style>
  body { font-family: -apple-system, BlinkMacSystemFont, sans-serif; color: #161618; line-height: 1.5; padding: 12px 16px; }
  h1 { font-size: 22px; font-weight: 600; margin: 0 0 8px; }
  .accent { color: #C6740C; }
  p { font-size: 13px; color: #4A4A54; margin: 8px 0; }
  ul { font-size: 13px; color: #4A4A54; padding-left: 18px; }
  li { margin: 4px 0; }
</style>
</head>
<body>
  <h1>Install <span class="accent">Solar</span> ${VERSION}</h1>
  <p>Solar is a native Metal-accelerated Rust browser with macOS Liquid Glass chrome, embedded headed Chromium 158 rendering, and integrated AI agent harnesses.</p>
  <ul>
    <li>Installs <strong>Solar.app</strong> into <code>/Applications</code></li>
    <li>Supports macOS 14.0+ on Apple Silicon (${ARCH})</li>
    <li>Includes bundled Chromium Embedded Framework 158 and <code>solar-mcp</code></li>
  </ul>
</body>
</html>
HTML

cat > "$STAGE/pkg-resources/conclusion.html" <<HTML
<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<style>
  body { font-family: -apple-system, BlinkMacSystemFont, sans-serif; color: #161618; line-height: 1.5; padding: 12px 16px; }
  h1 { font-size: 20px; font-weight: 600; margin: 0 0 8px; }
  .accent { color: #C6740C; }
  p { font-size: 13px; color: #4A4A54; margin: 8px 0; }
</style>
</head>
<body>
  <h1><span class="accent">Solar</span> is ready</h1>
  <p>Solar has been installed to <strong>/Applications/Solar.app</strong>.</p>
  <p>Launch it from Spotlight or Applications, press <strong>⌘L</strong> to browse, <strong>⌘⇧T</strong> to switch Light/Dark mode, and <strong>⌘⇧A</strong> to toggle the Solar Agents inspector.</p>
</body>
</html>
HTML

cp "$ROOT/LICENSE" "$STAGE/pkg-resources/license.txt"

cat > "$STAGE/distribution.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>Solar ${VERSION}</title>
  <organization>com.solar.browser</organization>
  <domains enable_localSystem="true"/>
  <options customize="never" require-scripts="false" hostArchitectures="${ARCH}"/>
  <volume-check>
    <allowed-os-versions>
      <os-version min="14.0"/>
    </allowed-os-versions>
  </volume-check>
  <welcome file="welcome.html" mime-type="text/html"/>
  <license file="license.txt" mime-type="text/plain"/>
  <conclusion file="conclusion.html" mime-type="text/html"/>
  <choices-outline>
    <line choice="default">
      <line choice="com.solar.browser"/>
    </line>
  </choices-outline>
  <choice id="default"/>
  <choice id="com.solar.browser" visible="false">
    <pkg-ref id="com.solar.browser"/>
  </choice>
  <pkg-ref id="com.solar.browser" version="${VERSION}" onConclusion="none">Solar-component.pkg</pkg-ref>
</installer-gui-script>
XML

PRODUCTBUILD_ARGS=(
  --distribution "$STAGE/distribution.xml"
  --package-path "$STAGE"
  --resources "$STAGE/pkg-resources"
)
if [ -n "${INSTALLER_IDENTITY:-}" ]; then
  PRODUCTBUILD_ARGS+=(--sign "$INSTALLER_IDENTITY" --timestamp)
fi
productbuild "${PRODUCTBUILD_ARGS[@]}" "$PKG_FINAL" >/dev/null
echo "    Built PKG:    $PKG_FINAL ($(du -h "$PKG_FINAL" | awk '{print $1}'))"

# Optional Apple notarization & stapling (set APPLE_NOTARY_PROFILE to a notarytool keychain profile)
if [ -n "${APPLE_NOTARY_PROFILE:-}" ]; then
  echo "==> Notarizing DMG with profile: $APPLE_NOTARY_PROFILE"
  xcrun notarytool submit "$DMG_FINAL" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG_FINAL"
  if [ -n "${INSTALLER_IDENTITY:-}" ]; then
    echo "==> Notarizing PKG with profile: $APPLE_NOTARY_PROFILE"
    xcrun notarytool submit "$PKG_FINAL" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
    xcrun stapler staple "$PKG_FINAL"
  fi
fi

# ---------------------------------------------------------------------------
# 3. Checksums & cleanup
# ---------------------------------------------------------------------------
(
  cd "$OUT_DIR"
  shasum -a 256 "$(basename "$DMG_FINAL")" "$(basename "$PKG_FINAL")" > SHA256SUMS.txt
)
rm -rf "$STAGE"

echo ""
echo "Packaging complete:"
ls -lh "$DMG_FINAL" "$PKG_FINAL" "$OUT_DIR/SHA256SUMS.txt"
