#!/usr/bin/env bash
# End-to-end smoke test: runs the daemon and the GUI inside Xvfb with throwaway
# XDG directories, then copies text through a real X11 clipboard owner.
#
# Requires: Xvfb, xdotool, python3-gi + GTK3 (for the clipboard owner).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo >/dev/null && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

echo "==> building"
cargo build
cargo build --example clip

BIN="$ROOT/target/debug"
CLIP="$BIN/examples/clip"
WORK="$(mktemp -d)"
export XDG_RUNTIME_DIR="$WORK/run"
export XDG_DATA_HOME="$WORK/data"
export XDG_CONFIG_HOME="$WORK/config"
# Do not register a tray icon in the real desktop session from a test daemon.
export OUCLIP_NO_TRAY=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"

XVFB_PID=""
DAEMON_PID=""
OWNER_PID=""
cleanup() {
    [ -n "$OWNER_PID" ] && kill "$OWNER_PID" 2>/dev/null || true
    [ -n "$DAEMON_PID" ] && kill "$DAEMON_PID" 2>/dev/null || true
    [ -n "$XVFB_PID" ] && kill "$XVFB_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

echo "==> starting Xvfb"
Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
XVFB_PID=$!
export DISPLAY=:99
for _ in $(seq 1 50); do
    xdotool getdisplaygeometry >/dev/null 2>&1 && break
    sleep 0.1
done
xdotool getdisplaygeometry

echo "==> starting ouclipd"
"$BIN/ouclipd" >"$WORK/daemon.log" 2>&1 &
DAEMON_PID=$!
for _ in $(seq 1 50); do
    "$BIN/ouclip" ping >/dev/null 2>&1 && break
    sleep 0.1
done
"$BIN/ouclip" ping

clipboard_owner() {
    # $1 = text, $2 = seconds to stay alive
    python3 - "$1" "$2" <<'PY'
import sys, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GLib
Gtk.init([])
clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
clipboard.set_text(sys.argv[1], -1)
GLib.timeout_add(int(float(sys.argv[2]) * 1000), Gtk.main_quit)
Gtk.main()
PY
}

clipboard_image_owner() {
    python3 - <<'PY'
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GdkPixbuf, GLib
Gtk.init([])
pixbuf = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, 8, 64, 48)
pixbuf.fill(0xff8a1fff)
Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_image(pixbuf)
GLib.timeout_add(2000, Gtk.main_quit)
Gtk.main()
PY
}

newest_id() {
    # $1 = kind ("image" or "files")
    "$BIN/ouclip" list --json -n 50 | python3 -c '
import json, sys
items = json.load(sys.stdin)
print(next(i["id"] for i in items if i["kind"] == sys.argv[1]))
' "$1"
}

if python3 -c "import gi" 2>/dev/null; then
    echo "==> copying text through X11"
    clipboard_owner "smoke test entry" 2 &
    OWNER_PID=$!
    sleep 1
    "$BIN/ouclip" list
    "$BIN/ouclip" list | grep -q "smoke test entry"
    kill "$OWNER_PID" 2>/dev/null || true
    wait "$OWNER_PID" 2>/dev/null || true
    OWNER_PID=""

    ID="$("$BIN/ouclip" list --json | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["id"])')"
    echo "==> copying item $ID back to the clipboard"
    "$BIN/ouclip" copy "$ID"

    echo "==> pinning / tagging"
    "$BIN/ouclip" pin "$ID"
    "$BIN/ouclip" tag "$ID" smoke
    "$BIN/ouclip" show "$ID"
    "$BIN/ouclip" status

    echo "==> image round trip"
    clipboard_image_owner &
    OWNER_PID=$!
    wait "$OWNER_PID" 2>/dev/null || true
    OWNER_PID=""
    IMAGE_ID="$(newest_id image)"
    "$BIN/ouclip" copy "$IMAGE_ID"
    python3 - <<'PY'
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk
Gtk.init([])
image = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_image()
assert image is not None, "no image on the clipboard"
assert (image.get_width(), image.get_height()) == (64, 48), image.get_size()
print("image round trip ok (64x48)")
PY
    "$BIN/ouclip" delete "$IMAGE_ID"

    echo "==> html round trip"
    "$CLIP" html "<b>Hello</b> rich text" "Hello rich text" &
    OWNER_PID=$!
    wait "$OWNER_PID" 2>/dev/null || true
    OWNER_PID=""
    HTML_ID="$(newest_id html)"
    "$BIN/ouclip" copy "$HTML_ID"
    "$CLIP" read | tee "$WORK/html.txt"
    grep -q "html: <b>Hello</b> rich text" "$WORK/html.txt"
    grep -q "text: Hello rich text" "$WORK/html.txt"
    "$BIN/ouclip" delete "$HTML_ID"

    echo "==> files round trip"
    "$CLIP" files /tmp/ouclip-smoke-a.txt /tmp/ouclip-smoke-b.txt &
    OWNER_PID=$!
    wait "$OWNER_PID" 2>/dev/null || true
    OWNER_PID=""
    FILES_ID="$(newest_id files)"
    "$BIN/ouclip" copy "$FILES_ID"
    "$CLIP" read | tee "$WORK/files.txt"
    grep -q "file: file:///tmp/ouclip-smoke-a.txt" "$WORK/files.txt"
    grep -q "file: file:///tmp/ouclip-smoke-b.txt" "$WORK/files.txt"
    "$BIN/ouclip" delete "$FILES_ID"
else
    echo "!! python3-gi not available, skipping clipboard round trip"
fi

echo "==> GUI smoke test (5s timeout)"
set +e
timeout 5 "$BIN/ouclip" popup --quick >"$WORK/gui.log" 2>&1
GUI_CODE=$?
set -e
if [ "$GUI_CODE" = 124 ]; then
    echo "GUI stayed open for 5s (ok)"
else
    echo "GUI exited with $GUI_CODE:"
    cat "$WORK/gui.log"
    exit 1
fi

echo "==> stopping daemon"
"$BIN/ouclip" stop
echo "==> SMOKE TEST PASSED"
