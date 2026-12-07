#!/usr/bin/env bash
# Install OuClip (Rust) for OU Desktop.
#
# Usage:
#   sudo ./install.sh                 system-wide under /usr/local
#   ./install.sh --user               per user under ~/.local (no root)
#   ./install.sh --prefix /opt/ouclip custom prefix
#   ./install.sh --no-autostart       do not start the daemon at login
set -euo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="/usr/local"
AUTOSTART=1
USER_MODE=0

while [ $# -gt 0 ]; do
    case "$1" in
        --user) PREFIX="$HOME/.local"; USER_MODE=1 ;;
        --prefix) PREFIX="${2:?--prefix needs a directory}"; shift ;;
        --no-autostart) AUTOSTART=0 ;;
        -h|--help)
            sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
            exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

BIN="$PREFIX/bin"
SHARE="$PREFIX/share"
if [ "$USER_MODE" = 1 ]; then
    AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
else
    AUTOSTART_DIR="/etc/xdg/autostart"
fi

if ! command -v cargo >/dev/null && [ -n "${SUDO_USER:-}" ] && [ "${SUDO_USER}" != root ]; then
    OWNER_HOME="$(getent passwd "$SUDO_USER" | cut -d: -f6)"
    [ -x "$OWNER_HOME/.cargo/bin/cargo" ] && export PATH="$OWNER_HOME/.cargo/bin:$PATH"
fi
if ! command -v cargo >/dev/null && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null || { echo "cargo not found; install Rust first" >&2; exit 1; }

echo "Building OuClip (release)..."
# When run through sudo, build as the invoking user so target/ is not
# root-owned (the install steps still run as root).
OWNER=""
[ -n "${SUDO_USER:-}" ] && [ "${SUDO_USER}" != root ] && OWNER="$SUDO_USER"
if [ -n "$OWNER" ]; then
    OWNER_HOME="$(getent passwd "$OWNER" | cut -d: -f6)"
    CARGO_BIN="$OWNER_HOME/.cargo/bin/cargo"
    [ -x "$CARGO_BIN" ] || CARGO_BIN="$(command -v cargo)"
    sudo -u "$OWNER" -H "$CARGO_BIN" build --release --manifest-path "$SRC/Cargo.toml"
else
    cargo build --release --manifest-path "$SRC/Cargo.toml"
fi

echo "Installing to $PREFIX"
install -d "$BIN" "$SHARE/applications" "$SHARE/icons/hicolor/scalable/apps"
install -m 755 "$SRC/target/release/ouclip" "$BIN/ouclip"
install -m 755 "$SRC/target/release/ouclipd" "$BIN/ouclipd"
install -m 644 "$SRC/assets/ouclip.svg" "$SHARE/icons/hicolor/scalable/apps/ouclip.svg"
install -m 644 "$SRC/assets/ouclip-symbolic.svg" "$SHARE/icons/hicolor/scalable/apps/ouclip-symbolic.svg"

sed "s|@BINDIR@|$BIN|g" "$SRC/shared/org.ouclip.OuClip.desktop.in" \
    > "$SHARE/applications/org.ouclip.OuClip.desktop"
chmod 644 "$SHARE/applications/org.ouclip.OuClip.desktop"

if [ "$AUTOSTART" = 1 ]; then
    install -d "$AUTOSTART_DIR"
    sed "s|@BINDIR@|$BIN|g" "$SRC/shared/org.ouclip.OuClip-autostart.desktop.in" \
        > "$AUTOSTART_DIR/org.ouclip.OuClip.desktop"
    chmod 644 "$AUTOSTART_DIR/org.ouclip.OuClip.desktop"
    echo "Autostart entry: $AUTOSTART_DIR/org.ouclip.OuClip.desktop"
fi

if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$SHARE/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q "$SHARE/icons/hicolor" 2>/dev/null || true
fi

echo
echo "OuClip installed."
echo "  Start now : $BIN/ouclip start"
echo "  Popup     : $BIN/ouclip popup"
echo "  Log out/in to autostart the daemon, or start it manually."
