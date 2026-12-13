#!/usr/bin/env bash
# Build a Debian package: dist/ouclip_<version>_<arch>.deb
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo >/dev/null && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

command -v dpkg-deb >/dev/null || { echo "dpkg-deb not found (Debian/Ubuntu only)" >&2; exit 1; }
command -v cargo >/dev/null || { echo "cargo not found" >&2; exit 1; }

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH="$(dpkg --print-architecture)"
DIST="$ROOT/dist"
STAGE="$DIST/stage"
DEB="$DIST/ouclip_${VERSION}_${ARCH}.deb"

echo "==> building OuClip $VERSION ($ARCH)"
cargo build --release --locked

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN"

install -Dm755 target/release/ouclip "$STAGE/usr/bin/ouclip-egui"
install -Dm755 target/release/ouclip-gtk "$STAGE/usr/bin/ouclip-gtk"
install -Dm755 target/release/ouclipd "$STAGE/usr/bin/ouclipd"
# popup goes to the GTK frontend, the rest of the CLI to the egui build
cat > "$STAGE/usr/bin/ouclip" <<'DISPATCH'
#!/bin/sh
case "$1" in
  popup|"")
    exec /usr/bin/ouclip-gtk "$@" ;;
  *)
    exec /usr/bin/ouclip-egui "$@" ;;
esac
DISPATCH
chmod 755 "$STAGE/usr/bin/ouclip"

sed "s|@BINDIR@|/usr/bin|g" shared/org.ouclip.OuClip.desktop.in \
    > /tmp/ouclip-desktop.$$ 
install -Dm644 /tmp/ouclip-desktop.$$ "$STAGE/usr/share/applications/org.ouclip.OuClip.desktop"
rm -f /tmp/ouclip-desktop.$$

sed "s|@BINDIR@|/usr/bin|g" shared/org.ouclip.OuClip-autostart.desktop.in \
    > /tmp/ouclip-autostart.$$
install -Dm644 /tmp/ouclip-autostart.$$ "$STAGE/etc/xdg/autostart/org.ouclip.OuClip.desktop"
rm -f /tmp/ouclip-autostart.$$

install -Dm644 assets/ouclip.svg "$STAGE/usr/share/icons/hicolor/scalable/apps/ouclip.svg"
install -Dm644 assets/ouclip-symbolic.svg "$STAGE/usr/share/icons/hicolor/scalable/apps/ouclip-symbolic.svg"
install -Dm644 README.md "$STAGE/usr/share/doc/ouclip/README.md"
install -Dm644 LICENSE "$STAGE/usr/share/doc/ouclip/copyright"

SIZE="$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)"
sed "s|@VERSION@|$VERSION|; s|@ARCH@|$ARCH|; s|@INSTALLED_SIZE@|$SIZE|" \
    packaging/control.in > "$STAGE/DEBIAN/control"
chmod 644 "$STAGE/DEBIAN/control"

echo "==> packaging $DEB"
dpkg-deb --build --root-owner-group "$STAGE" "$DEB"
rm -rf "$STAGE"

echo
echo "Built: $DEB"
dpkg-deb --info "$DEB"
