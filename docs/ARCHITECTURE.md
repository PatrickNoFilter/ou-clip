# Architecture

OuClip is deliberately split into one long-lived daemon and short-lived
clients. The reason is X11: a process that puts data on the clipboard must stay
alive to answer selection requests from other applications. A CLI that exits
immediately would leave an empty clipboard.

```
ouclip (CLI / egui popup)
      │  JSON line request
      ▼
ouclipd ── SQLite history (~/.local/share/ou-clip/history.db)
      │
      ├── X11 clipboard reader (XFixes watcher)
      └── X11 clipboard writer (serves the selection after a copy)
```

## Daemon

`ouclipd` owns:

- the SQLite connection (one connection guarded by a mutex),
- a clipboard reader used by the watcher,
- a clipboard writer kept alive for the whole process,
- the Unix socket `$XDG_RUNTIME_DIR/ou-clip/daemon.sock` (mode 0600),
- a lock file so only one daemon runs per user.

On a clipboard change the watcher reads every available representation
(text, HTML, PNG, file list), builds a `Payload`, and inserts it into the
history. Identical content is de-duplicated by a SHA-256 hash over all
representations and moved to the top instead of being stored twice. Content
that we put on the clipboard ourselves is ignored for a short window so it
does not echo back into the history.

## Storage

SQLite in WAL mode. `items` holds one row per clipboard entry with optional
text/HTML/PNG/file-list columns; `tags` is a many-to-many table with
`ON DELETE CASCADE`. Trimming keeps the newest entries within both
`max_items` and `max_total_bytes`; pinned entries are exempt.

## IPC

Newline-delimited JSON over a Unix stream. The request enum is tagged with
`"cmd"`, for example:

```json
{"cmd":"list","query":"passwd","limit":20}
```

The reply is `{"ok":true,"data":...}` or `{"ok":false,"error":"..."}`. The
protocol lives in `src/ipc.rs` and is shared by the daemon, CLI and GUI.

## Popup

The egui popup is a pure IPC client. It never touches the clipboard, so it can
exit right after the user picks an entry. The daemon then owns the selection
and, if `paste.auto_paste` is enabled, runs the configured paste command after
a short delay so focus can return to the previous window.
