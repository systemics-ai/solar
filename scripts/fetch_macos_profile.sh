#!/usr/bin/env bash
# Locate (or request via Xcode automatic provisioning) a valid macOS .provisionprofile
# covering <TEAM_ID>.* or <TEAM_ID>.org.chromium.Chromium.webauthn keychain access groups.
# Prints the matched profile path on stdout, or exits non-zero gracefully if unavailable.
set -euo pipefail

TEAM_ID="${1:-}"
BUNDLE_ID="${2:-com.solar.browser}"
PROFILES_DIR="$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles"

if [ -z "$TEAM_ID" ]; then
  exit 1
fi

find_matching_profile() {
  python3 - "$PROFILES_DIR" "$TEAM_ID" "$BUNDLE_ID" <<'PY'
import sys, os, glob, subprocess, plistlib, datetime

profiles_dir, team_id, bundle_id = sys.argv[1], sys.argv[2], sys.argv[3]
if not os.path.isdir(profiles_dir):
    sys.exit(1)

now = datetime.datetime.now(datetime.timezone.utc)
best_path = None
best_score = -1

for pattern in ("*.provisionprofile", "*.mobileprovision"):
    for path in glob.glob(os.path.join(profiles_dir, pattern)):
        try:
            xml = subprocess.check_output(
                ["security", "cms", "-D", "-i", path],
                stderr=subprocess.DEVNULL,
            )
            data = plistlib.loads(xml)
        except Exception:
            continue
        platforms = data.get("Platform") or []
        if "OSX" not in platforms and "macOS" not in platforms:
            continue
        teams = data.get("TeamIdentifier") or []
        if team_id not in teams:
            continue
        exp = data.get("ExpirationDate")
        if isinstance(exp, datetime.datetime):
            if exp.tzinfo is None:
                exp = exp.replace(tzinfo=datetime.timezone.utc)
            if exp <= now:
                continue
        ent = data.get("Entitlements") or {}
        app_id = ent.get("com.apple.application-identifier") or ent.get("application-identifier") or ""
        if app_id not in (f"{team_id}.{bundle_id}", f"{team_id}.*"):
            continue
        groups = ent.get("keychain-access-groups") or []
        covers_webauthn = (
            f"{team_id}.*" in groups
            or f"{team_id}.org.chromium.Chromium.webauthn" in groups
        )
        score = (10 if app_id == f"{team_id}.{bundle_id}" else 5) + (5 if covers_webauthn else 0)
        if score > best_score:
            best_score = score
            best_path = path

if best_path:
    print(best_path)
    sys.exit(0)
sys.exit(1)
PY
}

if find_matching_profile; then
  exit 0
fi

# Best-effort: ask Xcode automatic signing to create/download a macOS Development profile
# using an ephemeral minimal macOS app project in /tmp/solar-profile-gen.
WORK_DIR="/tmp/solar-profile-gen"
rm -rf "$WORK_DIR"
mkdir -p "$WORK_DIR/SolarProfileGen.xcodeproj" "$WORK_DIR/SolarProfileGen"

cat > "$WORK_DIR/SolarProfileGen/main.swift" <<'SWIFT'
import Foundation
print("SolarProfileGen")
SWIFT

cat > "$WORK_DIR/SolarProfileGen/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>${BUNDLE_ID}</string>
	<key>CFBundleExecutable</key>
	<string>SolarProfileGen</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>CFBundleShortVersionString</key>
	<string>0.1.0</string>
</dict>
</plist>
PLIST

cat > "$WORK_DIR/SolarProfileGen/SolarProfileGen.entitlements" <<'ENT'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>keychain-access-groups</key>
	<array>
		<string>$(AppIdentifierPrefix)org.chromium.Chromium.webauthn</string>
		<string>$(AppIdentifierPrefix)org.chromium.Chromium.webauthn-uvk</string>
		<string>$(AppIdentifierPrefix)com.solar.browser</string>
	</array>
</dict>
</plist>
ENT

cat > "$WORK_DIR/SolarProfileGen.xcodeproj/project.pbxproj" <<'PBX'
// !$*UTF8*$!
{
	archiveVersion = 1;
	classes = {};
	objectVersion = 56;
	objects = {
		A10000000000000000000001 = {isa = PBXBuildFile; fileRef = A10000000000000000000002; };
		A10000000000000000000002 = {isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = main.swift; sourceTree = "<group>"; };
		A10000000000000000000003 = {isa = PBXFileReference; explicitFileType = wrapper.application; includeInIndex = 0; path = SolarProfileGen.app; sourceTree = BUILT_PRODUCTS_DIR; };
		A10000000000000000000004 = {isa = PBXFileReference; lastKnownFileType = text.plist.entitlements; path = SolarProfileGen.entitlements; sourceTree = "<group>"; };
		A10000000000000000000005 = {isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Info.plist; sourceTree = "<group>"; };
		A10000000000000000000006 = {isa = PBXSourcesBuildPhase; buildActionMask = 2147483647; files = (A10000000000000000000001,); runOnlyForDeploymentPostprocessing = 0; };
		A10000000000000000000007 = {isa = PBXGroup; children = (A10000000000000000000002, A10000000000000000000004, A10000000000000000000005,); path = SolarProfileGen; sourceTree = "<group>"; };
		A10000000000000000000008 = {isa = PBXGroup; children = (A10000000000000000000003,); name = Products; sourceTree = "<group>"; };
		A10000000000000000000009 = {isa = PBXGroup; children = (A10000000000000000000007, A10000000000000000000008,); sourceTree = "<group>"; };
		A1000000000000000000000A = {
			isa = PBXNativeTarget;
			buildConfigurationList = A1000000000000000000000E;
			buildPhases = (A10000000000000000000006,);
			buildRules = ();
			dependencies = ();
			name = SolarProfileGen;
			productName = SolarProfileGen;
			productReference = A10000000000000000000003;
			productType = "com.apple.product-type.application";
		};
		A1000000000000000000000B = {
			isa = PBXProject;
			attributes = {BuildIndependentTargetsInParallel = 1; TargetAttributes = {A1000000000000000000000A = {ProvisioningStyle = Automatic; DevelopmentTeam = __TEAM_ID__;};};};
			buildConfigurationList = A1000000000000000000000D;
			compatibilityVersion = "Xcode 14.0";
			developmentRegion = en;
			hasScannedForEncodings = 0;
			knownRegions = (en,);
			mainGroup = A10000000000000000000009;
			productRefGroup = A10000000000000000000008;
			projectDirPath = "";
			projectRoot = "";
			targets = (A1000000000000000000000A,);
		};
		A1000000000000000000000C = {
			isa = XCBuildConfiguration;
			buildSettings = {
				PRODUCT_BUNDLE_IDENTIFIER = __BUNDLE_ID__;
				PRODUCT_NAME = SolarProfileGen;
				INFOPLIST_FILE = SolarProfileGen/Info.plist;
				CODE_SIGN_ENTITLEMENTS = SolarProfileGen/SolarProfileGen.entitlements;
				CODE_SIGN_STYLE = Automatic;
				DEVELOPMENT_TEAM = __TEAM_ID__;
				MACOSX_DEPLOYMENT_TARGET = 14.0;
				SDKROOT = macosx;
				SWIFT_VERSION = 5.0;
			};
			name = Debug;
		};
		A1000000000000000000000F = {
			isa = XCBuildConfiguration;
			buildSettings = {
				MACOSX_DEPLOYMENT_TARGET = 14.0;
				SDKROOT = macosx;
			};
			name = Debug;
		};
		A1000000000000000000000D = {isa = XCConfigurationList; buildConfigurations = (A1000000000000000000000F,); defaultConfigurationIsVisible = 0; defaultConfigurationName = Debug; };
		A1000000000000000000000E = {isa = XCConfigurationList; buildConfigurations = (A1000000000000000000000C,); defaultConfigurationIsVisible = 0; defaultConfigurationName = Debug; };
	};
	rootObject = A1000000000000000000000B;
}
PBX
sed -i '' "s/__TEAM_ID__/${TEAM_ID}/g; s/__BUNDLE_ID__/${BUNDLE_ID}/g" "$WORK_DIR/SolarProfileGen.xcodeproj/project.pbxproj"

export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
if xcodebuild \
  -project "$WORK_DIR/SolarProfileGen.xcodeproj" \
  -scheme SolarProfileGen \
  -configuration Debug \
  -destination 'platform=macOS' \
  -allowProvisioningUpdates \
  -allowProvisioningDeviceRegistration \
  build >/tmp/solar-profile-gen.log 2>&1; then
  rm -rf "$WORK_DIR"
  find_matching_profile
  exit $?
fi

rm -rf "$WORK_DIR"
exit 1
