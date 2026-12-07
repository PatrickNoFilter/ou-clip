# OuClip

Clipboard history for **OU Desktop**, written from scratch in Rust.

OuClip runs a small background daemon that watches the system clipboard and
keeps a searchable history of everything you copy: plain text, HTML, images and
files. A popup picker (egui) lets you search the history and paste an old entry
back into the focused window. The daemon owns the X11 selection, so copied
items stay available even after the popup closes.

```
  ┌────────────┐   Unix socket    ┌──────────────┐   X11 clipboard   ┌───────────┐
  │  ouclip    │ ───────────────► │   ouclipd    │ ◄────────────────►│ desktop   │
  │  CLI / GUI │ ◄─────────────── │  history DB  │                   │ apps      │
  └────────────┘   JSON lines     └──────────────┘                   └───────────┘
                                        │
                                        ▼
                              ~/.local/share/ou-clip/history.db
```

## Features

- **History for every format**: text, HTML (with plain-text fallback), PNG
  images and copied file lists.
- **SQLite storage** with WAL, de-duplication by content hash, pinning, tags
  and bounded history (item count + total bytes).
- **Search** across text, HTML, file names and tags.
- **Popup picker** with keyboard navigation, image thumbnails, pin/delete
  context menu and OU Desktop theme sync (day/night mode and accent colour).
- **Tray icon** (StatusNotifierItem) with paste menu, clipboard history,
  clear-history and quit actions.
- **Auto paste**: picking an entry copies it and synthesizes `Ctrl+V` in the
  window that had focus (configurable, `xdotool` by default).
- **Sensitive content filter**: substrings such as `password` can keep items
  out of the history entirely.
- **Single instance daemon** with a lock file and a private runtime socket.
- **CLI** for scripting: list, search, copy, paste, show, pin, tag, delete.

## Build

Requirements: Rust 1.89+, a C toolchain (for the bundled SQLite), and the X11
development headers (`libx11-dev`; `libxkbcommon-dev` is not needed for X11).

```bash
cargo build --release
# binaries: target/release/ouclip and target/release/ouclipd

# Debian package (needs dpkg-deb)
./scripts/build-deb.sh
# -> dist/ouclip_<version>_<arch>.deb
```

## Install

```bash
# system-wide (uses sudo only for the install step, not for the build)
sudo ./install.sh

# per user, no root
./install.sh --user

# custom prefix
./install.sh --prefix /opt/ouclip
```

The installer puts `ouclip`/`ouclipd` in `PREFIX/bin`, a launcher in the
applications menu, an autostart entry for the daemon, and the icon in the
hicolor theme. Use `--no-autostart` to skip the autostart entry.

`./uninstall.sh` removes the installed files (history and configuration in
your home directory are kept).

### Inside OU Desktop

OU Desktop vendors this project at `vendor/ou-clip` and its `install.sh` builds
it with Cargo, installs `ouclip`/`ouclipd`, and autostarts the daemon at login.
The previous Qt/CopyQ-based submodule has been removed.

## Usage

```bash
ouclip                  # open the popup picker
ouclip popup --quick    # compact picker for a Super+V shortcut
ouclip list             # recent history
ouclip list -n 50 foo   # search for "foo"
ouclip list --pinned    # pinned entries only
ouclip list --tag work  # entries tagged "work"
ouclip show 12          # print the content of entry 12
ouclip add "a snippet"  # add text to the history without copying it
ouclip copy 12          # put entry 12 back on the clipboard
ouclip paste 12         # copy and paste into the focused window
ouclip pin 12           # pin (never trimmed)
ouclip tag 12 work todo # add tags
ouclip delete 12 13     # delete entries
ouclip clear --keep-pinned
ouclip status           # daemon and history status
ouclip start|stop|restart
ouclip daemon           # run the daemon in the foreground
```

`ouclip list --json`, `ouclip status --json` and the other commands accept
`--json` for scripts. The daemon is started automatically when a command needs
it.

### Keyboard shortcuts in the popup

| Key | Action |
| --- | --- |
| type | filter the history |
| `↑` / `↓` | move the selection |
| `Enter` | paste the selected entry |
| `Shift+Enter` | copy only (no paste) |
| `Delete` | delete the selected entry |
| `Ctrl+P` | pin / unpin |
| right click | context menu (paste, copy, pin, delete) |
| `Esc` | close |

Register the shortcuts in your desktop settings, for example:

- `Super+V` → `ouclip popup --quick`
- `Super+Shift+V` → `ouclip popup`
- `Ctrl+Alt+V` → `ouclip popup --quick`

## Configuration

First run writes `~/.config/ou-clip/config.toml` with all values at their
defaults. It looks like this (add sensitive patterns yourself; the list starts
empty):

```toml
[history]
max_items = 500
max_total_bytes = 52428800   # 50 MB
max_item_bytes = 10485760   # 10 MB
# Case-insensitive substrings; matching items are never stored.
sensitive_patterns = []     # e.g. ["password", "-----BEGIN PRIVATE KEY-----"]

[daemon]
poll_interval_ms = 500

[paste]
auto_paste = true
paste_command = "xdotool key --clearmodifiers ctrl+v"
delay_ms = 200

[ui]
theme = "auto"              # auto | light | dark
respect_ou_desktop = true   # read day/night mode + accent from OU Desktop
popup_width = 560.0
popup_height = 520.0
popup_at_cursor = true
quick_limit = 10
```

`theme = "auto"` follows `~/.config/ou-desktop/config.json`: its `mode`
(`day`, `night`, `schedule`), `night_start`/`night_end` times and `accent`
colour. Everything still works without OU Desktop.

Data lives in `~/.local/share/ou-clip/` (the SQLite database). The daemon
socket is in `$XDG_RUNTIME_DIR/ou-clip/` with owner-only permissions.

## Security notes

- The daemon socket is mode `0600` and lives in your private runtime dir.
- History is stored unencrypted in your home directory, like most clipboard
  managers. Use `sensitive_patterns` (or clear the history) for secrets.
- OuClip never runs clipboard content; the paste command is a fixed,
  user-configured shell command.

## Project layout

```
src/
  bin/ouclip.rs     CLI / popup entry point
  bin/ouclipd.rs    daemon entry point
  cli.rs            clap commands
  clipboard.rs      X11 clipboard read/write
  config.rs         config + XDG paths
  daemon.rs         watcher, IPC server, history capture
  gui.rs            egui popup picker
  ipc.rs            newline-delimited JSON protocol over a Unix socket
  model.rs          item/payload model
  store.rs          SQLite history
  theme.rs          OU Desktop theme integration
  util.rs           previews, hashing, sizes, time
```

## License

MIT. See [LICENSE](LICENSE).
