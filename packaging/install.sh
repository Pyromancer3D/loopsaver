#!/bin/sh
# Installs Loopsaver for the current user. No root needed.
#   ./install.sh              install or update
#   ./install.sh --uninstall  remove (settings are kept)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/loopsaver.desktop"
icon="$data/icons/hicolor/scalable/apps/loopsaver.svg"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin/loopsaver" "$desktop" "$icon"
    echo "Loopsaver removed."
    exit 0
fi
[ "$(id -u)" -ne 0 ] || { echo "Run this as your normal user, not root." >&2; exit 1; }
[ "$(uname -m)" = x86_64 ] || { echo "This build is for 64-bit Intel/AMD PCs." >&2; exit 1; }

mkdir -p "$bin" "$(dirname "$desktop")" "$(dirname "$icon")"
install -m 755 "$here/loopsaver" "$bin/loopsaver"
install -m 644 "$here/loopsaver.svg" "$icon"
cat > "$desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Loopsaver
Comment=Loop a GIF or video silently on every display
Exec="$bin/loopsaver"
Icon=loopsaver
Terminal=false
Categories=AudioVideo;Video;
StartupWMClass=loopsaver
Actions=Start;

[Desktop Action Start]
Name=Start playing now
Exec="$bin/loopsaver" --start
EOF
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$(dirname "$desktop")" 2>/dev/null || true
echo "Installed. Open Loopsaver from your app menu, or run: $bin/loopsaver"
