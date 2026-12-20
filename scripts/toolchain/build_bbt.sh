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
    # Git for Windows ships /usr/bin/link.exe (GNU link), which can shadow the
    # MSVC linker when Rust is invoked from Git Bash. Prefer the MSVC toolchain
    # directory that provides cl.exe.
    if command -v cl >/dev/null 2>&1; then
      msvc_bin="$(dirname "$(command -v cl)")"
      export PATH="$msvc_bin:$PATH"
      if [[ -z "${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-}" && -x "$msvc_bin/link.exe" ]]; then
        if command -v cygpath >/dev/null 2>&1; then
          export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$(cygpath -w "$msvc_bin/link.exe")"
        else
          export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$msvc_bin/link.exe"
        fi
      fi
    fi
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