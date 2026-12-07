#!/usr/bin/env bash
# Remove installed OuClip files. History and configuration are kept.
set -euo pipefail

PREFIX="/usr/local"
USER_MODE=0

while [ $# -gt 0 ]; do
    case "$1" in
        --user) PREFIX="$HOME/.local"; USER_MODE=1 ;;
        --prefix) PREFIX="${2:?--prefix needs a directory}"; shift ;;
        -h|--help) sed -n '2,4p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

SHARE="$PREFIX/share"
if [ "$USER_MODE" = 1 ]; then
    AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
else
    AUTOSTART_DIR="/etc/xdg/autostart"
fi

# Stop a running daemon if the CLI is still available.
if [ -x "$PREFIX/bin/ouclip" ]; then
    "$PREFIX/bin/ouclip" stop >/dev/null 2>&1 || true
fi

rm -f "$PREFIX/bin/ouclip" "$PREFIX/bin/ouclipd"
rm -f "$SHARE/applications/org.ouclip.OuClip.desktop"
rm -f "$SHARE/icons/hicolor/scalable/apps/ouclip.svg" "$SHARE/icons/hicolor/scalable/apps/ouclip-symbolic.svg"
rm -f "$AUTOSTART_DIR/org.ouclip.OuClip.desktop"

echo "OuClip removed from $PREFIX"
echo "History and configuration in your home directory were kept."
