#!/usr/bin/env bash
# Drops Miner — сборка AppImage одной командой.   ./build-appimage.sh
# Результат: ./DropsMiner-x86_64.AppImage
set -euo pipefail
cd "$(dirname "$0")"
say() { printf '\n\033[1;35m==> %s\033[0m\n' "$*"; }

say "Системные зависимости (нужен sudo)"
# Ставим по одному пакету: если какого-то нет в репозитории дистрибутива — пропускаем, а не падаем.
# Несколько вариантов имени через "|" — берётся первый, который существует.
install_list() { # $1 = команда установки одного пакета
  local inst="$1"; shift
  local spec p ok
  for spec in "$@"; do
    ok=0
    IFS='|' read -ra alts <<< "$spec"
    for p in "${alts[@]}"; do
      if $inst "$p" >/dev/null 2>&1; then ok=1; break; fi
    done
    [ $ok = 1 ] || echo "  (пропущен: $spec)"
  done
}
if command -v apt-get >/dev/null; then
  sudo apt-get update || true
  install_list "sudo apt-get install -y" build-essential pkg-config curl wget file xz-utils unzip cmake git     libssl-dev "libfontconfig-dev|libfontconfig1-dev" libfreetype-dev "libxkbcommon-dev" "libxkbcommon-x11-dev"     libwayland-dev libx11-dev libx11-xcb-dev libxcb1-dev libxcb-xkb-dev libxcb-shape0-dev libxcb-xfixes0-dev libxcb-render0-dev     libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev libegl1-mesa-dev "libgtk-3-dev" "libwebkit2gtk-4.1-dev" libdbus-1-dev     "libfuse2|libfuse2t64" zenity xdg-desktop-portal
elif command -v pacman >/dev/null; then
  sudo pacman -Sy --noconfirm || true
  install_list "sudo pacman -S --needed --noconfirm" base-devel pkgconf cmake git curl wget file unzip openssl fontconfig freetype2     libxkbcommon libxkbcommon-x11 wayland libx11 libxcb xcb-util libxcursor libxrandr libxi mesa libglvnd gtk3 webkit2gtk-4.1 dbus fuse2 zenity xdg-desktop-portal
elif command -v dnf >/dev/null; then
  install_list "sudo dnf install -y" gcc gcc-c++ make cmake git pkgconf-pkg-config curl wget file unzip xz openssl-devel fontconfig-devel freetype-devel     libxkbcommon-devel libxkbcommon-x11-devel wayland-devel libX11-devel libxcb-devel xcb-util-devel libXcursor-devel libXrandr-devel libXi-devel     mesa-libGL-devel mesa-libEGL-devel gtk3-devel webkit2gtk4.1-devel dbus-devel fuse-libs zenity xdg-desktop-portal
elif command -v zypper >/dev/null; then
  install_list "sudo zypper --non-interactive install" gcc gcc-c++ make cmake git pkg-config curl wget file unzip libopenssl-devel fontconfig-devel freetype-devel     libxkbcommon-devel libxkbcommon-x11-devel wayland-devel libX11-devel libxcb-devel libXcursor-devel libXrandr-devel libXi-devel     Mesa-libGL-devel Mesa-libEGL-devel gtk3-devel webkit2gtk3-soup2-devel dbus-1-devel fuse zenity xdg-desktop-portal
else
  echo "Неизвестный дистрибутив: поставьте вручную gcc, cmake, pkg-config, openssl-dev, fontconfig-dev, xkbcommon(+x11), wayland, X11/xcb, gtk3, dbus, fuse2"
fi

if ! command -v cargo >/dev/null; then
  say "Ставлю Rust (rustup)"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
fi
source "$HOME/.cargo/env" 2>/dev/null || true

say "Собираю (первый раз 5–15 минут)"
cargo build --release -p drops-miner
# окно входа в Twitch (нужен WebKitGTK 4.1); не собралось — вход будет через браузер
cargo build --release -p drops-miner-login || echo "  (окно входа не собрано — вход через браузер)"

say "Собираю AppDir"
rm -rf AppDir && mkdir -p AppDir/usr/bin
cp target/release/drops-miner AppDir/usr/bin/drops-miner
[ -x target/release/drops-miner-login ] && cp target/release/drops-miner-login AppDir/usr/bin/
cp crates/ui/ui/icons/app.svg AppDir/drops-miner.svg
cat > AppDir/drops-miner.desktop <<D
[Desktop Entry]
Type=Application
Name=Drops Miner
Comment=Twitch + Kick Drops Miner
Exec=drops-miner
Icon=drops-miner
Categories=Utility;
Terminal=false
D
cat > AppDir/AppRun <<'A'
#!/bin/sh
exec "$(dirname "$(readlink -f "$0")")/usr/bin/drops-miner" "$@"
A
chmod +x AppDir/AppRun

say "Скачиваю appimagetool"
[ -x appimagetool ] || { wget -q -O appimagetool https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage; chmod +x appimagetool; }

say "Пакую AppImage"
ARCH=x86_64 ./appimagetool --appimage-extract-and-run AppDir DropsMiner-x86_64.AppImage
chmod +x DropsMiner-x86_64.AppImage
say "Готово: $(pwd)/DropsMiner-x86_64.AppImage  (данные: папка data рядом с AppImage)"
