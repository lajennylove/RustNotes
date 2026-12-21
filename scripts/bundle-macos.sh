#!/usr/bin/env bash
# Builds target/release/RustNotes.app on macOS: the release binary, the
# Info.plist and the icon, so Finder and the Dock show the RustNotes icon.
# scripts/package-macos.sh builds on this: version, signing, DMG.
#
#   cargo build --release -p app && scripts/bundle-macos.sh
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
app="$repo/target/release/RustNotes.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$repo/target/release/rustnotes-app" "$app/Contents/MacOS/"
cp "$repo/packaging/macos/Info.plist" "$app/Contents/"
cp "$repo/crates/app/assets/icons/macos/RustNotes.icns" "$app/Contents/Resources/"
echo "$app"
