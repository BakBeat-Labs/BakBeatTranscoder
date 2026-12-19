#!/usr/bin/env bash
# Build the bbt Rust binary for a target platform.
#
#   build_bbt.sh macos-arm64|linux-x86_64|windows-x86_64 <output-dir>
#
# Uses Cargo.lock (--locked). Output is <output>/bbt (or bbt.exe).
set -euo pipefail

target="${1:?usage: build_bbt.sh macos-arm64|linux-x86_64|windows-x86_64 <output-dir>}"
mkdir -p "${2:?usage: build_bbt.sh macos-arm64|linux-x86_64|windows-x86_64 <output-dir>}"
out="$(cd "$2" && pwd)"

case "$target" in
  macos-arm64)
    rustup target add aarch64-apple-darwin
    cargo build --release --locked --target aarch64-apple-darwin
    cp target/aarch64-apple-darwin/release/bbt "$out/bbt"
    lipo -archs "$out/bbt" | grep -qw arm64
    ;;
  linux-x86_64)
    rustup target add x86_64-unknown-linux-musl
    sudo apt-get update
    sudo apt-get install -y musl-tools
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cp target/x86_64-unknown-linux-musl/release/bbt "$out/bbt"
    ;;
  windows-x86_64)
    cargo build --release --locked
    cp target/release/bbt.exe "$out/bbt.exe"
    ;;
  *)
    echo "unsupported target: $target" >&2
    exit 2
    ;;
esac

chmod +x "$out/bbt" "$out/bbt.exe" 2>/dev/null || true
echo "built bbt -> $out"