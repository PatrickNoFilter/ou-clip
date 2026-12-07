//! ouclip - clipboard history manager for OU Desktop.
//!
//! The crate is split into a small library (storage, IPC, clipboard access,
//! daemon) and two binaries:
//!
//! * `ouclipd` - the background daemon that owns the clipboard history.
//! * `ouclip`  - the command line client and the popup picker (egui).
//!
//! Only the daemon talks to the system clipboard; every other process goes
//! through the daemon's Unix socket. That keeps history consistent and avoids
//! X11 selection ownership races.

pub mod cli;
pub mod clipboard;
pub mod config;
pub mod daemon;
pub mod gui;
pub mod ipc;
pub mod model;
pub mod store;
pub mod theme;
pub mod tray;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_ID: &str = "org.ouclip.OuClip";
