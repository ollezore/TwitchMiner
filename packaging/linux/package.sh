#!/usr/bin/env bash
# Упаковка уже собранных бинарников (target/release/drops-miner и drops-miner-login)
# в AppImage, .deb и .rpm. Используется в CI (.github/workflows/release.yml).
#   packaging/linux/package.sh <версия> <папка_вывода>
# Нужны: fpm (gem install fpm), rpm, wget.
set -euo pipefail
VER="$1"; OUT="$(realpath -m "$2")"
cd "$(dirname "$0")/../.."
BIN=target/release
mkdir -p "$OUT"

# --- общий корень файловой системы для .deb/.rpm ---
ROOT=$(mktemp -d)
install -Dm755 "$BIN/drops-miner"        "$ROOT/usr/bin/drops-miner"
install -Dm755 "$BIN/drops-miner-login"  "$ROOT/usr/bin/drops-miner-login"
install -Dm644 packaging/linux/drops-miner.desktop "$ROOT/usr/share/applications/drops-miner.desktop"
install -Dm644 packaging/linux/drops-miner.png     "$ROOT/usr/share/icons/hicolor/256x256/apps/drops-miner.png"
install -Dm644 crates/ui/ui/icons/app.svg          "$ROOT/usr/share/icons/hicolor/scalable/apps/drops-miner.svg"

COMMON=(-s dir -n drops-miner -v "$VER" --license GPL-3.0-or-later --maintainer ollezore
  --url https://github.com/ollezore/TwitchMiner --description "Twitch + Kick Drops Miner" -C "$ROOT")

fpm "${COMMON[@]}" -t deb -a amd64 -p "$OUT/DropsMiner_${VER}_amd64.deb" \
  -d "libssl3 | libssl3t64" -d libfontconfig1 -d libxkbcommon0 \
  --deb-recommends libwebkit2gtk-4.1-0 --deb-recommends libxkbcommon-x11-0 usr
fpm "${COMMON[@]}" -t rpm -a x86_64 -p "$OUT/DropsMiner-${VER}-1.x86_64.rpm" \
  -d openssl-libs -d fontconfig -d libxkbcommon usr

# --- AppImage ---
APPDIR=$(mktemp -d)/AppDir
mkdir -p "$APPDIR/usr/bin"
cp "$BIN/drops-miner" "$BIN/drops-miner-login" "$APPDIR/usr/bin/"
cp packaging/linux/drops-miner.png "$APPDIR/drops-miner.png"
cp packaging/linux/drops-miner.desktop "$APPDIR/drops-miner.desktop"
cat > "$APPDIR/AppRun" <<'A'
#!/bin/sh
exec "$(dirname "$(readlink -f "$0")")/usr/bin/drops-miner" "$@"
A
chmod +x "$APPDIR/AppRun"
TOOL=$(mktemp -d)/appimagetool
wget -q -O "$TOOL" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x "$TOOL"
ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" "$OUT/DropsMiner_${VER}_amd64.AppImage"
ls -la "$OUT"
