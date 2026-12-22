#!/usr/bin/env bash
# Builds target/dist/RustNotes-<version>-<arch>.dmg on macOS.
#
#   scripts/package-macos.sh              # this Mac's architecture
#   scripts/package-macos.sh --universal  # Apple silicon + Intel in one app
#
# --universal builds for aarch64-apple-darwin and x86_64-apple-darwin
# (adding the targets with rustup), joins the binaries with lipo and names
# the disk image RustNotes-<version>-universal.dmg.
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
if [[ "${1:-}" == "--universal" ]]; then
  arch=universal
  targets=(aarch64-apple-darwin x86_64-apple-darwin)
  rustup target add "${targets[@]}"
  for t in "${targets[@]}"; do
    cargo build --release -p app -p rustnotes-cli --target "$t"
  done
  # bundle-macos.sh and the copy below take the binaries from target/release.
  mkdir -p target/release
  for bin in rustnotes-app rustnotes; do
    lipo -create -output "target/release/$bin" \
      "target/aarch64-apple-darwin/release/$bin" "target/x86_64-apple-darwin/release/$bin"
    # `lipo -archs` (newer lipo refuses `-verify_arch` with two arches).
    archs=$(lipo -archs "target/release/$bin")
    for want in arm64 x86_64; do
      case " $archs " in *" $want "*) ;; *) echo "$bin has no $want code: $archs" >&2; exit 1 ;; esac
    done
  done
else
  cargo build --release -p app -p rustnotes-cli
fi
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
