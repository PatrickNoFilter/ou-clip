//! Access to the system clipboard.
//!
//! Only the daemon uses this module. On X11 the process that sets the
//! clipboard also has to keep serving the selection, which is why copying is
//! routed through the long-lived daemon instead of the short-lived CLI.

use crate::model::{Item, ItemKind, Payload};
use crate::util;
use anyhow::{bail, Result};
use clipboard_rs::common::RustImage;
use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext, ContentFormat, RustImageData};

/// clipboard-rs returns `Box<dyn Error + Send + Sync>`, which anyhow cannot
/// convert directly. Turn it into an owned message instead.
pub fn clipboard_result<T>(result: clipboard_rs::Result<T>) -> Result<T> {
    result.map_err(|error| anyhow::anyhow!("clipboard: {error}"))
}

/// Read every representation the current clipboard offers.
pub fn read_payload(ctx: &ClipboardContext) -> Payload {
    let mut payload = Payload::default();

    if ctx.has(ContentFormat::Files) {
        if let Ok(files) = ctx.get_files() {
            payload.files = files.into_iter().filter(|f| !f.is_empty()).collect();
        }
    }

    if ctx.has(ContentFormat::Image) {
        if let Ok(image) = ctx.get_image() {
            let (width, height) = image.get_size();
            if let Ok(png) = image.to_png() {
                payload.image_png = Some(png.get_bytes().to_vec());
                payload.image_width = width;
                payload.image_height = height;
            }
        }
    }

    if ctx.has(ContentFormat::Html) {
        if let Ok(html) = ctx.get_html() {
            if !html.trim().is_empty() {
                payload.html = Some(html);
            }
        }
    }

    if let Ok(text) = ctx.get_text() {
        if !text.is_empty() {
            payload.text = Some(text);
        }
    }

    payload
}

/// Put an item back on the clipboard, offering the richest representation
/// that applications can consume.
pub fn write_item(ctx: &ClipboardContext, item: &Item) -> Result<()> {
    let payload = &item.payload;

    // Restore the representation the item was captured as. File copies often
    // also carry a plain-text list of paths, and screenshots sometimes carry a
    // text fallback, so the payload kind decides - not the presence of text.
    match item.kind {
        ItemKind::Files if !payload.files.is_empty() => {
            clipboard_result(ctx.set_files(payload.files.clone()))?;
            return Ok(());
        }
        ItemKind::Image if payload.image_png.is_some() => {
            let image = clipboard_result(RustImageData::from_bytes(
                payload.image_png.as_deref().expect("checked above"),
            ))?;
            clipboard_result(ctx.set_image(image))?;
            return Ok(());
        }
        ItemKind::Html if payload.html.is_some() => {
            let html = payload.html.as_deref().expect("checked above");
            let text = payload
                .text
                .clone()
                .unwrap_or_else(|| util::html_to_text(html));
            clipboard_result(ctx.set(vec![
                ClipboardContent::Html(html.to_string()),
                ClipboardContent::Text(text),
            ]))?;
            return Ok(());
        }
        ItemKind::Text if payload.text.as_ref().is_some_and(|text| !text.is_empty()) => {
            clipboard_result(ctx.set_text(payload.text.clone().expect("checked above")))?;
            return Ok(());
        }
        _ => {}
    }

    // Fallback for inconsistent items (for example an old database row).
    if let Some(text) = &payload.text {
        if !text.is_empty() {
            clipboard_result(ctx.set_text(text.clone()))?;
            return Ok(());
        }
    }
    if let Some(html) = &payload.html {
        clipboard_result(ctx.set(vec![
            ClipboardContent::Html(html.clone()),
            ClipboardContent::Text(util::html_to_text(html)),
        ]))?;
        return Ok(());
    }
    if let Some(png) = &payload.image_png {
        let image = clipboard_result(RustImageData::from_bytes(png))?;
        clipboard_result(ctx.set_image(image))?;
        return Ok(());
    }
    if !payload.files.is_empty() {
        clipboard_result(ctx.set_files(payload.files.clone()))?;
        return Ok(());
    }

    bail!("item has no restorable content")
}
