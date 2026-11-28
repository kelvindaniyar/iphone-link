#!/usr/bin/env bash
# Builds dist/iphone-link_<version>_<arch>.deb (Debian, Ubuntu, Linux Mint, Kali, Pop!_OS ...).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
REPO="$(cd "$ROOT/.." && pwd)"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/apps/iphone-link-desktop/Cargo.toml" | head -1)"
ARCH="$(dpkg --print-architecture)"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
STAGE="$TARGET_DIR/linux-pkg/deb/iphone-link_${VERSION}_${ARCH}"
OUT="$ROOT/dist"

cargo build --release --manifest-path "$ROOT/Cargo.toml" -p iphone-link-desktop

rm -rf "$STAGE"
install -Dm755 "$TARGET_DIR/release/iphone-link-v4" "$STAGE/usr/bin/iphone-link"
install -Dm644 "$ROOT/packaging/linux/iphone-link.desktop" "$STAGE/usr/share/applications/iphone-link.desktop"
install -Dm644 "$REPO/assets/logo.png" "$STAGE/usr/share/icons/hicolor/512x512/apps/iphone-link.png"

SIZE_KB="$(du -sk "$STAGE/usr" | cut -f1)"
mkdir -p "$STAGE/DEBIAN"
# FFmpeg, PulseAudio and usbmuxd are loaded at runtime (dlopen / socket), so they are plain
# package dependencies rather than link-time ones.
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: iphone-link
Version: ${VERSION}
Architecture: ${ARCH}
Maintainer: iPhone Link
Installed-Size: ${SIZE_KB}
Section: utils
Priority: optional
Depends: usbmuxd, ffmpeg, libpulse0, libfontconfig1, libxkbcommon0
Recommends: pipewire-pulse | pulseaudio
Description: Mirror and control your iPhone from Linux
 USB (usbmuxd) and Wi-Fi mirroring of iOS 27+ devices with touch and keyboard
 control, plus PC audio. Video is decoded with the system FFmpeg.
CONTROL

mkdir -p "$OUT"
dpkg-deb --root-owner-group --build "$STAGE" "$OUT/iphone-link_${VERSION}_${ARCH}.deb"
echo "Built $OUT/iphone-link_${VERSION}_${ARCH}.deb"
# The newest glibc symbol decides the oldest distro the package runs on.
GLIBC_FLOOR="$(objdump -T "$STAGE/usr/bin/iphone-link" | awk '$2 != "w" && /GLIBC_/ {print}' \
    | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)"
echo "Requires ${GLIBC_FLOOR} (use build-deb-docker.sh for a package that runs on Ubuntu 22.04+ / Debian 12+)"
