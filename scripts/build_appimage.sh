#!/usr/bin/env bash
#
# Build a Linux AppImage of the BananaLinux Flasher.
#
# Usage:
#   scripts/build_appimage.sh [VERSION] [OUTPUT_DIR]
#
# Requirements:
#   * python3 with Tkinter and PyInstaller installed (or PYTHON=... to point at
#     an interpreter that has them)
#   * curl or wget, and network access to fetch the pinned appimagetool
#
# APP_DIR=... packs the program and notices built by scripts/build_rust.sh
# instead; Python is not needed then, but VERSION is.
#
# Produces: <OUTPUT_DIR>/BananaLinuxFlasher-<VERSION>-<arch>.AppImage
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-$(sed -n 's/^APP_VERSION = "\([^"]*\)".*/\1/p' "$ROOT/flash_banana.py")}"
OUTDIR="${2:-$ROOT/dist}"
PYTHON="${PYTHON:-python3}"

ARCH="${ARCH:-$(uname -m)}"
case "$ARCH" in
  x86_64 | amd64) APPIMAGE_ARCH=x86_64 ;;
  aarch64 | arm64) APPIMAGE_ARCH=aarch64 ;;
  *) APPIMAGE_ARCH="$ARCH" ;;
esac

if [ -z "$VERSION" ]; then
  echo "error: could not determine version" >&2
  exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -n "${APP_DIR:-}" ]; then
  BIN="$APP_DIR/BananaLinuxFlasher"
  # Makes the file reproducible.
  export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct)}"
else
  echo "==> Building Linux binary with PyInstaller (version $VERSION, $APPIMAGE_ARCH)"
  (
    cd "$ROOT"
    "$PYTHON" -m PyInstaller --clean --noconfirm BananaLinuxFlasher.spec
  )
  BIN="$ROOT/dist/BananaLinuxFlasher"
fi
[ -x "$BIN" ] || { echo "error: there is no program at $BIN" >&2; exit 1; }

echo "==> Assembling AppDir"
APPDIR="$WORK/BananaLinuxFlasher.AppDir"
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps"
install -m 0755 "$BIN" "$APPDIR/usr/bin/BananaLinuxFlasher"
install -D -m 0644 "$ROOT/LICENSE" "$APPDIR/usr/share/doc/bananalinux-flasher/LICENSE"
if [ -n "${APP_DIR:-}" ]; then
  install -D -m 0644 "$APP_DIR/THIRD-PARTY-NOTICES.txt" \
    "$APPDIR/usr/share/doc/bananalinux-flasher/THIRD-PARTY-NOTICES.txt"
fi
install -m 0644 "$ROOT/docs/banana.png" "$APPDIR/bananalinux-flasher.png"
install -m 0644 "$ROOT/docs/banana.png" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps/bananalinux-flasher.png"

cat > "$APPDIR/bananalinux-flasher.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=BananaLinux Flasher
Comment=Flash BananaLinux to a microSD card for Anbernic RG DS handhelds
Exec=BananaLinuxFlasher
Icon=bananalinux-flasher
Categories=Utility;System;
Terminal=false
EOF
install -m 0644 "$APPDIR/bananalinux-flasher.desktop" \
  "$APPDIR/usr/share/applications/bananalinux-flasher.desktop"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
# AppRun: launch the bundled BananaLinux Flasher.
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/BananaLinuxFlasher" "$@"
EOF
chmod +x "$APPDIR/AppRun"

echo "==> Fetching appimagetool and the AppImage runtime"
case "$APPIMAGE_ARCH" in
  x86_64)
    TOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
  aarch64)
    TOOL_SHA256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    RUNTIME_SHA256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
  *) echo "error: no pinned appimagetool for $APPIMAGE_ARCH" >&2; exit 1 ;;
esac

# fetch URL FILE SHA256
fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl -fL --retry 3 -o "$2" "$1"
  else
    wget -O "$2" "$1"
  fi
  echo "$3  $2" | sha256sum -c -
}

APPIMAGETOOL="$WORK/appimagetool"
RUNTIME="$WORK/runtime"
fetch "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$APPIMAGE_ARCH.AppImage" \
  "$APPIMAGETOOL" "$TOOL_SHA256"
fetch "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$APPIMAGE_ARCH" \
  "$RUNTIME" "$RUNTIME_SHA256"
chmod +x "$APPIMAGETOOL"

echo "==> Building AppImage"
mkdir -p "$OUTDIR"
OUT="$OUTDIR/BananaLinuxFlasher-$VERSION-$APPIMAGE_ARCH.AppImage"
# --appimage-extract-and-run avoids needing FUSE (works in containers/CI too).
ARCH="$APPIMAGE_ARCH" "$APPIMAGETOOL" --appimage-extract-and-run \
  --runtime-file "$RUNTIME" "$APPDIR" "$OUT"
echo "==> Wrote $OUT"
