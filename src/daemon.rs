//! The clipboard daemon: owns the history, watches the clipboard, serves IPC.

use crate::clipboard;
use crate::config::{self, Config, PasteConfig};
use crate::ipc::{self, Request, Response};
use crate::model::{Item, ItemDetail, ListFilter, NewItem, Payload};
use crate::store::{AddOutcome, Store};
use anyhow::{Context, Result};
use base64::Engine;
use clipboard_rs::{
    ClipboardContext, ClipboardHandler, ClipboardWatcher, ClipboardWatcherContext, WatcherShutdown,
};
use fs2::FileExt;
use serde::Serialize;
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Recover from a poisoned mutex: a panicking request must not kill the daemon.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct DaemonState {
    config: Config,
    store: Mutex<Store>,
    /// Kept alive for the whole daemon: on X11 this connection serves the
    /// selection after we copy an item back.
    writer: Mutex<ClipboardContext>,
    /// Content we put on the clipboard ourselves, so the watcher does not
    /// store it again.
    own_write: Mutex<Option<(String, Instant)>>,
    shutdown: Mutex<Option<WatcherShutdown>>,
    started: Instant,
    socket_path: PathBuf,
    db_path: PathBuf,
}

struct WatchHandler {
    state: Arc<DaemonState>,
    reader: ClipboardContext,
}

impl ClipboardHandler for WatchHandler {
    fn on_clipboard_change(&mut self) {
        if let Err(error) = self.capture() {
            log::warn!("capturing clipboard: {error:#}");
        }
    }
}

impl WatchHandler {
    fn capture(&mut self) -> Result<()> {
        let payload = clipboard::read_payload(&self.reader);
        let Some(new_item) = NewItem::from_payload(payload) else {
            return Ok(());
        };

        {
            let mut own = lock(&self.state.own_write);
            if let Some((hash, at)) = own.as_ref() {
                if *hash == new_item.hash && at.elapsed() < Duration::from_secs(3) {
                    log::debug!("ignoring our own clipboard write");
                    return Ok(());
                }
            }
            *own = None;
        }

        if is_sensitive(
            &new_item.payload,
            &self.state.config.history.sensitive_patterns,
        ) {
            log::info!("ignoring sensitive clipboard item");
            return Ok(());
        }

        let store = lock(&self.state.store);
        match store.add(&new_item, &self.state.config.history)? {
            AddOutcome::Added(id) => log::debug!("stored item {id} ({})", new_item.kind.as_str()),
            AddOutcome::Duplicate(id) => log::debug!("bumped duplicate item {id}"),
            AddOutcome::Ignored(reason) => log::debug!("ignored clipboard item: {reason}"),
        }
        Ok(())
    }
}

fn is_sensitive(payload: &Payload, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let patterns: Vec<String> = patterns.iter().map(|p| p.to_lowercase()).collect();
    let haystacks = payload
        .text
        .as_deref()
        .into_iter()
        .chain(payload.html.as_deref())
        .chain(payload.files.iter().map(String::as_str));
    for haystack in haystacks {
        let lower = haystack.to_lowercase();
        if patterns.iter().any(|pattern| lower.contains(pattern)) {
            return true;
        }
    }
    false
}

#[derive(Serialize)]
struct StatusData {
    pid: u32,
    version: &'static str,
    uptime_secs: u64,
    items: i64,
    pinned: i64,
    tags: i64,
    bytes: i64,
    db_path: String,
    socket_path: String,
    config_path: String,
    clipboard_available: bool,
}

fn dispatch(state: &Arc<DaemonState>, request: Request) -> Response {
    match request {
        Request::Ping => Response::ok("pong"),
        Request::Status => {
            let stats = match lock(&state.store).stats() {
                Ok(stats) => stats,
                Err(error) => return Response::err(format!("{error:#}")),
            };
            let data = StatusData {
                pid: std::process::id(),
                version: crate::VERSION,
                uptime_secs: state.started.elapsed().as_secs(),
                items: stats.items,
                pinned: stats.pinned,
                tags: stats.tags,
                bytes: stats.bytes,
                db_path: state.db_path.display().to_string(),
                socket_path: state.socket_path.display().to_string(),
                config_path: config::config_path().display().to_string(),
                clipboard_available: true,
            };
            Response::ok(data)
        }
        Request::List {
            query,
            tag,
            pinned,
            limit,
            offset,
        } => {
            let filter = ListFilter {
                query,
                tag,
                pinned,
                limit,
                offset,
            };
            match lock(&state.store).list(&filter) {
                Ok(items) => Response::ok(items),
                Err(error) => Response::err(format!("{error:#}")),
            }
        }
        Request::Get { id } => match lock(&state.store).get(id) {
            Ok(Some(item)) => Response::ok(ItemDetail::from_item(&item)),
            Ok(None) => Response::err(format!("item {id} not found")),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Request::GetImage { id } => match lock(&state.store).get_image(id) {
            Ok(Some(bytes)) => {
                Response::ok(base64::engine::general_purpose::STANDARD.encode(bytes))
            }
            Ok(None) => Response::err(format!("item {id} has no image")),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Request::Add { text } => {
            let Some(new_item) = NewItem::from_payload(Payload {
                text: Some(text),
                ..Default::default()
            }) else {
                return Response::err("nothing to add");
            };
            if is_sensitive(&new_item.payload, &state.config.history.sensitive_patterns) {
                return Response::err("content matches sensitive_patterns");
            }
            match lock(&state.store).add(&new_item, &state.config.history) {
                Ok(AddOutcome::Added(id)) => Response::ok(json!({ "id": id, "added": true })),
                Ok(AddOutcome::Duplicate(id)) => {
                    Response::ok(json!({ "id": id, "added": false, "duplicate": true }))
                }
                Ok(AddOutcome::Ignored(reason)) => Response::err(reason),
                Err(error) => Response::err(format!("{error:#}")),
            }
        }
        Request::Copy { id, paste } => {
            let item: Item = match lock(&state.store).get(id) {
                Ok(Some(item)) => item,
                Ok(None) => return Response::err(format!("item {id} not found")),
                Err(error) => return Response::err(format!("{error:#}")),
            };
            {
                let writer = lock(&state.writer);
                if let Err(error) = clipboard::write_item(&writer, &item) {
                    return Response::err(format!("{error:#}"));
                }
            }
            *lock(&state.own_write) = Some((item.payload.hash(), Instant::now()));
            let paste = paste && state.config.paste.auto_paste;
            if paste {
                spawn_paste(&state.config.paste);
            }
            Response::ok(json!({ "id": id, "kind": item.kind, "pasted": paste }))
        }
        Request::Delete { ids } => match lock(&state.store).delete(&ids) {
            Ok(deleted) => Response::ok(json!({ "deleted": deleted })),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Request::Clear { keep_pinned } => match lock(&state.store).clear(keep_pinned) {
            Ok(deleted) => Response::ok(json!({ "deleted": deleted })),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Request::Pin { id, pinned } => match lock(&state.store).set_pinned(id, pinned) {
            Ok(true) => Response::ok(json!({ "id": id, "pinned": pinned })),
            Ok(false) => Response::err(format!("item {id} not found")),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Request::Tag { id, tags, remove } => {
            let store = lock(&state.store);
            let result = if remove {
                store.remove_tags(id, &tags)
            } else {
                store.add_tags(id, &tags)
            };
            match result {
                Ok(tags) => Response::ok(json!({ "id": id, "tags": tags })),
                Err(error) => Response::err(format!("{error:#}")),
            }
        }
        Request::Stop => {
            if let Some(shutdown) = lock(&state.shutdown).take() {
                drop(shutdown);
            }
            Response::ok(json!({ "stopping": true }))
        }
    }
}

/// Run the configured paste command after the popup had time to hide.
fn spawn_paste(config: &PasteConfig) {
    let command = config.paste_command.clone();
    let delay = config.delay_ms;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(delay));
        match Command::new("sh").arg("-c").arg(&command).status() {
            Ok(status) if status.success() => log::debug!("paste command succeeded"),
            Ok(status) => log::warn!("paste command exited with {status}"),
            Err(error) => log::warn!("cannot run paste command: {error}"),
        }
    });
}

fn serve_connection(state: Arc<DaemonState>, stream: UnixStream) {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                log::debug!("client read error: {error}");
                break;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Request>(trimmed) {
            Ok(request) => dispatch(&state, request),
            Err(error) => Response::err(format!("invalid request: {error}")),
        };
        let mut reply = match serde_json::to_string(&response) {
            Ok(reply) => reply,
            Err(error) => {
                log::error!("serializing response: {error}");
                break;
            }
        };
        reply.push('\n');
        if let Err(error) = reader.get_mut().write_all(reply.as_bytes()) {
            log::debug!("client write error: {error}");
            break;
        }
    }
}

struct DaemonLock {
    _file: File,
}

fn acquire_lock() -> Result<DaemonLock> {
    let path = config::lock_path();
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening lock {}", path.display()))?;
    file.try_lock_exclusive()
        .context("another ouclipd is already running")?;
    Ok(DaemonLock { _file: file })
}

fn prepare_socket(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_file(path)
            .with_context(|| format!("removing stale socket {}", path.display()))?;
    }
    Ok(())
}

/// Run the daemon in the foreground until stopped.
pub fn run() -> Result<()> {
    let config = Config::load();
    if let Err(error) = config.write_default_if_missing() {
        log::warn!("cannot write default config: {error:#}");
    }
    config::ensure_runtime_dir()?;
    config::ensure_data_dir()?;

    let _lock = acquire_lock()?;
    let socket_path = config::socket_path();
    prepare_socket(&socket_path)?;
    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("binding {}", socket_path.display()))?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));

    let db_path = config::db_path();
    let store = Store::open(&db_path)?;
    store.enforce_limits(&config.history)?;

    let writer = clipboard::clipboard_result(ClipboardContext::new())
        .context("opening the system clipboard")?;
    let reader = clipboard::clipboard_result(ClipboardContext::new())
        .context("opening the system clipboard")?;

    let state = Arc::new(DaemonState {
        shutdown: Mutex::new(None),
        config: config.clone(),
        store: Mutex::new(store),
        writer: Mutex::new(writer),
        own_write: Mutex::new(None),
        started: Instant::now(),
        socket_path: socket_path.clone(),
        db_path,
    });

    let mut watcher = clipboard::clipboard_result(ClipboardWatcherContext::new_with_interval(
        Duration::from_millis(config.daemon.poll_interval_ms),
    ))?;
    let mut handler = WatchHandler {
        state: Arc::clone(&state),
        reader,
    };
    // Pick up whatever is already on the clipboard when the daemon starts.
    if let Err(error) = handler.capture() {
        log::warn!("initial clipboard read: {error:#}");
    }
    watcher.add_handler(handler);
    *lock(&state.shutdown) = Some(watcher.get_shutdown_channel());

    // Stop cleanly on SIGTERM/SIGINT.
    let signal_shutdown = watcher.get_shutdown_channel();
    std::thread::spawn(move || {
        let mut signals = match signal_hook::iterator::Signals::new([
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGINT,
        ]) {
            Ok(signals) => signals,
            Err(error) => {
                log::warn!("cannot install signal handler: {error}");
                return;
            }
        };
        if signals.forever().next().is_some() {
            log::info!("signal received, stopping");
            drop(signal_shutdown);
        }
    });

    // IPC accept loop.
    {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let state = Arc::clone(&state);
                        std::thread::spawn(move || serve_connection(state, stream));
                    }
                    Err(error) => log::warn!("accept failed: {error}"),
                }
            }
        });
    }

    // Tray icon (StatusNotifierItem). Keep the handle alive for the lifetime
    // of the daemon; a desktop without a tray must not prevent startup.
    let _tray = if std::env::var_os("OUCLIP_NO_TRAY").is_some() {
        None
    } else {
        match crate::tray::spawn() {
            Ok(handle) => Some(handle),
            Err(error) => {
                log::warn!("tray icon unavailable: {error:#}");
                None
            }
        }
    };

    log::info!(
        "ouclipd {} listening on {} (db {})",
        crate::VERSION,
        socket_path.display(),
        state.db_path.display()
    );
    watcher.start_watch();
    let _ = fs::remove_file(&socket_path);
    log::info!("ouclipd stopped");
    Ok(())
}

/// Convenience for the CLI: summary of the daemon's status endpoint.
pub fn status() -> Result<serde_json::Value> {
    ipc::request(&Request::Status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_patterns_match_case_insensitively() {
        let payload = Payload {
            text: Some("my Super-Secret token".into()),
            ..Default::default()
        };
        assert!(is_sensitive(&payload, &["super-secret".into()]));
        assert!(is_sensitive(&payload, &["TOKEN".into()]));
        assert!(!is_sensitive(&payload, &["password".into()]));
        assert!(!is_sensitive(&payload, &[]));
    }

    #[test]
    fn sensitive_patterns_also_check_files() {
        let payload = Payload {
            files: vec!["/home/user/.ssh/id_rsa".into()],
            ..Default::default()
        };
        assert!(is_sensitive(&payload, &["id_rsa".into()]));
    }

    #[test]
    fn ago_formatting_is_used_for_status() {
        assert_eq!(crate::util::format_ago(0, 61), "1m");
    }
}
