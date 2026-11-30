#!/usr/bin/env bash
# Builds the release .deb inside Ubuntu 22.04 so it runs on every supported distro
# (a host build on Kali/Debian testing links against a newer glibc).
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
REPO="$(cd "$ROOT/.." && pwd)"
IMAGE="iphone-link-deb-builder:22.04"

docker build -t "$IMAGE" "$HERE"
mkdir -p "$ROOT/target/linux-portable/cargo-home"
docker run --rm \
  --user "$(id -u):$(id -g)" \
  -v "$REPO:/src" \
  -e CARGO_TARGET_DIR=/src/rust-v4/target/linux-portable \
  -e CARGO_HOME=/src/rust-v4/target/linux-portable/cargo-home \
  -e RUSTUP_HOME=/opt/rustup \
  -w /src/rust-v4 \
  "$IMAGE" \
  bash -c 'export PATH=/opt/cargo/bin:$PATH; ./packaging/linux/build-deb.sh'
