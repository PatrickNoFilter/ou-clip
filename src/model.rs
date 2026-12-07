//! Clipboard item model shared by the store, daemon, CLI and GUI.

use crate::util::{self, hash_parts};
use serde::{Deserialize, Serialize};

/// The richest representation an item has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Text,
    Html,
    Image,
    Files,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Text => "text",
            ItemKind::Html => "html",
            ItemKind::Image => "image",
            ItemKind::Files => "files",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(ItemKind::Text),
            "html" => Some(ItemKind::Html),
            "image" => Some(ItemKind::Image),
            "files" => Some(ItemKind::Files),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ItemKind::Text => "Text",
            ItemKind::Html => "HTML",
            ItemKind::Image => "Image",
            ItemKind::Files => "Files",
        }
    }
}

/// Every representation captured from one clipboard change. An item can hold
/// several at once (for example HTML usually comes with a plain-text fallback).
#[derive(Debug, Clone, Default)]
pub struct Payload {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image_png: Option<Vec<u8>>,
    pub image_width: u32,
    pub image_height: u32,
    pub files: Vec<String>,
}

impl Payload {
    /// The kind used for display, preferring the richest representation.
    pub fn kind(&self) -> Option<ItemKind> {
        if !self.files.is_empty() {
            Some(ItemKind::Files)
        } else if self.image_png.is_some() {
            Some(ItemKind::Image)
        } else if self.html.is_some() {
            Some(ItemKind::Html)
        } else if self.text.as_ref().is_some_and(|t| !t.is_empty()) {
            Some(ItemKind::Text)
        } else {
            None
        }
    }

    pub fn is_empty(&self) -> bool {
        self.kind().is_none()
    }

    /// Approximate in-memory/database size of the payload.
    pub fn byte_size(&self) -> i64 {
        let mut size = 0i64;
        size += self.text.as_ref().map(|t| t.len() as i64).unwrap_or(0);
        size += self.html.as_ref().map(|t| t.len() as i64).unwrap_or(0);
        size += self.image_png.as_ref().map(|i| i.len() as i64).unwrap_or(0);
        for file in &self.files {
            size += file.len() as i64;
        }
        size
    }

    /// Content hash used for de-duplication. Boundaries are length-prefixed so
    /// different splits of the same bytes never collide.
    pub fn hash(&self) -> String {
        let mut parts: Vec<&[u8]> = Vec::new();
        parts.push(b"ouclip-v1");
        if let Some(text) = &self.text {
            parts.push(b"text");
            parts.push(text.as_bytes());
        }
        if let Some(html) = &self.html {
            parts.push(b"html");
            parts.push(html.as_bytes());
        }
        if let Some(image) = &self.image_png {
            parts.push(b"image");
            parts.push(image);
        }
        if !self.files.is_empty() {
            parts.push(b"files");
            for file in &self.files {
                parts.push(file.as_bytes());
            }
        }
        hash_parts(&parts)
    }

    /// One-line description shown in the history list.
    pub fn preview(&self) -> String {
        const MAX: usize = 160;
        match self.kind() {
            Some(ItemKind::Files) => {
                let names: Vec<String> = self
                    .files
                    .iter()
                    .take(3)
                    .map(|f| util::file_name(f))
                    .collect();
                let suffix = if self.files.len() > 3 {
                    format!(" +{} more", self.files.len() - 3)
                } else {
                    String::new()
                };
                util::truncate_chars(
                    &format!(
                        "{} file(s): {}{}",
                        self.files.len(),
                        names.join(", "),
                        suffix
                    ),
                    MAX,
                )
            }
            Some(ItemKind::Image) => format!(
                "Image {}×{} ({})",
                self.image_width,
                self.image_height,
                util::human_size(self.image_png.as_ref().map(|i| i.len() as u64).unwrap_or(0))
            ),
            Some(ItemKind::Html) => {
                let text = self
                    .text
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| util::html_to_text(self.html.as_deref().unwrap_or("")));
                if text.trim().is_empty() {
                    "HTML content".to_string()
                } else {
                    util::one_line_preview(&text, MAX)
                }
            }
            _ => util::one_line_preview(self.text.as_deref().unwrap_or(""), MAX),
        }
    }
}

/// A validated payload ready to be inserted.
#[derive(Debug, Clone)]
pub struct NewItem {
    pub payload: Payload,
    pub kind: ItemKind,
    pub hash: String,
    pub preview: String,
    pub byte_size: i64,
}

impl NewItem {
    pub fn from_payload(payload: Payload) -> Option<Self> {
        let kind = payload.kind()?;
        Some(Self {
            hash: payload.hash(),
            preview: payload.preview(),
            byte_size: payload.byte_size(),
            kind,
            payload,
        })
    }
}

/// Full item as stored.
#[derive(Debug, Clone)]
pub struct Item {
    pub id: i64,
    pub kind: ItemKind,
    pub payload: Payload,
    pub preview: String,
    pub byte_size: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub pinned: bool,
    pub tags: Vec<String>,
}

impl Item {
    pub fn summary(&self) -> ItemSummary {
        ItemSummary {
            id: self.id,
            kind: self.kind,
            preview: self.preview.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            pinned: self.pinned,
            tags: self.tags.clone(),
            byte_size: self.byte_size,
            image_width: self.payload.image_width,
            image_height: self.payload.image_height,
            has_image: self.payload.image_png.is_some(),
        }
    }
}

/// Compact item sent over IPC for lists.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemSummary {
    pub id: i64,
    pub kind: ItemKind,
    pub preview: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub pinned: bool,
    pub tags: Vec<String>,
    pub byte_size: i64,
    pub image_width: u32,
    pub image_height: u32,
    pub has_image: bool,
}

/// Item plus its textual representations, sent for `get`/`show`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub summary: ItemSummary,
    pub text: Option<String>,
    pub html: Option<String>,
    pub files: Vec<String>,
}

impl ItemDetail {
    pub fn from_item(item: &Item) -> Self {
        Self {
            summary: item.summary(),
            text: item.payload.text.clone(),
            html: item.payload.html.clone(),
            files: item.payload.files.clone(),
        }
    }
}

/// Filter used by both the CLI and the GUI.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub query: Option<String>,
    pub tag: Option<String>,
    pub pinned: Option<bool>,
    pub limit: usize,
    pub offset: usize,
}

/// Aggregate counters exposed by `ouclip status`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct StoreStats {
    pub items: i64,
    pub pinned: i64,
    pub tags: i64,
    pub bytes: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_payload(text: &str) -> Payload {
        Payload {
            text: Some(text.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn kind_prefers_richer_representations() {
        let mut payload = text_payload("hello");
        assert_eq!(payload.kind(), Some(ItemKind::Text));
        payload.html = Some("<b>hello</b>".into());
        assert_eq!(payload.kind(), Some(ItemKind::Html));
        payload.image_png = Some(vec![1, 2, 3]);
        assert_eq!(payload.kind(), Some(ItemKind::Image));
        payload.files = vec!["/tmp/a".into()];
        assert_eq!(payload.kind(), Some(ItemKind::Files));
    }

    #[test]
    fn empty_payload_has_no_kind() {
        assert!(Payload::default().is_empty());
        assert_eq!(Payload::default().kind(), None);
        assert!(NewItem::from_payload(Payload::default()).is_none());
    }

    #[test]
    fn previews_are_informative() {
        let payload = text_payload("first line\nsecond line");
        assert_eq!(payload.preview(), "first line second line");

        let files = Payload {
            files: vec!["/tmp/one.txt".into(), "/tmp/two.txt".into()],
            ..Default::default()
        };
        assert!(files.preview().contains("one.txt"));
        assert!(files.preview().contains("2 file(s)"));

        let image = Payload {
            image_png: Some(vec![0; 10]),
            image_width: 100,
            image_height: 50,
            ..Default::default()
        };
        assert!(image.preview().contains("100×50"));
    }

    #[test]
    fn hash_changes_with_content() {
        assert_eq!(text_payload("a").hash(), text_payload("a").hash());
        assert_ne!(text_payload("a").hash(), text_payload("b").hash());
    }
}
