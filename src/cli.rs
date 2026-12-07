//! `ouclip` command line client.

use crate::config;
use crate::ipc::{self, Request};
use crate::model::ItemDetail;
use crate::util::{format_ago, human_size, now_secs, truncate_chars};
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use serde_json::Value;

#[derive(Debug, Parser)]
#[command(
    name = "ouclip",
    version,
    about = "Clipboard history for OU Desktop",
    long_about = "Clipboard history for OU Desktop.\n\n\
        With no command, the popup picker opens. The daemon (ouclipd) is started \
        automatically when a command needs it."
)]
pub struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Option<Sub>,
}

#[derive(Debug, Subcommand)]
pub enum Sub {
    /// List the clipboard history.
    List {
        /// Search text (all words must match as one phrase).
        query: Vec<String>,
        /// Maximum number of entries.
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Only pinned entries.
        #[arg(long)]
        pinned: bool,
        /// Only entries with this tag.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Put an item back on the clipboard.
    Copy {
        id: i64,
        /// Also synthesize the paste key in the focused window.
        #[arg(long)]
        paste: bool,
    },
    /// Copy an item and paste it into the focused window.
    Paste { id: i64 },
    /// Print an item's content.
    Show { id: i64 },
    /// Add text to the history without copying it.
    Add { text: Vec<String> },
    /// Delete items by id.
    Delete { ids: Vec<i64> },
    /// Delete the whole history.
    Clear {
        /// Keep pinned entries.
        #[arg(long)]
        keep_pinned: bool,
    },
    /// Pin or unpin an item.
    Pin {
        id: i64,
        #[arg(long)]
        unpin: bool,
    },
    /// Add (or remove) tags on an item.
    Tag {
        id: i64,
        tags: Vec<String>,
        #[arg(long)]
        remove: bool,
    },
    /// Open the popup picker.
    Popup {
        /// Compact picker with only the most recent entries.
        #[arg(long)]
        quick: bool,
    },
    /// Start the daemon in the background.
    Start,
    /// Stop the daemon.
    Stop,
    /// Restart the daemon.
    Restart,
    /// Show daemon status.
    Status,
    /// Run the daemon in the foreground.
    Daemon,
    /// Show the configuration file.
    Config,
    /// Check the daemon and print the socket path.
    Ping,
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Sub::Popup { quick: false }) {
        Sub::Popup { quick } => {
            ipc::ensure_daemon()?;
            crate::gui::run(quick)
        }
        Sub::Daemon => crate::daemon::run(),
        Sub::Start => start(),
        Sub::Stop => stop(),
        Sub::Restart => {
            if ipc::daemon_running() {
                stop()?;
                for _ in 0..60 {
                    if !ipc::daemon_running() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            start()
        }
        Sub::Status => status(cli.json),
        Sub::Ping => {
            if ipc::daemon_running() {
                println!("ouclipd is running at {}", ipc::socket_path().display());
            } else {
                println!("ouclipd is not running");
            }
            Ok(())
        }
        Sub::Config => {
            let path = config::config_path();
            println!("{}", path.display());
            if path.exists() {
                println!("{}", std::fs::read_to_string(&path)?);
            } else {
                print!("{}", toml::to_string_pretty(&config::Config::default())?);
            }
            Ok(())
        }
        Sub::List {
            query,
            limit,
            pinned,
            tag,
        } => {
            ipc::ensure_daemon()?;
            let query = {
                let joined = query.join(" ");
                if joined.trim().is_empty() {
                    None
                } else {
                    Some(joined)
                }
            };
            let value = ipc::request(&Request::List {
                query,
                tag,
                pinned: pinned.then_some(true),
                limit,
                offset: 0,
            })?;
            if cli.json {
                print_json(&value);
            } else {
                print_list(&value);
            }
            Ok(())
        }
        Sub::Copy { id, paste } => {
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Copy { id, paste })?;
            if cli.json {
                print_json(&value);
            } else if value["pasted"].as_bool().unwrap_or(false) {
                println!("Pasted item {id}");
            } else {
                println!("Copied item {id} to the clipboard");
            }
            Ok(())
        }
        Sub::Paste { id } => {
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Copy { id, paste: true })?;
            if cli.json {
                print_json(&value);
            } else {
                println!("Pasted item {id}");
            }
            Ok(())
        }
        Sub::Show { id } => {
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Get { id })?;
            if cli.json {
                print_json(&value);
            } else {
                let detail: ItemDetail = serde_json::from_value(value)?;
                print_detail(&detail);
            }
            Ok(())
        }
        Sub::Add { text } => {
            let text = text.join(" ");
            if text.trim().is_empty() {
                bail!("nothing to add");
            }
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Add { text })?;
            if cli.json {
                print_json(&value);
            } else {
                println!("Added item {}", value["id"]);
            }
            Ok(())
        }
        Sub::Delete { ids } => {
            if ids.is_empty() {
                bail!("give at least one item id");
            }
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Delete { ids })?;
            if cli.json {
                print_json(&value);
            } else {
                println!("Deleted {} item(s)", value["deleted"].as_u64().unwrap_or(0));
            }
            Ok(())
        }
        Sub::Clear { keep_pinned } => {
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Clear { keep_pinned })?;
            if cli.json {
                print_json(&value);
            } else {
                println!("Deleted {} item(s)", value["deleted"].as_u64().unwrap_or(0));
            }
            Ok(())
        }
        Sub::Pin { id, unpin } => {
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Pin { id, pinned: !unpin })?;
            if cli.json {
                print_json(&value);
            } else if unpin {
                println!("Unpinned item {id}");
            } else {
                println!("Pinned item {id}");
            }
            Ok(())
        }
        Sub::Tag { id, tags, remove } => {
            if tags.is_empty() {
                bail!("give at least one tag");
            }
            ipc::ensure_daemon()?;
            let value = ipc::request(&Request::Tag { id, tags, remove })?;
            if cli.json {
                print_json(&value);
            } else {
                let tags = value["tags"].as_array().cloned().unwrap_or_default();
                let tags: Vec<String> = tags
                    .iter()
                    .filter_map(|tag| tag.as_str().map(str::to_string))
                    .collect();
                println!(
                    "Tags on item {id}: {}",
                    if tags.is_empty() {
                        "-".into()
                    } else {
                        tags.join(", ")
                    }
                );
            }
            Ok(())
        }
    }
}

fn start() -> Result<()> {
    if ipc::daemon_running() {
        println!("ouclipd is already running");
        return Ok(());
    }
    let pid = ipc::spawn_daemon()?;
    println!("ouclipd started (pid {pid})");
    Ok(())
}

fn stop() -> Result<()> {
    if !ipc::daemon_running() {
        println!("ouclipd is not running");
        return Ok(());
    }
    ipc::request(&Request::Stop)?;
    println!("ouclipd stopped");
    Ok(())
}

fn status(json: bool) -> Result<()> {
    if !ipc::daemon_running() {
        if json {
            print_json(&serde_json::json!({ "running": false }));
        } else {
            println!("ouclipd is not running");
        }
        return Ok(());
    }
    let value = ipc::request(&Request::Status)?;
    if json {
        print_json(&value);
        return Ok(());
    }
    println!(
        "ouclipd {} (pid {})",
        value["version"].as_str().unwrap_or("?"),
        value["pid"]
    );
    println!("  uptime : {}s", value["uptime_secs"].as_u64().unwrap_or(0));
    println!(
        "  items  : {} ({} pinned, {} tags, {})",
        value["items"].as_i64().unwrap_or(0),
        value["pinned"].as_i64().unwrap_or(0),
        value["tags"].as_i64().unwrap_or(0),
        human_size(value["bytes"].as_u64().unwrap_or(0)),
    );
    println!(
        "  socket : {}",
        value["socket_path"].as_str().unwrap_or("?")
    );
    println!("  db     : {}", value["db_path"].as_str().unwrap_or("?"));
    println!(
        "  config : {}",
        value["config_path"].as_str().unwrap_or("?")
    );
    Ok(())
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(_) => println!("{value}"),
    }
}

fn print_list(value: &Value) {
    let items = value.as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("(no clipboard history)");
        return;
    }
    let now = now_secs();
    println!(
        "{:>5}  {:<1}  {:<4}  {:<14}  PREVIEW",
        "ID", "P", "AGE", "TAGS"
    );
    for item in items {
        let id = item["id"].as_i64().unwrap_or(0);
        let pinned = if item["pinned"].as_bool().unwrap_or(false) {
            "*"
        } else {
            " "
        };
        let age = format_ago(item["updated_at"].as_i64().unwrap_or(0), now);
        let tags = item["tags"]
            .as_array()
            .map(|tags| {
                tags.iter()
                    .filter_map(|tag| tag.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let preview = item["preview"].as_str().unwrap_or("");
        println!(
            "{id:>5}  {pinned:<1}  {age:<4}  {:<14}  {}",
            truncate_chars(&tags, 14),
            truncate_chars(preview, 100)
        );
    }
}

fn print_detail(detail: &ItemDetail) {
    println!(
        "#{} {} · {} · {}",
        detail.summary.id,
        detail.summary.kind.label(),
        human_size(detail.summary.byte_size.max(0) as u64),
        format_ago(detail.summary.updated_at, now_secs())
    );
    if !detail.summary.tags.is_empty() {
        println!("tags: {}", detail.summary.tags.join(", "));
    }
    if !detail.files.is_empty() {
        for file in &detail.files {
            println!("{file}");
        }
    }
    if let Some(text) = &detail.text {
        println!("{text}");
    } else if let Some(html) = &detail.html {
        println!("{}", crate::util::html_to_text(html));
    } else if detail.summary.has_image {
        println!(
            "[image {}×{}]",
            detail.summary.image_width, detail.summary.image_height
        );
    }
}
