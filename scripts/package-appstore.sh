#!/bin/bash
# Build the Mac App Store variant: "Charger Monitor for MC3000.app" and a signed .pkg for upload.
# Nothing is uploaded or notarized here.
#
#   BUNDLE_ID=com.example.chargermonitor scripts/package-appstore.sh
#
# Environment:
#   BUNDLE_ID       bundle identifier of the App Store record (required).
#   APP_CERT        codesign identity, "3rd Party Mac Developer Application: Your Name (TEAMID)" (required).
#   INSTALLER_CERT  productbuild identity, "3rd Party Mac Developer Installer: Your Name (TEAMID)" (required).
#   PROFILE         Mac App Store provisioning profile to embed (needed for TestFlight). Empty = none.
#   TEAM_ID         team id for the profile entitlements (required with PROFILE).
#   APP_VERSION     version shown in the store (default: the version in Cargo.toml).
#   BUILD           build number, must go up with every upload (default: APP_VERSION).
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ -z "${BUNDLE_ID:-}" ]]; then
    echo "BUNDLE_ID is required, e.g.: BUNDLE_ID=com.example.chargermonitor $0" >&2
    exit 1
fi
if [[ -z "${APP_CERT:-}" || -z "${INSTALLER_CERT:-}" ]]; then
    echo "APP_CERT and INSTALLER_CERT are required (see: security find-identity -v)" >&2
    exit 1
fi

NAME="Charger Monitor for MC3000"
BIN=mc3000-monitor
VERSION="${APP_VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
BUILD="${BUILD:-$VERSION}"
DIST=dist/appstore
APP="$DIST/$NAME.app"
PKG="$DIST/ChargerMonitor-$VERSION.pkg"
ENTITLEMENTS=scripts/appstore.entitlements

echo "==> Building $NAME $VERSION (universal, --features appstore)"
rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
cargo build --release --features appstore --target aarch64-apple-darwin
cargo build --release --features appstore --target x86_64-apple-darwin
EXE="$DIST/$BIN-universal"
mkdir -p "$DIST"
lipo -create -output "$EXE" \
    "target/aarch64-apple-darwin/release/$BIN" "target/x86_64-apple-darwin/release/$BIN"

echo "==> Making the app bundle"
rm -rf "$APP" "$PKG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$EXE" "$APP/Contents/MacOS/$BIN"
rm -f "$EXE"
"$APP/Contents/MacOS/$BIN" --icns "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleExecutable</key><string>$BIN</string>
	<key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
	<key>CFBundleName</key><string>$NAME</string>
	<key>CFBundleDisplayName</key><string>$NAME</string>
	<key>CFBundleIconFile</key><string>AppIcon</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$VERSION</string>
	<key>CFBundleVersion</key><string>$BUILD</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>ITSAppUsesNonExemptEncryption</key><false/>
	<key>NSBluetoothAlwaysUsageDescription</key>
	<string>$NAME uses Bluetooth to find your SkyRC MC3000 charger, send programs and show live readings.</string>
</dict>
</plist>
PLIST

SIGN_ENT="$ENTITLEMENTS"
if [[ -n "${PROFILE:-}" ]]; then
    : "${TEAM_ID:?TEAM_ID is required with PROFILE}"
    cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
    SIGN_ENT="$DIST/signing.entitlements"
    cp "$ENTITLEMENTS" "$SIGN_ENT"
    /usr/libexec/PlistBuddy -c "Add :com.apple.application-identifier string $TEAM_ID.$BUNDLE_ID" \
        -c "Add :com.apple.developer.team-identifier string $TEAM_ID" "$SIGN_ENT"
fi
echo "==> Signing with $APP_CERT (App Sandbox entitlements)"
codesign --force --options runtime --timestamp --entitlements "$SIGN_ENT" --sign "$APP_CERT" "$APP"
codesign --verify --strict --verbose=2 "$APP"
echo "==> Entitlements of the signed app"
codesign -d --entitlements - "$APP"

echo "==> Making the installer package"
productbuild --component "$APP" /Applications --sign "$INSTALLER_CERT" "$PKG"

echo "==> Done: $PKG"
