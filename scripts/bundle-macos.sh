#!/usr/bin/env bash
# Builds "Probescope.app" (universal: Apple silicon + Intel) and a .dmg in
# target/dist/. With APPLE_SIGNING_IDENTITY set it also signs with the
# Developer ID (hardened runtime) and, with the App Store Connect API key
# (APPLE_API_KEY, APPLE_API_ISSUER, APPLE_API_KEY_PATH), notarizes and staples
# the .dmg, then runs the same checks Gatekeeper does.
#
# Used both locally (scripts/release-macos.sh) and by .github/workflows/release.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="Probescope"
BIN=probescope
BUNDLE_ID=io.github.sdiricco.probescope
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
DIST=target/dist
APP="$DIST/$NAME.app"
DMG="$DIST/Probescope_${VERSION}_universal.dmg"

echo "== build $VERSION (arm64 + x86_64) =="
rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --locked --target "$t"
done

rm -rf "$DIST" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/$BIN" \
  "target/aarch64-apple-darwin/release/$BIN" "target/x86_64-apple-darwin/release/$BIN"

echo "== icon =="
ICONSET="$DIST/AppIcon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) assets/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>$BIN</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>MIT license</string>
</dict>
</plist>
PLIST

SIGN="${APPLE_SIGNING_IDENTITY:-}"
if [[ -n "$SIGN" ]]; then
  echo "== sign app =="
  codesign --force --options runtime --timestamp --sign "$SIGN" "$APP"
fi

echo "== dmg =="
STAGE="$DIST/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -quiet -volname "$NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"

if [[ -n "$SIGN" ]]; then
  codesign --force --timestamp --sign "$SIGN" "$DMG"
  if [[ -n "${APPLE_API_KEY:-}" ]]; then
    echo "== notarize (a few minutes) =="
    xcrun notarytool submit "$DMG" --wait \
      --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER"
    xcrun stapler staple "$DMG"
    echo "== checks =="
    codesign --verify --deep --strict --verbose=2 "$APP"
    xcrun stapler validate "$DMG"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$DMG"
    MNT=$(mktemp -d)
    hdiutil attach -quiet -nobrowse -readonly -mountpoint "$MNT" "$DMG"
    spctl --assess --type execute --verbose=2 "$MNT/$NAME.app"
    hdiutil detach -quiet "$MNT"
  fi
fi

shasum -a 256 "$DMG"
echo "OK: $DMG"
