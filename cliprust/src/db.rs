use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use rusqlite::{params, Connection};

use crate::models::Clip;

#[derive(Clone)]
pub struct Db {
    path: PathBuf,
}

impl Db {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn init(&self) -> Result<()> {
        let conn = self.connect()?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS clips (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content TEXT NOT NULL,
                content_hash TEXT NOT NULL UNIQUE,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                pinned BOOLEAN DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_content ON clips(content);
            CREATE INDEX IF NOT EXISTS idx_created ON clips(created_at DESC);
            "#,
        )
        .context("initialize database schema")?;
        Ok(())
    }

    pub fn insert_clip(&self, content: &str, content_hash: &str) -> Result<bool> {
        let conn = self.connect()?;
        let rows = conn
            .execute(
                "INSERT OR IGNORE INTO clips (content, content_hash) VALUES (?1, ?2)",
                params![content, content_hash],
            )
            .context("insert clip")?;
        Ok(rows > 0)
    }

    pub fn list_clips(&self, search: Option<&str>) -> Result<Vec<Clip>> {
        let conn = self.connect()?;
        let mut clips = Vec::new();

        if let Some(query) = search.and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }) {
            let pattern = format!("%{}%", escape_like(query));
            let mut stmt = conn.prepare(
                "SELECT id, content, created_at, pinned FROM clips \
                 WHERE content LIKE ?1 ESCAPE '\\' \
                 ORDER BY pinned DESC, created_at DESC",
            )?;
            let rows = stmt.query_map(params![pattern], |row| map_clip(row))?;
            for row in rows {
                clips.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, content, created_at, pinned FROM clips \
                 ORDER BY pinned DESC, created_at DESC",
            )?;
            let rows = stmt.query_map([], |row| map_clip(row))?;
            for row in rows {
                clips.push(row?);
            }
        }

        Ok(clips)
    }

    pub fn count(&self, search: Option<&str>) -> Result<usize> {
        let conn = self.connect()?;
        let count: i64 = if let Some(query) = search.and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }) {
            let pattern = format!("%{}%", escape_like(query));
            conn.query_row(
                "SELECT COUNT(*) FROM clips WHERE content LIKE ?1 ESCAPE '\\'",
                params![pattern],
                |row| row.get(0),
            )?
        } else {
            conn.query_row("SELECT COUNT(*) FROM clips", [], |row| row.get(0))?
        };

        Ok(count as usize)
    }

    pub fn delete_clip(&self, id: i64) -> Result<()> {
        let conn = self.connect()?;
        conn.execute("DELETE FROM clips WHERE id = ?1", params![id])
            .context("delete clip")?;
        Ok(())
    }

    pub fn clear_all(&self) -> Result<()> {
        let conn = self.connect()?;
        conn.execute("DELETE FROM clips", [])
            .context("clear clips")?;
        Ok(())
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE clips SET pinned = ?1 WHERE id = ?2",
            params![if pinned { 1 } else { 0 }, id],
        )
        .context("set pinned")?;
        Ok(())
    }

    pub fn update_clip_timestamp(&self, id: i64) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE clips SET created_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![id],
        )
        .context("update clip timestamp")?;
        Ok(())
    }

    pub fn trim_unpinned(&self, max_unpinned: usize) -> Result<usize> {
        let conn = self.connect()?;
        if max_unpinned == 0 {
            let deleted = conn.execute("DELETE FROM clips WHERE pinned = 0", [])?;
            return Ok(deleted as usize);
        }

        let deleted = conn.execute(
            "DELETE FROM clips WHERE id IN (\
                SELECT id FROM clips WHERE pinned = 0 \
                ORDER BY created_at DESC LIMIT -1 OFFSET ?1\
            )",
            params![max_unpinned as i64],
        )?;
        Ok(deleted as usize)
    }

    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.path)
            .with_context(|| format!("open database at {}", self.path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(conn)
    }
}

fn map_clip(row: &rusqlite::Row<'_>) -> rusqlite::Result<Clip> {
    let created_at: String = row.get(2)?;
    let created_at = parse_created_at(&created_at);
    let pinned: i64 = row.get(3)?;

    Ok(Clip {
        id: row.get(0)?,
        content: row.get(1)?,
        created_at,
        pinned: pinned != 0,
    })
}

fn parse_created_at(raw: &str) -> DateTime<Utc> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(raw) {
        return parsed.with_timezone(&Utc);
    }

    if let Ok(parsed) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        return Utc.from_utc_datetime(&parsed);
    }

    Utc::now()
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
