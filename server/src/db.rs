use anyhow::{Context, Result};
use rand::RngCore;
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OpenFlags, OptionalExtension,
};
use serde::Serialize;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub struct Db {
    conn: Mutex<Connection>,
    /// 独立只读连接：列表、时间线、原图查找不再和扫描写入抢同一把连接锁。
    /// 查询期间一直持有这把锁，VACUUM 会等在途查询结束并临时关闭它。
    read_conn: Mutex<Option<Connection>>,
    path: PathBuf,
    /// 认证密钥在进程内缓存，避免每个图片/配置请求都去抢 SQLite 锁查 meta。
    secret: Mutex<Option<String>>,
}

/// 借用只读连接；Drop 时自动把连接还给 Db。
pub struct DbReadGuard<'a> {
    inner: std::sync::MutexGuard<'a, Option<Connection>>,
}

impl Deref for DbReadGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.inner
            .as_ref()
            .expect("SQLite read connection is temporarily closed")
    }
}

fn open_read_conn(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("打开只读数据库失败: {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA query_only=ON;
         PRAGMA cache_size=-16384;
         PRAGMA mmap_size=268435456;
         PRAGMA temp_store=MEMORY;",
    )?;
    Ok(conn)
}


#[derive(Debug, Clone, Serialize)]
pub struct DbStats {
    pub file_bytes: u64,
    pub free_bytes: u64,
    pub page_size: i64,
    pub page_count: i64,
    pub freelist_count: i64,
    pub media_count: i64,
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
    pub created_at: i64,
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
    pub mtime_ns: i64,
    pub created_at: i64,
    pub duration: Option<f64>,
    pub orientation: u8,
}

fn media_full_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaFull> {
    Ok(MediaFull {
        id: r.get(0)?,
        path: r.get(1)?,
        source: r.get(2)?,
        name: r.get(3)?,
        kind: r.get(4)?,
        thumb_key: r.get(5)?,
        size: r.get(6)?,
        mtime: r.get(7)?,
        mtime_ns: r.get(8)?,
        created_at: r.get(9)?,
        duration: r.get(10)?,
        orientation: r.get::<_, i64>(11)? as u8,
    })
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
    pub mtime_ns: i64,
    pub created_at: i64,
    pub width: u32,
    pub height: u32,
    pub duration: Option<f64>,
    pub thumb_key: String,
    /// EXIF 方向。0 表示旧记录尚未回填；缩略图遇到 0 时才回退到重新解析 EXIF。
    pub orientation: u8,
}

const UPSERT_MEDIA_SQL: &str = r#"INSERT INTO media
   (path, source, name, folder, kind, size, mtime, mtime_ns, created_at, width, height, duration, thumb_key, orientation, missing, indexed_at)
   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0, datetime('now','localtime'))
   ON CONFLICT(path) DO UPDATE SET
     source = excluded.source,
     name = excluded.name,
     folder = excluded.folder,
     kind = excluded.kind,
     size = excluded.size,
     mtime = excluded.mtime,
     mtime_ns = excluded.mtime_ns,
     created_at = excluded.created_at,
     width = excluded.width,
     height = excluded.height,
     duration = excluded.duration,
     thumb_key = excluded.thumb_key,
     orientation = excluded.orientation,
     missing = 0,
     indexed_at = excluded.indexed_at"#;

/// 批量写入时直接回传落库后的完整行，避免写完 256 条再按路径逐条 SELECT。
/// SQLite 3.35+ 支持 INSERT ... ON CONFLICT ... RETURNING；本项目使用 bundled。
const UPSERT_MEDIA_RETURNING_SQL: &str = r#"INSERT INTO media
   (path, source, name, folder, kind, size, mtime, mtime_ns, created_at, width, height, duration, thumb_key, orientation, missing, indexed_at)
   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0, datetime('now','localtime'))
   ON CONFLICT(path) DO UPDATE SET
     source = excluded.source,
     name = excluded.name,
     folder = excluded.folder,
     kind = excluded.kind,
     size = excluded.size,
     mtime = excluded.mtime,
     mtime_ns = excluded.mtime_ns,
     created_at = excluded.created_at,
     width = excluded.width,
     height = excluded.height,
     duration = excluded.duration,
     thumb_key = excluded.thumb_key,
     orientation = excluded.orientation,
     missing = 0,
     indexed_at = excluded.indexed_at
   RETURNING id, path, source, name, kind, COALESCE(thumb_key, ''), size, mtime,
             COALESCE(mtime_ns, 0), created_at, duration, COALESCE(orientation, 0)"#;

const SELECT_MEDIA_BY_PATH_SQL: &str =
    "SELECT id, path, source, name, kind, COALESCE(thumb_key, ''), size, mtime,
            COALESCE(mtime_ns, 0), created_at, duration, COALESCE(orientation, 0)
     FROM media WHERE path = ?1";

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
    /// 扫描阶段是否尝试过快速封面。NULL 表示还没试过；非空表示已试过，
    /// 失败时不再在每次扫描里重复读取压缩包，等预览时再建立完整索引。
    pub cover_checked_at: Option<String>,
    /// 是否已经建立完整条目索引。扫描阶段只读取中央目录统计条目数时为 false。
    pub indexed: bool,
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
    pub mtime: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveEntryView {
    pub index: i64,
    pub name: String,
    pub size: i64,
    pub is_image: bool,
    pub width: u32,
    pub height: u32,
    pub mtime: i64,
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
             PRAGMA foreign_keys=ON;
             PRAGMA cache_size=-16384;
             PRAGMA mmap_size=268435456;
             PRAGMA temp_store=MEMORY;",
        )?;
        let db = Self {
            conn: Mutex::new(conn),
            read_conn: Mutex::new(None),
            path: path.to_path_buf(),
            secret: Mutex::new(None),
        };
        db.init_schema()?;
        let read = open_read_conn(path)?;
        *db.read_conn.lock().unwrap() = Some(read);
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
                mtime_ns INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL DEFAULT 0,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                duration REAL,
                orientation INTEGER NOT NULL DEFAULT 0,
                thumb_key TEXT,
                missing INTEGER NOT NULL DEFAULT 0,
                indexed_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_media_folder ON media(folder);
            CREATE INDEX IF NOT EXISTS idx_media_kind ON media(kind, is_live);

            CREATE TABLE IF NOT EXISTS media_name_aliases (
                path TEXT PRIMARY KEY,
                name TEXT NOT NULL
            );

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
                cover_checked_at TEXT,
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
                mtime INTEGER NOT NULL DEFAULT 0,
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
            CREATE TABLE IF NOT EXISTS favorite_origins (
                favorite_path TEXT PRIMARY KEY,
                original_key TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_favorite_origins_key
                ON favorite_origins(original_key);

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
        // 旧库没有 mtime_ns：补 0，下一次扫描会回填纳秒时间但保留旧缓存键。
        let has_mtime_ns = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "mtime_ns")
        };
        if !has_mtime_ns {
            conn.execute(
                "ALTER TABLE media ADD COLUMN mtime_ns INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // 旧库没有 created_at：补 0，下一次扫描回填文件创建时间。
        let has_created_at = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "created_at")
        };
        if !has_created_at {
            conn.execute(
                "ALTER TABLE media ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
            // 已有记录用修改时间兜底，避免排序里出现 0。
            conn.execute("UPDATE media SET created_at = mtime WHERE created_at = 0", [])?;
        }
        // 旧库没有 orientation：补 0（未知）。缩略图遇到 0 时才重新解析 EXIF，
        // 新扫描记录会直接写入方向，生成缩略图不再二次打开文件。
        let has_orientation = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "orientation")
        };
        if !has_orientation {
            conn.execute(
                "ALTER TABLE media ADD COLUMN orientation INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // 拍摄时间已下线：删除旧索引与旧列（SQLite 3.35+ 支持 DROP COLUMN）。
        let _ = conn.execute("DROP INDEX IF EXISTS idx_media_taken", []);
        for (table, column) in [("media", "taken_at"), ("archive_entries", "taken_at")] {
            let exists = {
                let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                rows.flatten().any(|name| name == column)
            };
            if exists {
                let _ = conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), []);
            }
        }
        // 旧库没有压缩包条目时间：补 0，下一次全量扫描重建索引时回填。
        let has_archive_mtime = {
            let mut stmt = conn.prepare("PRAGMA table_info(archive_entries)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "mtime")
        };
        if !has_archive_mtime {
            conn.execute(
                "ALTER TABLE archive_entries ADD COLUMN mtime INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // 旧库没有 cover_checked_at：新增后按需在扫描阶段补上。
        let has_cover_checked = {
            let mut stmt = conn.prepare("PRAGMA table_info(archives)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "cover_checked_at")
        };
        if !has_cover_checked {
            conn.execute("ALTER TABLE archives ADD COLUMN cover_checked_at TEXT", [])?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_media_source ON media(source)",
            [],
        )?;
        // 列表默认按修改时间排序，并同时过滤 source/missing。
        // 没有这几条复合索引时，SQLite 每翻一页都要把整个库取出来做临时排序，
        // 大图库在机械盘上会表现为翻页越来越慢、持续随机读。
        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_media_source_mtime
                ON media(source, missing, mtime, id);
            CREATE INDEX IF NOT EXISTS idx_media_source_created
                ON media(source, missing, created_at, id);
            CREATE INDEX IF NOT EXISTS idx_media_source_name
                ON media(source, missing, name COLLATE NOCASE, id);
            CREATE INDEX IF NOT EXISTS idx_media_source_size
                ON media(source, missing, size, id);
            CREATE INDEX IF NOT EXISTS idx_media_source_folder_mtime
                ON media(source, missing, folder, mtime, id);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_name
                ON archives(missing, name COLLATE NOCASE, id);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_mtime
                ON archives(missing, mtime, id);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_size
                ON archives(missing, size, id);
            CREATE INDEX IF NOT EXISTS idx_archive_entries_preview
                ON archive_entries(archive_id, is_image, idx);
            CREATE INDEX IF NOT EXISTS idx_collection_items_item
                ON collection_items(item_key);
            "#,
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
        // 让刚创建的复合索引尽快有统计信息；PRAGMA optimize 只在需要时分析。
        let _ = conn.execute_batch("PRAGMA optimize;");
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// 读取认证密钥；首次读取后缓存在内存，后续请求不再抢数据库锁。
    pub fn auth_secret(&self) -> Option<String> {
        if let Ok(cache) = self.secret.lock() {
            if let Some(value) = cache.as_ref() {
                return Some(value.clone());
            }
        }
        let value = self.get_meta("db_secret");
        if let Some(ref secret) = value {
            if let Ok(mut cache) = self.secret.lock() {
                *cache = Some(secret.clone());
            }
        }
        value
    }

    pub fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    /// 借用只读连接。查询期间持有 read_conn 锁，避免 VACUUM 时还有读者。
    pub fn read(&self) -> DbReadGuard<'_> {
        DbReadGuard {
            inner: self.read_conn.lock().unwrap(),
        }
    }

    /// 数据库文件与空闲页统计，用于设置页展示可回收空间。
    pub fn stats(&self, path: &Path) -> Result<DbStats> {
        let conn = self.read();
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let freelist_count: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        let media_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))?;
        let file_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let free_bytes = page_size.max(0) as u64 * freelist_count.max(0) as u64;
        Ok(DbStats {
            file_bytes,
            free_bytes,
            page_size,
            page_count,
            freelist_count,
            media_count,
        })
    }

    /// SQLite 删除记录后只会复用空闲页，不会缩小文件；
    /// VACUUM 重建数据库并回收这些页，ANALYZE 让新索引的统计信息生效。
    pub fn optimize(&self) -> Result<()> {
        // 先取得只读连接锁并临时关闭它：VACUUM 需要没有其他连接持有读事务。
        let mut read_slot = self.read_conn.lock().unwrap();
        let _ = read_slot.take();
        let result = (|| -> Result<()> {
            let conn = self.conn.lock().unwrap();
            conn.execute_batch("VACUUM; ANALYZE; PRAGMA optimize;")?;
            // 有读者时 checkpoint 可能返回 busy；优化本身已经完成，失败不影响结果。
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            Ok(())
        })();
        let reopen = open_read_conn(&self.path);
        match reopen {
            Ok(conn) => {
                *read_slot = Some(conn);
                drop(read_slot);
                result
            }
            Err(err) => {
                drop(read_slot);
                result?;
                Err(err)
            }
        }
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
        let conn = self.read();
        conn.query_row(
            "SELECT id, path, source, name, kind, COALESCE(thumb_key, ''), size, mtime,
                    COALESCE(mtime_ns, 0), created_at, duration, COALESCE(orientation, 0)
             FROM media WHERE id = ?1",
            [id],
            media_full_from_row,
        )
        .optional()
        .ok()
        .flatten()
    }

    /// 只回写创建时间：文件内容没变但创建时间可能被系统改写（复制、还原）。
    /// 单独一条 UPDATE，避免整行 upsert 触发不必要的缩略图判断。
    pub fn ensure_media_created_at(&self, path: &str, created_at: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET created_at = ?2 WHERE path = ?1 AND created_at <> ?2",
            params![path, created_at],
        )?;
        Ok(())
    }

    /// 未变文件很多时，创建时间补写也按批提交，避免每条文件一次事务。
    pub fn update_media_created_at_batch(&self, updates: &[(String, i64)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE media SET created_at = ?2 WHERE path = ?1 AND created_at <> ?2",
            )?;
            for (path, created_at) in updates {
                stmt.execute(params![path, created_at])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_media(&self, item: &MediaUpsert) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            UPSERT_MEDIA_SQL,
            params![
                item.path,
                item.source,
                item.name,
                item.folder,
                item.kind,
                item.size,
                item.mtime,
                item.mtime_ns,
                item.created_at,
                item.width,
                item.height,
                item.duration,
                item.thumb_key,
                item.orientation
            ],
        )?;
        Ok(())
    }

    /// 扫描时批量写入新增/更新记录。一个事务内完成所有 upsert，并返回落库后的
    /// 完整记录，供缩略图生成直接复用，避免每处理一个文件就单独开事务。
    ///
    /// 这里用 RETURNING 直接拿到写入后的行，不再对每个 path 执行一次 SELECT。
    pub fn upsert_media_batch(&self, items: &[MediaUpsert]) -> Result<Vec<MediaFull>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut rows = Vec::with_capacity(items.len());
        {
            let mut stmt = tx.prepare(UPSERT_MEDIA_RETURNING_SQL)?;
            for item in items {
                rows.push(stmt.query_row(
                    params![
                        item.path,
                        item.source,
                        item.name,
                        item.folder,
                        item.kind,
                        item.size,
                        item.mtime,
                        item.mtime_ns,
                        item.created_at,
                        item.width,
                        item.height,
                        item.duration,
                        item.thumb_key,
                        item.orientation
                    ],
                    media_full_from_row,
                )?);
            }
        }
        tx.commit()?;
        Ok(rows)
    }

    pub fn update_media_probe(
        &self,
        id: i64,
        size: i64,
        mtime: i64,
        created_at: i64,
        width: u32,
        height: u32,
        thumb_key: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET size=?2, mtime=?3, created_at=?4, width=?5, height=?6, thumb_key=?7,
             missing=0, indexed_at=datetime('now','localtime') WHERE id=?1",
            params![id, size, mtime, created_at, width, height, thumb_key],
        )?;
        Ok(())
    }

    pub fn all_media_paths(&self) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        self.media_paths_query(None)
    }

    /// 单目录重扫只需要该目录前缀下的记录；避免把全库路径装进内存再过滤。
    pub fn media_paths_under(&self, root: &str) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        self.media_paths_query(Some(root))
    }

    fn media_paths_query(
        &self,
        prefix: Option<&str>,
    ) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        };
        if let Some(root) = prefix {
            let mut stmt = match conn.prepare(
                "SELECT id, path, size, mtime, COALESCE(thumb_key, ''), source, COALESCE(missing, 0)
                 FROM media WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map(params![root, like_prefix(root)], map_row);
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        } else {
            let mut stmt = match conn.prepare(
                "SELECT id, path, size, mtime, COALESCE(thumb_key, ''), source, COALESCE(missing, 0) FROM media",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map([], map_row);
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        }
    }

    pub fn delete_media(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let path: Option<String> = conn
            .query_row("SELECT path FROM media WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        conn.execute("DELETE FROM media WHERE id = ?1", [id])?;
        if let Some(path) = path {
            conn.execute(
                "DELETE FROM media_name_aliases WHERE path = ?1",
                [path],
            )?;
        }
        Ok(())
    }

    pub fn set_media_name_alias(&self, path: &str, name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO media_name_aliases(path, name) VALUES(?1, ?2)
             ON CONFLICT(path) DO UPDATE SET name = excluded.name",
            [path, name],
        )?;
        Ok(())
    }

    pub fn media_name_alias(&self, path: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT name FROM media_name_aliases WHERE path = ?1",
            [path],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn update_media_name_by_path(&self, path: &str, name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET name = ?1 WHERE path = ?2",
            [name, path],
        )?;
        Ok(())
    }

    pub fn remove_media_name_alias(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM media_name_aliases WHERE path = ?1",
            [path],
        )?;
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

    pub fn remove_collection_items_prefix(&self, prefix: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM collection_items WHERE item_key LIKE ?1 ESCAPE '\\'",
            [format!("{}%", prefix)],
        )?;
        Ok(())
    }

    pub fn favorite_archive_entry_indices(&self, archive_id: i64) -> Vec<i64> {
        let conn = self.read();
        let prefix = format!("archive:{}:", archive_id);
        let mut stmt = match conn.prepare(
            "SELECT ci.item_key FROM collection_items ci
             JOIN collections c ON c.id = ci.collection_id
             WHERE c.kind = 'favorite' AND ci.item_key LIKE ?1 ESCAPE '\\'",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([format!("{}%", prefix)], |r| r.get::<_, String>(0));
        match rows {
            Ok(iter) => iter
                .flatten()
                .filter_map(|key| key.strip_prefix(&prefix)?.parse::<i64>().ok())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn media_by_path(&self, path: &str) -> Option<MediaFull> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(SELECT_MEDIA_BY_PATH_SQL, [path], media_full_from_row)
            .optional()
            .ok()
            .flatten()
    }

    pub fn remove_media_by_path(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM media WHERE path = ?1", [path])?;
        Ok(())
    }

    pub fn set_favorite_original(&self, favorite_path: &str, original_key: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO favorite_origins(favorite_path, original_key, created_at)
             VALUES(?1, ?2, datetime('now','localtime'))
             ON CONFLICT(favorite_path) DO UPDATE SET original_key = excluded.original_key",
            params![favorite_path, original_key],
        )?;
        Ok(())
    }

    pub fn favorite_original_key(&self, favorite_path: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT original_key FROM favorite_origins WHERE favorite_path = ?1",
            [favorite_path],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn favorite_paths_for_original(&self, original_key: &str) -> Vec<String> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match conn.prepare(
            "SELECT favorite_path FROM favorite_origins WHERE original_key = ?1",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([original_key], |r| r.get::<_, String>(0));
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn remove_favorite_original(&self, favorite_path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM favorite_origins WHERE favorite_path = ?1",
            [favorite_path],
        )?;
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
            r#"INSERT INTO archives(path, name, size, mtime, fingerprint, entry_count, image_count, cover_entry, missing, indexed_at, cover_checked_at)
               VALUES(?1, ?2, ?3, ?4, ?5, -1, 0, NULL, 0, NULL, NULL)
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
        self.archive_paths_query(None)
    }

    /// 单目录重扫只需要该目录前缀下的压缩包记录。
    pub fn archive_paths_under(&self, root: &str) -> Vec<(i64, String, String)> {
        self.archive_paths_query(Some(root))
    }

    fn archive_paths_query(&self, prefix: Option<&str>) -> Vec<(i64, String, String)> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        };
        if let Some(root) = prefix {
            let mut stmt = match conn.prepare(
                "SELECT id, path, fingerprint FROM archives
                 WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map(params![root, like_prefix(root)], map_row);
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        } else {
            let mut stmt = match conn.prepare("SELECT id, path, fingerprint FROM archives") {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map([], map_row);
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        }
    }

    pub fn delete_archive(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM archive_entries WHERE archive_id = ?1", [id])?;
        conn.execute("DELETE FROM progress WHERE archive_id = ?1", [id])?;
        conn.execute("DELETE FROM archives WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn archive_by_id(&self, id: i64) -> Option<ArchiveFull> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT id, name, path, size, mtime, fingerprint, entry_count, image_count, cover_entry, cover_checked_at,
                    indexed_at IS NOT NULL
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
                    cover_checked_at: r.get(9)?,
                    indexed: r.get(10)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    /// API 读取专用：浏览压缩包时不要和扫描写入抢同一个连接锁。
    pub fn archive_by_id_read(&self, id: i64) -> Option<ArchiveFull> {
        let conn = self.read();
        conn.query_row(
            "SELECT id, name, path, size, mtime, fingerprint, entry_count, image_count, cover_entry, cover_checked_at,
                    indexed_at IS NOT NULL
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
                    cover_checked_at: r.get(9)?,
                    indexed: r.get(10)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn reset_archive_index(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM archive_entries WHERE archive_id = ?1", [id])?;
        conn.execute(
            "UPDATE archives
             SET entry_count = -1, image_count = 0, cover_entry = NULL,
                 indexed_at = NULL, cover_checked_at = NULL
             WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// 记录扫描阶段已经尝试过快速封面。idx 为 None 表示包内没有找到第一张图，
    /// 或快速读取失败；后续不再在每次扫描里重复读取，等预览建立完整索引。
    pub fn set_archive_cover_attempt(&self, id: i64, idx: Option<i64>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE archives
             SET cover_entry = ?2, cover_checked_at = datetime('now','localtime')
             WHERE id = ?1",
            params![id, idx],
        )?;
        Ok(())
    }

    /// 扫描阶段从中央目录读到的总条目数。它不等于完整索引：图片数量仍然
    /// 未知，`indexed_at` 保持为空，用户打开预览时再补全条目表和图片数。
    pub fn set_archive_quick_entry_count(&self, id: i64, count: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE archives
             SET entry_count = ?2
             WHERE id = ?1 AND indexed_at IS NULL",
            params![id, count.max(0)],
        )?;
        Ok(())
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
                 (archive_id, idx, name, raw_name, size, crc, is_image, width, height, mtime, thumb_key)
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
                    entry.mtime
                ])?;
            }
        }
        tx.execute(
            "UPDATE archives
             SET entry_count = ?2, image_count = ?3, cover_entry = ?4,
                 indexed_at = datetime('now','localtime'),
                 cover_checked_at = datetime('now','localtime')
             WHERE id = ?1",
            params![archive_id, entry_count, image_count, cover_entry],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn query_archive_entries(
        conn: &Connection,
        archive_id: i64,
        images_only: bool,
    ) -> Vec<ArchiveEntryView> {
        let sql = if images_only {
            "SELECT idx, name, size, is_image, width, height, mtime
             FROM archive_entries WHERE archive_id = ?1 AND is_image = 1 ORDER BY idx ASC"
        } else {
            "SELECT idx, name, size, is_image, width, height, mtime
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
                mtime: r.get(6)?,
            })
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn archive_entries(&self, archive_id: i64, images_only: bool) -> Vec<ArchiveEntryView> {
        let conn = self.read();
        Self::query_archive_entries(&conn, archive_id, images_only)
    }

    /// 扫描阶段需要读到自己刚写入、可能还没对只读连接可见的条目。
    pub fn archive_entries_write(
        &self,
        archive_id: i64,
        images_only: bool,
    ) -> Vec<ArchiveEntryView> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        Self::query_archive_entries(&conn, archive_id, images_only)
    }

    /// 压缩包列表卡片只需要前几张图片做预览，避免每个卡片都把整包条目读一遍。
    pub fn archive_preview_entries(&self, archive_id: i64, limit: i64) -> Vec<ArchiveEntryView> {
        let conn = self.read();
        let mut stmt = match conn.prepare(
            "SELECT idx, name, size, is_image, width, height, mtime
             FROM archive_entries WHERE archive_id = ?1 AND is_image = 1
             ORDER BY idx ASC LIMIT ?2",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params![archive_id, limit.clamp(1, 32)], |r| {
            Ok(ArchiveEntryView {
                index: r.get(0)?,
                name: r.get(1)?,
                size: r.get(2)?,
                is_image: r.get::<_, i64>(3)? != 0,
                width: r.get(4)?,
                height: r.get(5)?,
                mtime: r.get(6)?,
            })
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 只取封面条目的尺寸，列表卡片不必加载完整条目列表。
    pub fn archive_entry_dimensions(&self, archive_id: i64, idx: i64) -> Option<(u32, u32)> {
        let conn = self.read();
        conn.query_row(
            "SELECT width, height FROM archive_entries
             WHERE archive_id = ?1 AND idx = ?2 AND is_image = 1",
            params![archive_id, idx],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    /// 压缩包阅读页使用的后端分页。只返回图片条目，搜索和排序全部在 SQL 层
    /// 完成，避免前端只拿到当前页后无法做全包搜索。
    pub fn archive_entries_page(
        &self,
        archive_id: i64,
        search: Option<&str>,
        sort: Option<&str>,
        dir: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> (Vec<ArchiveEntryView>, i64) {
        let conn = self.read();
        let mut clauses = vec!["archive_id = ?1".to_string(), "is_image = 1".to_string()];
        let mut params: Vec<SqlValue> = vec![SqlValue::Integer(archive_id)];
        if let Some(search) = search.map(str::trim).filter(|value| !value.is_empty()) {
            clauses.push("name LIKE ? ESCAPE '\\'".into());
            params.push(SqlValue::Text(format!(
                "%{}%",
                crate::util::escape_like(search)
            )));
        }
        let where_sql = clauses.join(" AND ");
        let total: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM archive_entries WHERE {where_sql}"),
                params_from_iter(params.clone()),
                |row| row.get(0),
            )
            .unwrap_or(0);
        let direction = if dir == Some("desc") { "DESC" } else { "ASC" };
        let order = match sort.unwrap_or("mtime") {
            "name" => format!("name COLLATE NOCASE {direction}, idx ASC"),
            "size" => format!("size {direction}, idx ASC"),
            // 压缩包条目只有 ZIP 修改时间，这里只按 mtime 排序。
            "mtime" | "taken_at" => format!(
                "CASE WHEN mtime > 0 THEN mtime END {direction}, name COLLATE NOCASE ASC, idx ASC"
            ),
            _ => "name COLLATE NOCASE ASC, idx ASC".into(),
        };
        let sql = format!(
            "SELECT idx, name, size, is_image, width, height, mtime
             FROM archive_entries WHERE {where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
        );
        let mut all = params;
        all.push(SqlValue::Integer(limit.clamp(1, 500)));
        all.push(SqlValue::Integer(offset.max(0)));
        let mut stmt = match conn.prepare(&sql) {
            Ok(stmt) => stmt,
            Err(_) => return (Vec::new(), total),
        };
        let rows = stmt.query_map(params_from_iter(all), |r| {
            Ok(ArchiveEntryView {
                index: r.get(0)?,
                name: r.get(1)?,
                size: r.get(2)?,
                is_image: r.get::<_, i64>(3)? != 0,
                width: r.get(4)?,
                height: r.get(5)?,
                mtime: r.get(6)?,
            })
        });
        match rows {
            Ok(iter) => (iter.flatten().collect(), total),
            Err(_) => (Vec::new(), total),
        }
    }

    pub fn archive_entry(&self, archive_id: i64, idx: i64) -> Option<ArchiveEntryRow> {
        let conn = self.read();
        conn.query_row(
            "SELECT idx, name, size, crc, is_image, width, height, mtime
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
                    mtime: r.get(7)?,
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
        let conn = self.read();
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

    /// 最近一次打开过的压缩包；只返回 id，是否已有缓存由调用方再判断。
    pub fn most_recent_archive_id(&self) -> Option<i64> {
        let conn = self.read();
        conn.query_row(
            "SELECT CAST(substr(item_key, 9) AS INTEGER)
             FROM recent
             WHERE item_key LIKE 'archive:%'
             ORDER BY viewed_at DESC, rowid DESC
             LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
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
        let conn = self.read();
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
        let conn = self.read();
        conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT 1 FROM media
               WHERE source='favorite' AND missing=0
               GROUP BY size, width, height, mtime
             )",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    pub fn last_scan_at(&self) -> Option<String> {
        // 目录树/时间线缓存只拿这个元信息做 key，走只读连接避免和扫描写事务抢锁。
        let conn = self.read();
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'last_scan_at'",
            [],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }
}

/// 构造 SQLite LIKE 的目录前缀，转义用户路径里的 `%`、`_` 和 `\`。
fn like_prefix(root: &str) -> String {
    let trimmed = root.trim_end_matches(|c| c == '\\' || c == '/');
    let mut out = String::with_capacity(trimmed.len() + 4);
    for ch in trimmed.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('\\');
    out.push('\\');
    out.push('%');
    out
}
