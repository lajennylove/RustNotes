#!/usr/bin/env python3
"""Writes latest.json for the auto-updater (crates/update) from the
installers in a folder.

    release-manifest.py <dist-dir> <version> <owner/repo> <tag> [notes-file]

Each installer becomes an entry keyed `<os>-<arch>-<kind>` (a universal
macOS disk image one per architecture) (the keys
`update::Install::platform_key` asks for), with its download address on the
GitHub release for <tag>, its SHA-256 and size. Sign the output with
`minisign -S -m latest.json`.
"""
import hashlib
import json
import pathlib
import re
import sys

ARCH = {"x64": "x86_64", "amd64": "x86_64", "x86_64": "x86_64",
        "arm64": "aarch64", "aarch64": "aarch64",
        # A universal macOS app serves both architectures.
        "universal": ("aarch64", "x86_64")}

PATTERNS = [
    (r"RustNotes-.+-(?P<arch>[^-]+)\.msi$", "windows", "msi"),
    (r"RustNotes-.+-(?P<arch>[^-]+)\.dmg$", "macos", "dmg"),
    (r"RustNotes-.+-(?P<arch>[^-]+)\.AppImage$", "linux", "appimage"),
    (r"rustnotes_.+_(?P<arch>[^_]+)\.deb$", "linux", "deb"),
]


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main():
    dist, version, repo, tag = sys.argv[1:5]
    notes = ""
    if len(sys.argv) > 5:
        notes = pathlib.Path(sys.argv[5]).read_text(encoding="utf-8").strip()
    platforms = {}
    for path in sorted(pathlib.Path(dist).rglob("*")):
        if not path.is_file():
            continue
        for pattern, os_name, kind in PATTERNS:
            m = re.match(pattern, path.name)
            if m and m.group("arch") in ARCH:
                archs = ARCH[m.group("arch")]
                entry = {
                    "url": f"https://github.com/{repo}/releases/download/{tag}/{path.name}",
                    "sha256": sha256(path),
                    "size": path.stat().st_size,
                }
                for arch in archs if isinstance(archs, tuple) else (archs,):
                    platforms[f"{os_name}-{arch}-{kind}"] = entry
    if not platforms:
        sys.exit("no installers found")
    manifest = {"version": version.lstrip("v"), "notes": notes, "platforms": platforms}
    json.dump(manifest, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
