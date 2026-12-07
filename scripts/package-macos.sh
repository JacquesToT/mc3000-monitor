#!/bin/bash
# Build "MC3000 Monitor.app" and a .dmg, optionally signed with a Developer ID and notarized.
#
#   scripts/package-macos.sh                 # unsigned (ad-hoc) build for yourself
#   DEVELOPER_ID="Developer ID Application: Your Name (TEAMID)" \
#   NOTARY_PROFILE=mc3000-notary \
#   scripts/package-macos.sh --universal     # signed, notarized, Apple Silicon + Intel
#
# One-time setup for notarization (stores the credentials in your login keychain, not in this repo):
#   xcrun notarytool store-credentials mc3000-notary --apple-id <apple id> --team-id <TEAMID>
#
# Environment:
#   DEVELOPER_ID    codesign identity (see: security find-identity -v -p codesigning). Empty = ad-hoc.
#   NOTARY_PROFILE  notarytool keychain profile. Empty = no notarization.
#   BUNDLE_ID       bundle identifier (default io.github.mc3000-monitor).
set -euo pipefail
cd "$(dirname "$0")/.."

UNIVERSAL=0
[[ "${1:-}" == "--universal" ]] && UNIVERSAL=1
NAME="MC3000 Monitor"
BIN=mc3000-monitor
BUNDLE_ID="${BUNDLE_ID:-io.github.mc3000-monitor}"
VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
DIST=dist
APP="$DIST/$NAME.app"

echo "==> Building $NAME $VERSION"
if [[ $UNIVERSAL == 1 ]]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    EXE="$DIST/$BIN-universal"
    mkdir -p "$DIST"
    lipo -create -output "$EXE" \
        "target/aarch64-apple-darwin/release/$BIN" "target/x86_64-apple-darwin/release/$BIN"
else
    cargo build --release
    EXE="target/release/$BIN"
fi

echo "==> Making the app bundle"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$EXE" "$APP/Contents/MacOS/$BIN"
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
	<key>CFBundleVersion</key><string>$VERSION</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>NSBluetoothAlwaysUsageDescription</key>
	<string>MC3000 Monitor uses Bluetooth to find your SkyRC MC3000 charger, send programs and show live readings.</string>
</dict>
</plist>
PLIST

if [[ -n "${DEVELOPER_ID:-}" ]]; then
    echo "==> Signing with $DEVELOPER_ID (hardened runtime)"
    codesign --force --options runtime --timestamp --sign "$DEVELOPER_ID" "$APP/Contents/MacOS/$BIN"
    codesign --force --options runtime --timestamp --sign "$DEVELOPER_ID" "$APP"
else
    echo "==> No DEVELOPER_ID: ad-hoc signing (runs on this Mac only)"
    codesign --force --sign - "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"

echo "==> Making the disk image"
DMG="$DIST/MC3000-Monitor-$VERSION.dmg"
STAGE="$DIST/dmg"
rm -rf "$STAGE" "$DMG"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "$NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"
[[ -n "${DEVELOPER_ID:-}" ]] && codesign --force --timestamp --sign "$DEVELOPER_ID" "$DMG"

if [[ -n "${DEVELOPER_ID:-}" && -n "${NOTARY_PROFILE:-}" ]]; then
    echo "==> Notarizing (this takes a few minutes)"
    xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$DMG"
    spctl --assess --type open --context context:primary-signature --verbose "$DMG" || true
fi

echo "==> Done: $DMG"
