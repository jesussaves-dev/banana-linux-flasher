#!/usr/bin/env bash
#
# Build the Rust flasher so that the same source, toolchain and system
# libraries give the same bytes, wherever the source and Cargo's files are.
#
# Usage:
#   scripts/build_rust.sh [TARGET]        (default: the host)
#
# Run it in Git Bash on Windows. Requirements: the toolchain named in
# rust/rust-toolchain.toml, a C compiler and, for the notices, jq.
#
# Produces in dist-rust/: BananaLinuxFlasher[.exe], LICENSE, THIRD-PARTY-NOTICES.txt
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/rust"
TARGET="${1:-$(rustc -vV | sed -n 's/^host: //p')}"

native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
HOME_DIR="$(native "${CARGO_HOME:-$HOME/.cargo}")"
SOURCE_DIR="$(native "$ROOT")"

# The settings are passed in one variable, so none of the caller's apply.
unset RUSTFLAGS
FLAGS="--remap-path-prefix=$HOME_DIR=/cargo"$'\x1f'"--remap-path-prefix=$SOURCE_DIR=/source"
EXE=BananaLinuxFlasher
case "$TARGET" in
  *-windows-msvc)
    # No Visual C++ runtime to install, and no timestamp in the file.
    FLAGS+=$'\x1f'"-Ctarget-feature=+crt-static"$'\x1f'"-Clink-arg=/Brepro"
    EXE+=.exe ;;
  *-windows-*) EXE+=.exe ;;
esac
export CARGO_ENCODED_RUSTFLAGS="$FLAGS"
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct)}"

cargo build --release --locked --target "$TARGET"

mkdir -p "$ROOT/dist-rust"
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/$EXE" "$ROOT/dist-rust/$EXE"
cp "$ROOT/LICENSE" "$ROOT/dist-rust/LICENSE"
"$ROOT/scripts/rust_notices.sh" "$TARGET" > "$ROOT/dist-rust/THIRD-PARTY-NOTICES.txt"
(cd "$ROOT/dist-rust" && sha256sum "$EXE" 2>/dev/null || shasum -a 256 "$ROOT/dist-rust/$EXE")
