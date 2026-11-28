#!/usr/bin/env bash
# Builds dist/iPhone_Link-<version>-<arch>.AppImage with appimagetool (https://github.com/AppImage/appimagetool).
# The host still needs usbmuxd, FFmpeg and PulseAudio/PipeWire installed; they are loaded at runtime.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
REPO="$(cd "$ROOT/.." && pwd)"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/apps/iphone-link-desktop/Cargo.toml" | head -1)"
ARCH="$(uname -m)"
APPDIR="$ROOT/target/linux-pkg/AppDir"
OUT="$ROOT/dist"
TOOL="${APPIMAGETOOL:-$(command -v appimagetool || true)}"

if [ -z "$TOOL" ]; then
    echo "appimagetool not found. Download it from https://github.com/AppImage/appimagetool/releases," >&2
    echo "make it executable, and put it on PATH or set APPIMAGETOOL=/path/to/appimagetool." >&2
    exit 1
fi

cargo build --release --manifest-path "$ROOT/Cargo.toml" -p iphone-link-desktop

rm -rf "$APPDIR"
install -Dm755 "$ROOT/target/release/iphone-link-v4" "$APPDIR/usr/bin/iphone-link"
install -Dm644 "$ROOT/packaging/linux/iphone-link.desktop" "$APPDIR/iphone-link.desktop"
install -Dm644 "$REPO/assets/logo.png" "$APPDIR/iphone-link.png"
install -Dm644 "$REPO/assets/logo.png" "$APPDIR/usr/share/icons/hicolor/512x512/apps/iphone-link.png"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/iphone-link" "$@"
APPRUN
chmod 755 "$APPDIR/AppRun"

mkdir -p "$OUT"
ARCH="$ARCH" "$TOOL" "$APPDIR" "$OUT/iPhone_Link-${VERSION}-${ARCH}.AppImage"
echo "Built $OUT/iPhone_Link-${VERSION}-${ARCH}.AppImage"
