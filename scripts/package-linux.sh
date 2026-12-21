#!/usr/bin/env bash
# Builds Linux packages in target/dist:
#   RustNotes-<version>-<arch>.AppImage  (needs appimagetool on PATH, or
#                                         APPIMAGETOOL=/path/to/appimagetool)
#   rustnotes_<version>_<debarch>.deb    (needs dpkg-deb)
# Whatever tool is missing is skipped with a note.
#
#   scripts/package-linux.sh
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
cargo build --release -p app -p rustnotes-cli
mkdir -p target/dist

# Installs the files under a prefix ($1), as /usr would hold them.
install_tree() {
  local root=$1
  install -Dm755 target/release/rustnotes-app "$root/usr/bin/rustnotes-app"
  install -Dm755 target/release/rustnotes "$root/usr/bin/rustnotes"
  install -Dm644 packaging/linux/rustnotes.desktop "$root/usr/share/applications/rustnotes.desktop"
  for dir in crates/app/assets/icons/linux/hicolor/*/apps; do
    size=$(basename "$(dirname "$dir")")
    install -Dm644 "$dir/rustnotes.png" "$root/usr/share/icons/hicolor/$size/apps/rustnotes.png"
  done
  install -Dm644 LICENSE "$root/usr/share/doc/rustnotes/copyright"
}

tool=${APPIMAGETOOL:-$(command -v appimagetool || true)}
if [[ -n "$tool" ]]; then
  appdir=$(mktemp -d)/RustNotes.AppDir
  install_tree "$appdir"
  cp packaging/linux/rustnotes.desktop "$appdir/"
  cp crates/app/assets/icons/linux/hicolor/256x256/apps/rustnotes.png "$appdir/rustnotes.png"
  cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/rustnotes-app" "$@"
RUN
  chmod +x "$appdir/AppRun"
  ARCH=$arch "$tool" "$appdir" "target/dist/RustNotes-$version-$arch.AppImage"
  echo "target/dist/RustNotes-$version-$arch.AppImage"
else
  echo "appimagetool not found: no AppImage (set APPIMAGETOOL)" >&2
fi

if command -v dpkg-deb >/dev/null; then
  debarch=$(dpkg --print-architecture)
  pkg=$(mktemp -d)/rustnotes
  install_tree "$pkg"
  mkdir -p "$pkg/DEBIAN"
  cat > "$pkg/DEBIAN/control" <<CONTROL
Package: rustnotes
Version: $version
Section: editors
Priority: optional
Architecture: $debarch
Depends: libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1, libfontconfig1, libfreetype6, libasound2 | libasound2t64, libssl3 | libssl3t64
Maintainer: RustNotes contributors
Description: Fast native notes app for Obsidian vaults
 Opens Obsidian vaults unchanged and includes an MCP server (rustnotes mcp).
CONTROL
  deb="target/dist/rustnotes_${version}_${debarch}.deb"
  dpkg-deb --root-owner-group --build "$pkg" "$deb" >/dev/null
  echo "$deb"
else
  echo "dpkg-deb not found: no .deb" >&2
fi
