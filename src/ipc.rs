//! Newline-delimited JSON protocol over a Unix socket.
//!
//! The daemon listens on `$XDG_RUNTIME_DIR/ou-clip/daemon.sock`. Clients send
//! one [`Request`] per line and receive one [`Response`] per line, so a single
//! connection can be reused (the GUI does this).

use crate::config;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

fn default_limit() -> usize {
    20
}

/// Requests understood by the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    List {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default)]
        offset: usize,
    },
    Get {
        id: i64,
    },
    GetImage {
        id: i64,
    },
    /// Insert text into the history without touching the clipboard.
    /// Useful for scripts and for seeding snippets.
    Add {
        text: String,
    },
    Copy {
        id: i64,
        #[serde(default)]
        paste: bool,
    },
    Delete {
        ids: Vec<i64>,
    },
    Clear {
        #[serde(default)]
        keep_pinned: bool,
    },
    Pin {
        id: i64,
        pinned: bool,
    },
    Tag {
        id: i64,
        tags: Vec<String>,
        #[serde(default)]
        remove: bool,
    },
    Stop,
}

impl Request {
    pub fn list(
        query: Option<String>,
        tag: Option<String>,
        pinned: Option<bool>,
        limit: usize,
    ) -> Self {
        Request::List {
            query,
            tag,
            pinned,
            limit,
            offset: 0,
        }
    }
}

/// Generic reply. `data` is request specific JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok<T: Serialize>(data: T) -> Self {
        match serde_json::to_value(data) {
            Ok(value) => Self {
                ok: true,
                data: Some(value),
                error: None,
            },
            Err(error) => Self::err(format!("serializing response: {error}")),
        }
    }

    pub fn empty() -> Self {
        Self {
            ok: true,
            data: None,
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

pub fn socket_path() -> PathBuf {
    config::socket_path()
}

/// A connected client. Keeps the socket open so the GUI can poll cheaply.
pub struct Client {
    reader: BufReader<UnixStream>,
}

impl Client {
    pub fn connect() -> Result<Self> {
        Self::connect_to(&socket_path())
    }

    pub fn connect_to(path: &std::path::Path) -> Result<Self> {
        let stream = UnixStream::connect(path)
            .with_context(|| format!("connecting to ouclip daemon at {}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            reader: BufReader::new(stream),
        })
    }

    pub fn request(&mut self, request: &Request) -> Result<Value> {
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        self.reader.get_mut().write_all(&line)?;
        self.reader.get_mut().flush()?;

        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            bail!("daemon closed the connection");
        }
        let response: Response = serde_json::from_str(reply.trim())
            .with_context(|| format!("invalid daemon reply: {}", reply.trim()))?;
        if response.ok {
            Ok(response.data.unwrap_or(Value::Null))
        } else {
            bail!(response
                .error
                .unwrap_or_else(|| "unknown daemon error".into()))
        }
    }
}

/// One-shot request helper.
pub fn request(request: &Request) -> Result<Value> {
    Client::connect()?.request(request)
}

/// Is a daemon listening? Never auto-starts one.
pub fn daemon_running() -> bool {
    match Client::connect() {
        Ok(mut client) => client.request(&Request::Ping).is_ok(),
        Err(_) => false,
    }
}

/// Path of the `ouclipd` binary: next to this executable first, then PATH.
pub fn daemon_binary() -> Option<PathBuf> {
    if let Some(arg0) = std::env::args_os().next() {
        let exe = PathBuf::from(arg0);
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("ouclipd");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("ouclipd"))
            .find(|candidate| candidate.is_file())
    })
}

/// Start `ouclipd` detached and wait until it accepts requests.
pub fn spawn_daemon() -> Result<u32> {
    let binary = daemon_binary().context("ouclipd not found (is ouclip installed?)")?;
    let mut command = Command::new(&binary);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                // New session: survive the terminal that started us.
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let child = command
        .spawn()
        .with_context(|| format!("starting {}", binary.display()))?;
    let pid = child.id();

    // Wait for the socket to come up (max ~3 s).
    for _ in 0..60 {
        if daemon_running() {
            return Ok(pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("ouclipd did not start within 3 seconds")
}

/// Make sure a daemon is reachable, starting one if needed.
pub fn ensure_daemon() -> Result<()> {
    if daemon_running() {
        return Ok(());
    }
    spawn_daemon()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_roundtrip() {
        let request = Request::List {
            query: Some("foo".into()),
            tag: None,
            pinned: Some(true),
            limit: 5,
            offset: 2,
        };
        let text = serde_json::to_string(&request).unwrap();
        assert!(text.contains("\"cmd\":\"list\""));
        let parsed: Request = serde_json::from_str(&text).unwrap();
        assert!(matches!(parsed, Request::List { limit: 5, .. }));
    }

    #[test]
    fn list_defaults_apply() {
        let parsed: Request = serde_json::from_str(r#"{"cmd":"list"}"#).unwrap();
        match parsed {
            Request::List {
                limit,
                offset,
                query,
                ..
            } => {
                assert_eq!(limit, 20);
                assert_eq!(offset, 0);
                assert!(query.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn responses_carry_data_or_errors() {
        let ok = Response::ok(json!({"id": 3}));
        assert!(ok.ok);
        assert_eq!(ok.data.unwrap()["id"], 3);
        let err = Response::err("nope");
        assert!(!err.ok);
        assert_eq!(err.error.as_deref(), Some("nope"));
    }

    #[test]
    fn copy_defaults_to_no_paste() {
        let parsed: Request = serde_json::from_str(r#"{"cmd":"copy","id":7}"#).unwrap();
        assert!(matches!(
            parsed,
            Request::Copy {
                id: 7,
                paste: false
            }
        ));
    }

    #[test]
    fn client_talks_to_a_unix_socket() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: Request = serde_json::from_str(line.trim()).unwrap();
            assert!(matches!(request, Request::Ping));
            let mut reply = serde_json::to_string(&Response::ok("pong")).unwrap();
            reply.push('\n');
            reader.get_mut().write_all(reply.as_bytes()).unwrap();
        });

        let mut client = Client::connect_to(&path).unwrap();
        assert_eq!(client.request(&Request::Ping).unwrap(), json!("pong"));
        server.join().unwrap();
    }
}
