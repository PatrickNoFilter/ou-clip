//! SQLite backed clipboard history.
//!
//! One connection lives inside the daemon and is guarded by a mutex. Items are
//! de-duplicated by content hash, pinned items are never trimmed, and the
//! history is bounded by both item count and total bytes.

use crate::config::HistoryConfig;
use crate::model::{Item, ItemKind, ItemSummary, ListFilter, NewItem, StoreStats};
use crate::util::now_secs;
use anyhow::{Context, Result};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use std::path::Path;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS items (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    hash        TEXT    NOT NULL UNIQUE,
    kind        TEXT    NOT NULL,
    text        TEXT,
    html        TEXT,
    image_png   BLOB,
    image_width INTEGER NOT NULL DEFAULT 0,
    image_height INTEGER NOT NULL DEFAULT 0,
    files       TEXT    NOT NULL DEFAULT '[]',
    preview     TEXT    NOT NULL DEFAULT '',
    byte_size   INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    pinned      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS items_updated ON items(pinned DESC, updated_at DESC);
CREATE TABLE IF NOT EXISTS tags (
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    tag     TEXT    NOT NULL,
    PRIMARY KEY (item_id, tag)
);
CREATE INDEX IF NOT EXISTS tags_tag ON tags(tag);
"#;

/// Result of inserting clipboard content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    Added(i64),
    /// Same content was already stored; it was moved to the top instead.
    Duplicate(i64),
    Ignored(&'static str),
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::from_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < 1 {
            self.conn.execute_batch(SCHEMA_V1)?;
            self.conn.pragma_update(None, "user_version", 1)?;
        }
        Ok(())
    }

    /// Insert a new item, or bump an existing identical one to the top.
    pub fn add(&self, item: &NewItem, limits: &HistoryConfig) -> Result<AddOutcome> {
        if item.byte_size as u64 > limits.max_item_bytes {
            return Ok(AddOutcome::Ignored("item is larger than max_item_bytes"));
        }
        let now = now_secs();
        if let Some(id) = self.find_by_hash(&item.hash)? {
            self.conn.execute(
                "UPDATE items SET updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            return Ok(AddOutcome::Duplicate(id));
        }
        let files = serde_json::to_string(&item.payload.files)?;
        self.conn.execute(
            "INSERT INTO items
                (hash, kind, text, html, image_png, image_width, image_height, files,
                 preview, byte_size, created_at, updated_at, pinned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, 0)",
            params![
                item.hash,
                item.kind.as_str(),
                item.payload.text,
                item.payload.html,
                item.payload.image_png,
                item.payload.image_width as i64,
                item.payload.image_height as i64,
                files,
                item.preview,
                item.byte_size,
                now,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.trim(limits)?;
        Ok(AddOutcome::Added(id))
    }

    fn find_by_hash(&self, hash: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM items WHERE hash = ?1", [hash], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// Enforce item count and total byte limits. Pinned items are kept.
    fn trim(&self, limits: &HistoryConfig) -> Result<()> {
        self.conn.execute(
            "DELETE FROM items WHERE pinned = 0 AND id NOT IN (
                SELECT id FROM items WHERE pinned = 0
                ORDER BY updated_at DESC, id DESC LIMIT ?1
             )",
            params![limits.max_items as i64],
        )?;
        self.conn.execute(
            "DELETE FROM items WHERE pinned = 0 AND id IN (
                SELECT id FROM (
                    SELECT id,
                           SUM(byte_size) OVER (ORDER BY updated_at DESC, id DESC) AS running
                    FROM items WHERE pinned = 0
                ) WHERE running > ?1
             )",
            params![limits.max_total_bytes as i64],
        )?;
        Ok(())
    }

    pub fn list(&self, filter: &ListFilter) -> Result<Vec<ItemSummary>> {
        let mut sql = String::from(
            "SELECT i.id, i.kind, i.preview, i.created_at, i.updated_at, i.pinned,
                    i.byte_size, i.image_width, i.image_height,
                    (i.image_png IS NOT NULL) AS has_image,
                    COALESCE(GROUP_CONCAT(t.tag, char(31)), '') AS tags
             FROM items i
             LEFT JOIN tags t ON t.item_id = i.id",
        );
        let mut clauses: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();

        if let Some(query) = filter
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let pattern = format!("%{}%", escape_like(query));
            clauses.push(
                "(i.text LIKE ? ESCAPE '\\' OR i.html LIKE ? ESCAPE '\\'
                  OR i.preview LIKE ? ESCAPE '\\' OR i.files LIKE ? ESCAPE '\\'
                  OR EXISTS (SELECT 1 FROM tags qt WHERE qt.item_id = i.id AND qt.tag LIKE ? ESCAPE '\\'))",
            );
            for _ in 0..5 {
                values.push(Value::Text(pattern.clone()));
            }
        }
        if let Some(tag) = filter.tag.as_deref().filter(|t| !t.is_empty()) {
            clauses.push("EXISTS (SELECT 1 FROM tags ft WHERE ft.item_id = i.id AND ft.tag = ?)");
            values.push(Value::Text(tag.to_string()));
        }
        if let Some(pinned) = filter.pinned {
            clauses.push("i.pinned = ?");
            values.push(Value::Integer(pinned as i64));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(
            " GROUP BY i.id ORDER BY i.pinned DESC, i.updated_at DESC, i.id DESC LIMIT ? OFFSET ?",
        );
        values.push(Value::Integer(filter.limit.max(1) as i64));
        values.push(Value::Integer(filter.offset as i64));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), summary_from_row)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn get(&self, id: i64) -> Result<Option<Item>> {
        let mut item = self
            .conn
            .query_row(
                "SELECT id, kind, text, html, image_png, image_width, image_height,
                        files, preview, byte_size, created_at, updated_at, pinned
                 FROM items WHERE id = ?1",
                [id],
                item_from_row,
            )
            .optional()?;
        if let Some(item) = item.as_mut() {
            item.tags = self.tags_for(id)?;
        }
        Ok(item)
    }

    pub fn get_image(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT image_png FROM items WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .flatten())
    }

    pub fn delete(&self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("DELETE FROM items WHERE id IN ({placeholders})");
        let deleted = self.conn.execute(&sql, params_from_iter(ids.iter()))?;
        Ok(deleted)
    }

    pub fn clear(&self, keep_pinned: bool) -> Result<usize> {
        let deleted = if keep_pinned {
            self.conn
                .execute("DELETE FROM items WHERE pinned = 0", [])?
        } else {
            self.conn.execute("DELETE FROM items", [])?
        };
        Ok(deleted)
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE items SET pinned = ?1 WHERE id = ?2",
            params![pinned, id],
        )?;
        Ok(changed > 0)
    }

    /// Add tags to an item and return the item's full tag list.
    pub fn add_tags(&self, id: i64, tags: &[String]) -> Result<Vec<String>> {
        self.ensure_item(id)?;
        for tag in tags.iter().filter_map(|tag| normalize_tag(tag)) {
            self.conn.execute(
                "INSERT OR IGNORE INTO tags (item_id, tag) VALUES (?1, ?2)",
                params![id, tag],
            )?;
        }
        self.tags_for(id)
    }

    pub fn remove_tags(&self, id: i64, tags: &[String]) -> Result<Vec<String>> {
        self.ensure_item(id)?;
        for tag in tags.iter().filter_map(|tag| normalize_tag(tag)) {
            self.conn.execute(
                "DELETE FROM tags WHERE item_id = ?1 AND tag = ?2",
                params![id, tag],
            )?;
        }
        self.tags_for(id)
    }

    fn ensure_item(&self, id: i64) -> Result<()> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            anyhow::bail!("item {id} not found");
        }
        Ok(())
    }

    pub fn tags_for(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag FROM tags WHERE item_id = ?1 ORDER BY tag")?;
        let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
        let mut tags = Vec::new();
        for tag in rows {
            tags.push(tag?);
        }
        Ok(tags)
    }

    /// All tags with their item counts.
    pub fn all_tags(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag, COUNT(*) FROM tags GROUP BY tag ORDER BY COUNT(*) DESC, tag")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn stats(&self) -> Result<StoreStats> {
        let (items, pinned, bytes) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(pinned), 0), COALESCE(SUM(byte_size), 0) FROM items",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let tags = self
            .conn
            .query_row("SELECT COUNT(DISTINCT tag) FROM tags", [], |row| row.get(0))?;
        Ok(StoreStats {
            items,
            pinned,
            tags,
            bytes,
        })
    }

    /// Remove items that no longer fit after a config change.
    pub fn enforce_limits(&self, limits: &HistoryConfig) -> Result<()> {
        self.trim(limits)
    }
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn normalize_tag(tag: &str) -> Option<String> {
    let tag = tag.trim().trim_start_matches('#').trim();
    if tag.is_empty() {
        return None;
    }
    Some(tag.chars().take(64).collect())
}

fn split_tags(raw: String) -> Vec<String> {
    let mut tags: Vec<String> = raw
        .split('\u{1f}')
        .filter(|tag| !tag.is_empty())
        .map(str::to_string)
        .collect();
    tags.sort();
    tags
}

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<ItemSummary> {
    let kind: String = row.get(1)?;
    Ok(ItemSummary {
        id: row.get(0)?,
        kind: ItemKind::parse(&kind).unwrap_or(ItemKind::Text),
        preview: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        pinned: row.get::<_, i64>(5)? != 0,
        byte_size: row.get(6)?,
        image_width: row.get::<_, i64>(7)? as u32,
        image_height: row.get::<_, i64>(8)? as u32,
        has_image: row.get::<_, i64>(9)? != 0,
        tags: split_tags(row.get(10)?),
    })
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<Item> {
    let kind: String = row.get(1)?;
    let files_json: String = row.get(7)?;
    let files: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
    Ok(Item {
        id: row.get(0)?,
        kind: ItemKind::parse(&kind).unwrap_or(ItemKind::Text),
        payload: crate::model::Payload {
            text: row.get(2)?,
            html: row.get(3)?,
            image_png: row.get(4)?,
            image_width: row.get::<_, i64>(5)? as u32,
            image_height: row.get::<_, i64>(6)? as u32,
            files,
        },
        preview: row.get(8)?,
        byte_size: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        pinned: row.get::<_, i64>(12)? != 0,
        tags: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Payload;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn limits() -> HistoryConfig {
        HistoryConfig::default()
    }

    fn text_item(text: &str) -> NewItem {
        NewItem::from_payload(Payload {
            text: Some(text.to_string()),
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn adds_and_deduplicates() {
        let store = store();
        let first = store.add(&text_item("hello"), &limits()).unwrap();
        let AddOutcome::Added(id) = first else {
            panic!("expected add")
        };
        assert_eq!(store.stats().unwrap().items, 1);

        let second = store.add(&text_item("hello"), &limits()).unwrap();
        assert_eq!(second, AddOutcome::Duplicate(id));
        assert_eq!(store.stats().unwrap().items, 1);
    }

    #[test]
    fn duplicate_moves_to_top() {
        let store = store();
        let AddOutcome::Added(old) = store.add(&text_item("old"), &limits()).unwrap() else {
            panic!()
        };
        let AddOutcome::Added(new) = store.add(&text_item("new"), &limits()).unwrap() else {
            panic!()
        };
        // Second-resolution timestamps can tie; force a distinct one.
        store
            .conn
            .execute("UPDATE items SET updated_at = 10 WHERE id = ?1", [old])
            .unwrap();
        store
            .conn
            .execute("UPDATE items SET updated_at = 20 WHERE id = ?1", [new])
            .unwrap();
        store.add(&text_item("old"), &limits()).unwrap();
        store
            .conn
            .execute("UPDATE items SET updated_at = 30 WHERE id = ?1", [old])
            .unwrap();
        let list = store
            .list(&ListFilter {
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(list[0].id, old);
    }

    #[test]
    fn ignores_oversized_items() {
        let store = store();
        let mut limits = limits();
        limits.max_item_bytes = 2;
        let item = text_item("too long");
        assert!(matches!(
            store.add(&item, &limits).unwrap(),
            AddOutcome::Ignored(_)
        ));
        assert_eq!(store.stats().unwrap().items, 0);
    }

    #[test]
    fn searches_text_preview_files_and_tags() {
        let store = store();
        store.add(&text_item("alpha beta"), &limits()).unwrap();
        store.add(&text_item("gamma delta"), &limits()).unwrap();
        let AddOutcome::Added(files_id) = store
            .add(
                &NewItem::from_payload(Payload {
                    files: vec!["/tmp/report.pdf".into()],
                    ..Default::default()
                })
                .unwrap(),
                &limits(),
            )
            .unwrap()
        else {
            panic!()
        };
        store.add_tags(files_id, &["work".into()]).unwrap();

        let search = |query: &str| {
            store
                .list(&ListFilter {
                    query: Some(query.into()),
                    limit: 10,
                    ..Default::default()
                })
                .unwrap()
                .len()
        };
        assert_eq!(search("beta"), 1);
        assert_eq!(search("report"), 1);
        assert_eq!(search("WORK"), 1); // tag match is case-insensitive for ASCII
        assert_eq!(search("nothing"), 0);
        // LIKE wildcards in the query are literal.
        assert_eq!(search("%"), 0);
    }

    #[test]
    fn trims_to_max_items_but_keeps_pinned() {
        let store = store();
        let mut limits = limits();
        limits.max_items = 2;
        let AddOutcome::Added(first) = store.add(&text_item("one"), &limits).unwrap() else {
            panic!()
        };
        store.set_pinned(first, true).unwrap();
        for text in ["two", "three", "four"] {
            store.add(&text_item(text), &limits).unwrap();
            store
                .conn
                .execute("UPDATE items SET updated_at = updated_at + 1", [])
                .unwrap();
        }
        let stats = store.stats().unwrap();
        // 2 unpinned + the pinned one.
        assert_eq!(stats.items, 3);
        assert_eq!(stats.pinned, 1);
        assert!(store.get(first).unwrap().is_some());
    }

    #[test]
    fn trims_by_total_bytes() {
        let store = store();
        let mut limits = limits();
        limits.max_items = 100;
        limits.max_total_bytes = 10;
        for text in ["aaaa", "bbbb", "cccc"] {
            store.add(&text_item(text), &limits).unwrap();
            store
                .conn
                .execute("UPDATE items SET updated_at = updated_at + 1", [])
                .unwrap();
        }
        let stats = store.stats().unwrap();
        assert!(stats.bytes <= 10);
        assert!(stats.items <= 2);
    }

    #[test]
    fn pins_tags_and_deletes() {
        let store = store();
        let AddOutcome::Added(id) = store.add(&text_item("x"), &limits()).unwrap() else {
            panic!()
        };
        assert!(store.set_pinned(id, true).unwrap());
        assert!(store.get(id).unwrap().unwrap().pinned);

        let tags = store
            .add_tags(id, &["#work".into(), "  ".into(), "todo".into()])
            .unwrap();
        assert_eq!(tags, vec!["todo".to_string(), "work".to_string()]);
        let tags = store.remove_tags(id, &["todo".into()]).unwrap();
        assert_eq!(tags, vec!["work".to_string()]);

        assert_eq!(store.delete(&[id]).unwrap(), 1);
        assert!(store.get(id).unwrap().is_none());
        assert!(store.all_tags().unwrap().is_empty());
    }

    #[test]
    fn clears_and_keeps_pinned() {
        let store = store();
        let AddOutcome::Added(pinned) = store.add(&text_item("keep"), &limits()).unwrap() else {
            panic!()
        };
        store.set_pinned(pinned, true).unwrap();
        store.add(&text_item("drop"), &limits()).unwrap();
        assert_eq!(store.clear(true).unwrap(), 1);
        assert_eq!(store.stats().unwrap().items, 1);
        assert_eq!(store.clear(false).unwrap(), 1);
        assert_eq!(store.stats().unwrap().items, 0);
    }

    #[test]
    fn stores_images_and_files() {
        let store = store();
        let image = NewItem::from_payload(Payload {
            image_png: Some(vec![1, 2, 3, 4]),
            image_width: 2,
            image_height: 3,
            ..Default::default()
        })
        .unwrap();
        let AddOutcome::Added(id) = store.add(&image, &limits()).unwrap() else {
            panic!()
        };
        assert_eq!(store.get_image(id).unwrap(), Some(vec![1, 2, 3, 4]));
        let item = store.get(id).unwrap().unwrap();
        assert_eq!(item.kind, ItemKind::Image);
        assert_eq!(item.payload.image_width, 2);

        let files = NewItem::from_payload(Payload {
            files: vec!["/tmp/a".into(), "/tmp/b".into()],
            ..Default::default()
        })
        .unwrap();
        let AddOutcome::Added(id) = store.add(&files, &limits()).unwrap() else {
            panic!()
        };
        let item = store.get(id).unwrap().unwrap();
        assert_eq!(item.payload.files, vec!["/tmp/a", "/tmp/b"]);
        assert_eq!(item.kind, ItemKind::Files);
    }
}
