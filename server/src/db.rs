use anyhow::{Context, Result};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaItem {
    pub id: i64,
    pub name: String,
    pub folder: String,
    pub kind: String,
    pub is_live: bool,
    pub width: u32,
    pub height: u32,
    pub size: i64,
    pub mtime: i64,
    pub taken_at: Option<String>,
    pub duration: Option<f64>,
    pub thumb_key: String,
    pub is_favorite: bool,
}

#[derive(Debug, Clone)]
pub struct MediaFull {
    pub id: i64,
    pub path: String,
    pub source: String,
    pub name: String,
    pub kind: String,
    pub thumb_key: String,
    pub size: i64,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct MediaUpsert {
    pub path: String,
    pub source: String,
    pub name: String,
    pub folder: String,
    pub kind: String,
    pub size: i64,
    pub mtime: i64,
    pub taken_at: Option<String>,
    pub width: u32,
    pub height: u32,
    pub duration: Option<f64>,
    pub thumb_key: String,
}

#[derive(Debug, Clone)]
pub struct ArchiveFull {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub fingerprint: String,
    pub entry_count: i64,
    pub image_count: i64,
    pub cover_entry: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ArchiveEntryRow {
    pub idx: i64,
    pub name: String,
    pub size: i64,
    pub crc: Option<i64>,
    pub is_image: bool,
    pub width: u32,
    pub height: u32,
    pub taken_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveEntryView {
    pub index: i64,
    pub name: String,
    pub size: i64,
    pub is_image: bool,
    pub width: u32,
    pub height: u32,
    pub taken_at: Option<String>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("打开数据库失败: {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA busy_timeout=10000;
             PRAGMA foreign_keys=ON;",
        )?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS media (
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                source TEXT NOT NULL DEFAULT 'library',
                name TEXT NOT NULL,
                folder TEXT NOT NULL,
                kind TEXT NOT NULL,
                is_live INTEGER NOT NULL DEFAULT 0,
                live_kind TEXT,
                live_path TEXT,
                live_offset INTEGER,
                size INTEGER NOT NULL DEFAULT 0,
                mtime INTEGER NOT NULL DEFAULT 0,
                taken_at TEXT,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                duration REAL,
                thumb_key TEXT,
                missing INTEGER NOT NULL DEFAULT 0,
                indexed_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_media_folder ON media(folder);
            CREATE INDEX IF NOT EXISTS idx_media_taken ON media(taken_at);
            CREATE INDEX IF NOT EXISTS idx_media_kind ON media(kind, is_live);

            CREATE TABLE IF NOT EXISTS archives (
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                size INTEGER NOT NULL DEFAULT 0,
                mtime INTEGER NOT NULL DEFAULT 0,
                fingerprint TEXT NOT NULL DEFAULT '',
                entry_count INTEGER NOT NULL DEFAULT 0,
                image_count INTEGER NOT NULL DEFAULT 0,
                cover_entry INTEGER,
                indexed_at TEXT,
                missing INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS archive_entries (
                archive_id INTEGER NOT NULL,
                idx INTEGER NOT NULL,
                name TEXT NOT NULL,
                raw_name TEXT,
                size INTEGER NOT NULL DEFAULT 0,
                crc INTEGER,
                is_image INTEGER NOT NULL DEFAULT 1,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                taken_at TEXT,
                thumb_key TEXT,
                PRIMARY KEY (archive_id, idx)
            );

            CREATE TABLE IF NOT EXISTS collections (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS collection_items (
                collection_id INTEGER NOT NULL,
                item_key TEXT NOT NULL,
                kind TEXT NOT NULL,
                added_at TEXT NOT NULL,
                PRIMARY KEY (collection_id, item_key)
            );

            CREATE TABLE IF NOT EXISTS progress (
                archive_id INTEGER PRIMARY KEY,
                last_index INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS recent (
                item_key TEXT PRIMARY KEY,
                viewed_at TEXT NOT NULL
            );
            "#,
        )?;

        // 旧库没有 source 列：默认把已有媒体归入文件夹图库。
        let has_source = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "source")
        };
        if !has_source {
            conn.execute(
                "ALTER TABLE media ADD COLUMN source TEXT NOT NULL DEFAULT 'library'",
                [],
            )?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_media_source ON media(source)",
            [],
        )?;

        conn.execute(
            "INSERT INTO meta(key, value) VALUES('schema_version', '1')
             ON CONFLICT(key) DO NOTHING",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO collections(name, kind, created_at)
             VALUES('收藏', 'favorite', datetime('now','localtime'))",
            [],
        )?;
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn ensure_secret(&self) -> Result<String> {
        if let Some(secret) = self.get_meta("db_secret") {
            if secret.len() >= 32 {
                return Ok(secret);
            }
        }
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let secret = crate::util::hex(&bytes);
        self.set_meta("db_secret", &secret)?;
        Ok(secret)
    }

    pub fn media_by_id(&self, id: i64) -> Option<MediaFull> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT id, path, source, name, kind, COALESCE(thumb_key, ''), size, mtime
             FROM media WHERE id = ?1",
            [id],
            |r| {
                Ok(MediaFull {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    source: r.get(2)?,
                    name: r.get(3)?,
                    kind: r.get(4)?,
                    thumb_key: r.get(5)?,
                    size: r.get(6)?,
                    mtime: r.get(7)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn existing_fingerprint(&self, path: &str) -> Option<(i64, i64, String, String)> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT size, mtime, COALESCE(thumb_key, ''), source FROM media WHERE path = ?1",
            [path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn upsert_media(&self, item: &MediaUpsert) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO media
               (path, source, name, folder, kind, size, mtime, taken_at, width, height, duration, thumb_key, missing, indexed_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, datetime('now','localtime'))
               ON CONFLICT(path) DO UPDATE SET
                 source = excluded.source,
                 name = excluded.name,
                 folder = excluded.folder,
                 kind = excluded.kind,
                 size = excluded.size,
                 mtime = excluded.mtime,
                 taken_at = excluded.taken_at,
                 width = excluded.width,
                 height = excluded.height,
                 duration = excluded.duration,
                 thumb_key = excluded.thumb_key,
                 missing = 0,
                 indexed_at = excluded.indexed_at"#,
            params![
                item.path,
                item.source,
                item.name,
                item.folder,
                item.kind,
                item.size,
                item.mtime,
                item.taken_at,
                item.width,
                item.height,
                item.duration,
                item.thumb_key
            ],
        )?;
        Ok(())
    }

    pub fn update_media_probe(
        &self,
        id: i64,
        size: i64,
        mtime: i64,
        taken_at: Option<&str>,
        width: u32,
        height: u32,
        thumb_key: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET size=?2, mtime=?3, taken_at=?4, width=?5, height=?6, thumb_key=?7,
             missing=0, indexed_at=datetime('now','localtime') WHERE id=?1",
            params![id, size, mtime, taken_at, width, height, thumb_key],
        )?;
        Ok(())
    }

    pub fn all_media_paths(&self) -> Vec<(i64, String, i64, i64, String, String)> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match conn.prepare(
            "SELECT id, path, size, mtime, COALESCE(thumb_key, ''), source FROM media",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn delete_media(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM media WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_favorite(&self, item_key: &str, favorite: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO collections(name, kind, created_at)
             VALUES('收藏', 'favorite', datetime('now','localtime'))",
            [],
        )?;
        let collection_id: i64 = conn.query_row(
            "SELECT id FROM collections WHERE kind = 'favorite' ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        if favorite {
            conn.execute(
                "INSERT OR IGNORE INTO collection_items(collection_id, item_key, kind, added_at)
                 VALUES(?1, ?2, 'media', datetime('now','localtime'))",
                params![collection_id, item_key],
            )?;
        } else {
            conn.execute(
                "DELETE FROM collection_items WHERE collection_id = ?1 AND item_key = ?2",
                params![collection_id, item_key],
            )?;
        }
        Ok(())
    }

    pub fn is_favorite(&self, item_key: &str) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM collection_items ci
                JOIN collections c ON c.id = ci.collection_id
                WHERE c.kind = 'favorite' AND ci.item_key = ?1
             )",
            [item_key],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false)
    }

    pub fn remove_collection_items(&self, item_key: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM collection_items WHERE item_key = ?1", [item_key])?;
        Ok(())
    }

    pub fn upsert_archive(
        &self,
        path: &str,
        name: &str,
        size: i64,
        mtime: i64,
        fingerprint: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO archives(path, name, size, mtime, fingerprint, missing, indexed_at)
               VALUES(?1, ?2, ?3, ?4, ?5, 0, datetime('now','localtime'))
               ON CONFLICT(path) DO UPDATE SET
                 name = excluded.name,
                 size = excluded.size,
                 mtime = excluded.mtime,
                 fingerprint = excluded.fingerprint,
                 missing = 0"#,
            params![path, name, size, mtime, fingerprint],
        )?;
        Ok(())
    }

    pub fn all_archive_paths(&self) -> Vec<(i64, String, String)> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match conn.prepare("SELECT id, path, fingerprint FROM archives") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn delete_archive(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM archive_entries WHERE archive_id = ?1", [id])?;
        conn.execute("DELETE FROM archives WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn archive_by_id(&self, id: i64) -> Option<ArchiveFull> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT id, name, path, size, mtime, fingerprint, entry_count, image_count, cover_entry
             FROM archives WHERE id = ?1",
            [id],
            |r| {
                Ok(ArchiveFull {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get(2)?,
                    size: r.get(3)?,
                    mtime: r.get(4)?,
                    fingerprint: r.get(5)?,
                    entry_count: r.get(6)?,
                    image_count: r.get(7)?,
                    cover_entry: r.get(8)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn replace_archive_entries(
        &self,
        archive_id: i64,
        entries: &[ArchiveEntryRow],
        entry_count: i64,
        image_count: i64,
        cover_entry: Option<i64>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM archive_entries WHERE archive_id = ?1",
            [archive_id],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO archive_entries
                 (archive_id, idx, name, raw_name, size, crc, is_image, width, height, taken_at, thumb_key)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, NULL)",
            )?;
            for entry in entries {
                stmt.execute(params![
                    archive_id,
                    entry.idx,
                    entry.name,
                    entry.size,
                    entry.crc,
                    if entry.is_image { 1 } else { 0 },
                    entry.width,
                    entry.height,
                    entry.taken_at
                ])?;
            }
        }
        tx.execute(
            "UPDATE archives SET entry_count = ?2, image_count = ?3, cover_entry = ?4 WHERE id = ?1",
            params![archive_id, entry_count, image_count, cover_entry],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn archive_entries(&self, archive_id: i64, images_only: bool) -> Vec<ArchiveEntryView> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = if images_only {
            "SELECT idx, name, size, is_image, width, height, taken_at
             FROM archive_entries WHERE archive_id = ?1 AND is_image = 1 ORDER BY idx ASC"
        } else {
            "SELECT idx, name, size, is_image, width, height, taken_at
             FROM archive_entries WHERE archive_id = ?1 ORDER BY idx ASC"
        };
        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([archive_id], |r| {
            Ok(ArchiveEntryView {
                index: r.get(0)?,
                name: r.get(1)?,
                size: r.get(2)?,
                is_image: r.get::<_, i64>(3)? != 0,
                width: r.get(4)?,
                height: r.get(5)?,
                taken_at: r.get(6)?,
            })
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn archive_entry(&self, archive_id: i64, idx: i64) -> Option<ArchiveEntryRow> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT idx, name, size, crc, is_image, width, height, taken_at
             FROM archive_entries WHERE archive_id = ?1 AND idx = ?2",
            params![archive_id, idx],
            |r| {
                Ok(ArchiveEntryRow {
                    idx: r.get(0)?,
                    name: r.get(1)?,
                    size: r.get(2)?,
                    crc: r.get(3)?,
                    is_image: r.get::<_, i64>(4)? != 0,
                    width: r.get(5)?,
                    height: r.get(6)?,
                    taken_at: r.get(7)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn update_archive_entry_size(&self, archive_id: i64, idx: i64, width: u32, height: u32) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "UPDATE archive_entries SET width = ?3, height = ?4 WHERE archive_id = ?1 AND idx = ?2",
            params![archive_id, idx, width, height],
        );
    }

    pub fn progress_for(&self, archive_id: i64) -> Option<(i64, String)> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT last_index, updated_at FROM progress WHERE archive_id = ?1",
            [archive_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_progress(&self, archive_id: i64, last_index: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO progress(archive_id, last_index, updated_at)
             VALUES(?1, ?2, datetime('now','localtime'))
             ON CONFLICT(archive_id) DO UPDATE SET
               last_index = excluded.last_index,
               updated_at = excluded.updated_at",
            params![archive_id, last_index],
        )?;
        Ok(())
    }

    pub fn touch_recent(&self, item_key: &str) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO recent(item_key, viewed_at) VALUES(?1, datetime('now','localtime'))
             ON CONFLICT(item_key) DO UPDATE SET viewed_at = excluded.viewed_at",
            [item_key],
        );
    }

    pub fn archive_id_by_path(&self, path: &str) -> Option<i64> {
        let conn = self.conn.lock().ok()?;
        conn.query_row("SELECT id FROM archives WHERE path = ?1", [path], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn clear_archive_entries(&self, archive_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM archive_entries WHERE archive_id = ?1",
            [archive_id],
        )?;
        Ok(())
    }

    pub fn counts(&self) -> (i64, i64, i64) {
        let Ok(conn) = self.conn.lock() else {
            return (0, 0, 0);
        };
        let photos: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM media WHERE source='library' AND kind='image' AND is_live=0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let videos: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM media WHERE source='library' AND kind='video'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let archives: i64 = conn
            .query_row("SELECT COUNT(*) FROM archives WHERE missing=0", [], |r| r.get(0))
            .unwrap_or(0);
        (photos, videos, archives)
    }

    pub fn favorite_count(&self) -> i64 {
        let Ok(conn) = self.conn.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM media WHERE source='favorite' AND missing=0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    pub fn last_scan_at(&self) -> Option<String> {
        self.get_meta("last_scan_at")
    }
}
