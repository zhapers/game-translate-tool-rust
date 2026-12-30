#!/bin/sh
# Assemble portable folder: GUI + engine, no installer. work/ is created
# at runtime beside the GUI exe. Linux now; Windows via GitHub Actions
# (packaging/windows-release.yml) once Sul creates the repo.
set -eu
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export TMPDIR="${TMPDIR:-$HOME/workspace/.tmp-cargo}"
mkdir -p "$TMPDIR"
# Icon is stored as base64 text in the repo (snapshot push is UTF-8 only).
[ -f src-tauri/icons/icon.png ] || base64 -d src-tauri/icons/icon.png.b64 > src-tauri/icons/icon.png
(cd ../app && cargo build --release)
(cd src-tauri && cargo build --release)
OUT="dist-portable/GT-Review"
rm -rf dist-portable
mkdir -p "$OUT/gtrans-engine" "$OUT/work"
cp target/release/gtrans-gui "$OUT/" 2>/dev/null || cp src-tauri/target/release/gtrans-gui "$OUT/"
cp ../app/target/release/gtrans "$OUT/gtrans-engine/"
cp README.md "$OUT/"
touch "$OUT/work/.keep"
echo "Portable folder: $PWD/$OUT"
find "$OUT" -type f -exec ls -la {} \;
