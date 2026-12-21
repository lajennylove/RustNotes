#!/usr/bin/env bash
# Installs the release build for the current user on Linux: the binary in
# ~/.local/bin, the hicolor icons and rustnotes.desktop, so launchers and
# the window list show the RustNotes icon (matched by app id "rustnotes").
#
#   cargo build --release -p app && scripts/install-linux.sh
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
install -Dm755 "$repo/target/release/rustnotes-app" "$HOME/.local/bin/rustnotes-app"
for dir in "$repo"/crates/app/assets/icons/linux/hicolor/*/apps; do
  size=$(basename "$(dirname "$dir")")
  install -Dm644 "$dir/rustnotes.png" "$data/icons/hicolor/$size/apps/rustnotes.png"
done
install -Dm644 "$repo/packaging/linux/rustnotes.desktop" "$data/applications/rustnotes.desktop"
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q "$data/icons/hicolor" || true
command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
echo "Installed. Make sure ~/.local/bin is on your PATH."
