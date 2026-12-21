#!/usr/bin/env bash
# Builds target/dist/RustNotes-<version>-<arch>.dmg on macOS.
#
#   scripts/package-macos.sh
#
# Signing and notarization are optional:
#   CODESIGN_IDENTITY  "Developer ID Application: …" — signs the app (hardened
#                      runtime) and the DMG.
#   NOTARY_PROFILE     a `xcrun notarytool store-credentials` profile —
#                      notarizes and staples the DMG (needs CODESIGN_IDENTITY).
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
cargo build --release -p app -p rustnotes-cli
app=$(scripts/bundle-macos.sh)
cp target/release/rustnotes "$app/Contents/MacOS/"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" \
  -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
  codesign --force --timestamp --options runtime --sign "$CODESIGN_IDENTITY" \
    "$app/Contents/MacOS/rustnotes"
  codesign --force --timestamp --options runtime --sign "$CODESIGN_IDENTITY" "$app"
  codesign --verify --strict "$app"
fi

mkdir -p target/dist
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
dmg="target/dist/RustNotes-$version-$arch.dmg"
rm -f "$dmg"
hdiutil create -volname RustNotes -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
  codesign --force --timestamp --sign "$CODESIGN_IDENTITY" "$dmg"
  if [[ -n "${NOTARY_PROFILE:-}" ]]; then
    xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$dmg"
  fi
fi
echo "$dmg"
