#!/usr/bin/env bash
# Build v380 Viewer.app and V380Viewer.dmg for this Mac. Run from this folder, on a Mac.
# UNIVERSAL=1 builds for both Intel and Apple Silicon (needs both Rust targets) and takes about twice as long.
# SIGN="Developer ID Application: ..." signs with that certificate. Without it the app is signed for no one in particular.
set -euo pipefail
source tools/env.sh
O=target/mac; ID=com.v380viewer.app
# Put it together outside this folder: iCloud marks apps in Documents, and other Macs then call the signature broken.
W="$(mktemp -d)"; trap 'hdiutil detach -quiet "$W/check" 2>/dev/null || true; rm -rf "$W"' EXIT
mkdir "$W/image" "$W/check"; APP="$W/image/v380 Viewer.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
case "$(uname -m)" in arm64) TARGETS=aarch64-apple-darwin ;; *) TARGETS=x86_64-apple-darwin ;; esac
[ -z "${UNIVERSAL:-}" ] || TARGETS="x86_64-apple-darwin aarch64-apple-darwin"
FLAGS=(); PROGRAMS=()
for t in $TARGETS; do FLAGS+=(--target "$t"); PROGRAMS+=("target/$t/release/V380Viewer"); done
cargo build --release --bin V380Viewer "${FLAGS[@]}"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/V380Viewer" "${PROGRAMS[@]}"
cp assets/icon.icns "$APP/Contents/Resources/icon.icns"
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleName</key><string>v380 Viewer</string>
  <key>CFBundleExecutable</key><string>V380Viewer</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDownloadsFolderUsageDescription</key><string>v380 Viewer saves snapshots and the videos you download there.</string>
  <key>NSMicrophoneUsageDescription</key><string>v380 Viewer sends your voice to the camera's speaker while you use Speak.</string>
  <key>NSLocalNetworkUsageDescription</key><string>v380 Viewer finds and shows the cameras on your home network.</string>
  <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/><key>NSAllowsArbitraryLoadsInWebContent</key><true/></dict>
</dict></plist>
P
plutil -lint -s "$APP/Contents/Info.plist"
codesign --force --timestamp=none --identifier "$ID" --sign "${SIGN:--}" "$APP"
codesign --verify --strict "$APP"
# The disk image shows the app next to a shortcut to Applications, to drag it onto.
ln -s /Applications "$W/image/Applications"
hdiutil create -quiet -volname "v380 Viewer" -srcfolder "$W/image" -format UDZO "$W/V380Viewer.dmg"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$W/check" "$W/V380Viewer.dmg"
codesign --verify --strict "$W/check/v380 Viewer.app"
rm -rf "$O/v380 Viewer.app" "$O/V380Viewer.dmg"; mkdir -p "$O"; cp "$W/V380Viewer.dmg" "$O/"; ditto "$APP" "$O/v380 Viewer.app"
lipo -archs "$APP/Contents/MacOS/V380Viewer"; ls -la "$O/V380Viewer.dmg"
