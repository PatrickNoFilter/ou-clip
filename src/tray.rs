//! StatusNotifierItem (system tray) icon for the daemon.
//!
//! OU Desktop's panel implements the KDE/freedesktop StatusNotifier host, so a
//! D-Bus based tray works without any GTK/AppIndicator dependency. The menu
//! talks to the daemon over its own IPC socket, which keeps the tray free of
//! shared mutable state.

use crate::ipc::{self, Request};
use anyhow::Result;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem, SubMenu};
use ksni::{Icon, ToolTip, Tray};
use std::process::{Command, Stdio};

pub struct OuClipTray;

impl Tray for OuClipTray {
    fn id(&self) -> String {
        "org.ouclip.OuClip".into()
    }

    fn title(&self) -> String {
        "OuClip".into()
    }

    fn icon_name(&self) -> String {
        // Symbolic variant: white on transparent, like the other panel icons.
        "ouclip-symbolic".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![clipboard_icon()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: "ouclip".into(),
            title: "OuClip".into(),
            description: "Clipboard history for OU Desktop".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        spawn_popup(true);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        use ksni::menu::MenuItem::Separator;
        vec![
            StandardItem {
                label: "Paste menu".into(),
                activate: Box::new(|_| spawn_popup(true)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Clipboard history".into(),
                activate: Box::new(|_| spawn_popup(false)),
                ..Default::default()
            }
            .into(),
            Separator,
            SubMenu {
                label: "Clear history".into(),
                submenu: vec![
                    StandardItem {
                        label: "Keep pinned items".into(),
                        activate: Box::new(|_| clear_history(true)),
                        ..Default::default()
                    }
                    .into(),
                    StandardItem {
                        label: "Delete everything".into(),
                        activate: Box::new(|_| clear_history(false)),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            Separator,
            StandardItem {
                label: "Quit OuClip".into(),
                activate: Box::new(|_| {
                    in_background(|| {
                        if let Err(error) = ipc::request(&Request::Stop) {
                            log::warn!("stopping from the tray: {error:#}");
                        }
                    })
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Register the tray icon. The returned handle keeps the service alive and
/// must live as long as the daemon.
pub fn spawn() -> Result<Handle<OuClipTray>> {
    // The panel may not have exported the watcher yet when we autostart.
    let handle = OuClipTray
        .assume_sni_available(true)
        .spawn()
        .map_err(|error| anyhow::anyhow!("cannot register tray icon: {error}"))?;
    log::info!("tray icon registered");
    Ok(handle)
}

/// Open the picker window. `quick` shows the compact paste menu.
fn spawn_popup(quick: bool) {
    let program = popup_binary();
    let mut command = Command::new(&program);
    command.arg("popup");
    if quick {
        command.arg("--quick");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            log::debug!("opened popup from tray");
            // Reap the child when the popup closes; otherwise it stays a
            // zombie for as long as the daemon lives.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => log::warn!("cannot open popup from tray: {error}"),
    }
}

/// `ouclip` next to the running `ouclipd`, falling back to `PATH`.
fn popup_binary() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("ouclip");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    std::path::PathBuf::from("ouclip")
}

fn clear_history(keep_pinned: bool) {
    in_background(move || {
        if let Err(error) = ipc::request(&Request::Clear { keep_pinned }) {
            log::warn!("clearing history from the tray: {error:#}");
        }
    });
}

fn in_background(action: impl FnOnce() + Send + 'static) {
    std::thread::spawn(action);
}

/// A small monochrome clipboard icon (32x32, ARGB32): white shapes on a
/// transparent background, matching the symbolic icons in the OU panel.
fn clipboard_icon() -> Icon {
    const SIZE: i32 = 32;
    let mut data = vec![0u8; (SIZE * SIZE * 4) as usize];

    let white = [255, 255, 255, 255];
    let soft = [215, 255, 255, 255];
    let clear = [0, 0, 0, 0];

    // Clipboard outline: a white rounded body with the inside erased.
    fill_round_rect(&mut data, SIZE, Rect::new(8, 3, 24, 29), 5, white);
    fill_round_rect(&mut data, SIZE, Rect::new(11, 7, 21, 26), 2, clear);
    // Clip at the top.
    fill_round_rect(&mut data, SIZE, Rect::new(12, 1, 20, 7), 3, white);
    fill_round_rect(&mut data, SIZE, Rect::new(14, 3, 18, 5), 1, clear);
    // Content lines.
    fill_rect(&mut data, SIZE, Rect::new(13, 11, 19, 13), soft);
    fill_rect(&mut data, SIZE, Rect::new(13, 15, 19, 17), soft);
    fill_rect(&mut data, SIZE, Rect::new(13, 19, 17, 21), soft);

    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}

fn put(data: &mut [u8], width: i32, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= width {
        return;
    }
    let index = ((y * width + x) * 4) as usize;
    if index + 4 <= data.len() {
        data[index..index + 4].copy_from_slice(&color);
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Rect {
    fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
}

fn fill_rect(data: &mut [u8], width: i32, rect: Rect, color: [u8; 4]) {
    for y in rect.y0..rect.y1 {
        for x in rect.x0..rect.x1 {
            put(data, width, x, y, color);
        }
    }
}

fn fill_round_rect(data: &mut [u8], width: i32, rect: Rect, radius: i32, color: [u8; 4]) {
    let Rect { x0, y0, x1, y1 } = rect;
    for y in y0..y1 {
        for x in x0..x1 {
            // Distance to the nearest corner circle centre.
            let cx = if x < x0 + radius {
                x0 + radius
            } else if x >= x1 - radius {
                x1 - radius - 1
            } else {
                x
            };
            let cy = if y < y0 + radius {
                y0 + radius
            } else if y >= y1 - radius {
                y1 - radius - 1
            } else {
                y
            };
            let dx = (x - cx) as f32;
            let dy = (y - cy) as f32;
            let in_cross =
                (x >= x0 + radius && x < x1 - radius) || (y >= y0 + radius && y < y1 - radius);
            if in_cross || dx * dx + dy * dy <= (radius * radius) as f32 {
                put(data, width, x, y, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_the_right_shape() {
        let icon = clipboard_icon();
        assert_eq!(icon.width, 32);
        assert_eq!(icon.height, 32);
        assert_eq!(icon.data.len(), 32 * 32 * 4);
        // Some pixels are opaque, some are transparent.
        assert!(icon.data.chunks(4).any(|px| px[0] == 255));
        assert!(icon.data.chunks(4).any(|px| px[0] == 0));
        // Monochrome white: no coloured pixels.
        for px in icon.data.chunks(4) {
            if px[0] > 0 {
                assert_eq!(&px[1..4], &[255, 255, 255], "icon must be white");
            }
        }
    }
}
