# Release build image: Ubuntu 22.04 (glibc 2.35), so the .deb also runs on Debian 12,
# Ubuntu 22.04/24.04, Linux Mint 21/22 and Kali Rolling.
FROM ubuntu:22.04

ARG RUST_VERSION=1.100.0
ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo \
    PATH=/opt/cargo/bin:$PATH

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential pkg-config libfontconfig1-dev binutils ca-certificates curl dpkg-dev \
 && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain "$RUST_VERSION" \
 && chmod -R a+rX /opt/rustup /opt/cargo
