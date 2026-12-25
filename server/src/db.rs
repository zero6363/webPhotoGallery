use anyhow::{Context, Result};
use rand::RngCore;
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OpenFlags, OptionalExtension,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, RwLock, RwLockReadGuard};
use std::time::Duration;

/// 只读连接池。列表、时间线、缩略图、压缩包状态各有独立读连接，
/// 避免一个深分页 COUNT(*) 把其余读请求全部排在同一把锁后面。
struct ReadPool {
    path: PathBuf,
    max: usize,
    inner: Mutex<ReadPoolInner>,
    available: Condvar,
}

struct ReadPoolInner {
    idle: Vec<Connection>,
    total: usize,
}

impl ReadPool {
    fn new(path: &Path, max: usize) -> Result<Self> {
        let pool = Self {
            path: path.to_path_buf(),
            max: max.max(1),
            inner: Mutex::new(ReadPoolInner {
                idle: Vec::new(),
                total: 0,
            }),
            available: Condvar::new(),
        };
        pool.reopen();
        // 启动时至少能打开一个只读连接；后续连接按需创建，避免启动被瞬时
        // 文件锁拖住，也避免所有连接都常驻占用页缓存。
        if pool.inner.lock().map(|inner| inner.total).unwrap_or(0) == 0 {
            anyhow::bail!("无法打开 SQLite 只读连接: {}", path.display());
        }
        Ok(pool)
    }

    fn acquire(&self) -> Connection {
        let mut inner = self.inner.lock().expect("read pool poisoned");
        loop {
            if let Some(conn) = inner.idle.pop() {
                return conn;
            }
            if inner.total < self.max {
                inner.total += 1;
                drop(inner);
                match open_read_conn(&self.path) {
                    Ok(conn) => return conn,
                    Err(err) => {
                        let mut inner = self.inner.lock().expect("read pool poisoned");
                        inner.total = inner.total.saturating_sub(1);
                        self.available.notify_one();
                        panic!("打开 SQLite 只读连接失败: {err}");
                    }
                }
            }
            inner = self
                .available
                .wait(inner)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn release(&self, conn: Connection) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.idle.push(conn);
            self.available.notify_one();
        }
    }

    /// 关闭所有空闲连接。调用方必须已经持有写锁，保证没有在途读者。
    fn close_all(&self) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.idle.clear();
        inner.total = 0;
    }

    /// VACUUM 后补回连接；失败时保留 0，下一次读取会按需重开。
    fn reopen(&self) {
        let mut opened = Vec::new();
        for _ in 0..self.max {
            match open_read_conn(&self.path) {
                Ok(conn) => opened.push(conn),
                Err(_) => break,
            }
        }
        if let Ok(mut inner) = self.inner.lock() {
            inner.total = opened.len();
            inner.idle = opened;
            self.available.notify_all();
        }
    }
}

pub struct Db {
    conn: Mutex<Connection>,
    /// 同一时间允许多个只读查询并行；写连接仍由 SQLite WAL 协调。
    read_pool: ReadPool,
    /// VACUUM 需要独占所有读者：读请求持读锁，优化时取写锁。
    read_gate: RwLock<()>,
    /// 认证密钥在进程内缓存，避免每个图片/配置请求都去抢 SQLite 锁查 meta。
    secret: Mutex<Option<String>>,
}

/// 借用只读连接；Drop 时自动把连接还给池。
pub struct DbReadGuard<'a> {
    conn: Option<Connection>,
    pool: &'a ReadPool,
    _gate: RwLockReadGuard<'a, ()>,
}

impl Deref for DbReadGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn
            .as_ref()
            .expect("SQLite read connection is unavailable")
    }
}

impl Drop for DbReadGuard<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.release(conn);
        }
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

/// 扫描预加载用的单条媒体快照：完整记录 + 别名 + 实况检测标记。
/// 一次扫描只读一次全库，之后 prepare_media 全查内存，不再逐文件查 SQLite。
#[derive(Debug, Clone)]
pub struct ScanMediaEntry {
    pub media: MediaFull,
    pub name_alias: Option<String>,
    pub live_checked: bool,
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
   (path, source, name, folder, kind, size, mtime, mtime_ns, created_at, width, height, duration, thumb_key, orientation, local_day, local_hour, missing, indexed_at)
   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
           date(?7, 'unixepoch', 'localtime'),
           strftime('%Y-%m-%dT%H', ?7, 'unixepoch', 'localtime'), 0, datetime('now','localtime'))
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
     local_day = excluded.local_day,
     local_hour = excluded.local_hour,
     missing = 0,
     indexed_at = excluded.indexed_at"#;

/// 批量写入时直接回传落库后的完整行，避免写完 256 条再按路径逐条 SELECT。
/// SQLite 3.35+ 支持 INSERT ... ON CONFLICT ... RETURNING；本项目使用 bundled。
const UPSERT_MEDIA_RETURNING_SQL: &str = r#"INSERT INTO media
   (path, source, name, folder, kind, size, mtime, mtime_ns, created_at, width, height, duration, thumb_key, orientation, local_day, local_hour, missing, indexed_at)
   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
           date(?7, 'unixepoch', 'localtime'),
           strftime('%Y-%m-%dT%H', ?7, 'unixepoch', 'localtime'), 0, datetime('now','localtime'))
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
     local_day = excluded.local_day,
     local_hour = excluded.local_hour,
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
    /// 解压缓存是否就绪。-1 表示旧库尚未校准。
    pub cache_ready: i64,
    /// 封面缓存是否就绪。-1 表示旧库尚未校准。
    pub cover_ready: i64,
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

#[derive(Debug, Clone, Default)]
pub struct ArchiveCardExtras {
    pub progress: Option<(i64, String)>,
    pub preview: Vec<ArchiveEntryView>,
    pub cover_size: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PathNormalizeReport {
    pub media_normalized: usize,
    pub media_merged: usize,
    pub archives_normalized: usize,
    pub archives_merged: usize,
    pub references: usize,
}

fn move_media_alias(
    tx: &rusqlite::Transaction<'_>,
    old_path: &str,
    new_path: &str,
) -> Result<bool> {
    if old_path == new_path {
        return Ok(false);
    }
    let alias: Option<String> = tx
        .query_row(
            "SELECT name FROM media_name_aliases WHERE path = ?1",
            [old_path],
            |r| r.get(0),
        )
        .optional()?;
    let Some(name) = alias else {
        return Ok(false);
    };
    tx.execute(
        "INSERT OR IGNORE INTO media_name_aliases(path, name) VALUES(?1, ?2)",
        params![new_path, name],
    )?;
    tx.execute(
        "DELETE FROM media_name_aliases WHERE path = ?1",
        [old_path],
    )?;
    Ok(true)
}

fn normalize_media_references(tx: &rusqlite::Transaction<'_>) -> Result<usize> {
    let mut changed = 0usize;
    // 集合里的媒体 key 形如 media:<path>，旧路径的 '/' 需要跟着规范化，
    // 否则迁移后收藏会引用不到规范路径。
    let collection_keys: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT item_key FROM collection_items
             WHERE item_key LIKE 'media:%' AND instr(item_key, '/') > 0",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for old_key in collection_keys {
        let Some(path) = old_key.strip_prefix("media:") else {
            continue;
        };
        let new_key = format!("media:{}", crate::util::normalize_path_text(path));
        if new_key == old_key {
            continue;
        }
        tx.execute(
            "UPDATE OR IGNORE collection_items SET item_key = ?2 WHERE item_key = ?1",
            params![&old_key, &new_key],
        )?;
        tx.execute(
            "DELETE FROM collection_items WHERE item_key = ?1",
            [&old_key],
        )?;
        changed += 1;
    }
    let recent_keys: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT item_key FROM recent
             WHERE item_key LIKE 'media:%' AND instr(item_key, '/') > 0",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for old_key in recent_keys {
        let Some(path) = old_key.strip_prefix("media:") else {
            continue;
        };
        let new_key = format!("media:{}", crate::util::normalize_path_text(path));
        if new_key == old_key {
            continue;
        }
        tx.execute(
            "UPDATE OR IGNORE recent SET item_key = ?2 WHERE item_key = ?1",
            params![&old_key, &new_key],
        )?;
        tx.execute("DELETE FROM recent WHERE item_key = ?1", [&old_key])?;
        changed += 1;
    }
    let favorite_rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT favorite_path, original_key FROM favorite_origins
             WHERE instr(favorite_path, '/') > 0 OR instr(original_key, '/') > 0",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (old_path, old_key) in favorite_rows {
        let new_path = crate::util::normalize_path_text(&old_path);
        let new_key = if let Some(rest) = old_key.strip_prefix("media:") {
            format!("media:{}", crate::util::normalize_path_text(rest))
        } else {
            old_key.clone()
        };
        if new_path == old_path && new_key == old_key {
            continue;
        }
        if new_path != old_path {
            tx.execute(
                "UPDATE OR IGNORE favorite_origins
                 SET favorite_path = ?2, original_key = ?3 WHERE favorite_path = ?1",
                params![&old_path, &new_path, &new_key],
            )?;
            tx.execute(
                "DELETE FROM favorite_origins WHERE favorite_path = ?1",
                [&old_path],
            )?;
        } else {
            tx.execute(
                "UPDATE favorite_origins SET original_key = ?2 WHERE favorite_path = ?1",
                params![&old_key, &new_key],
            )?;
        }
        changed += 1;
    }
    Ok(changed)
}

fn remap_archive_keys(
    tx: &rusqlite::Transaction<'_>,
    old_id: i64,
    new_id: i64,
) -> Result<usize> {
    if old_id == new_id {
        return Ok(0);
    }
    let old_base = format!("archive:{old_id}");
    let old_prefix = format!("{old_base}:");
    let new_base = format!("archive:{new_id}");
    let mut changed = 0usize;

    let collection_keys: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT item_key FROM collection_items WHERE item_key LIKE 'archive:%'",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for old_key in collection_keys {
        let new_key = if old_key == old_base {
            new_base.clone()
        } else if let Some(rest) = old_key.strip_prefix(&old_prefix) {
            format!("{new_base}:{rest}")
        } else {
            continue;
        };
        tx.execute(
            "UPDATE OR IGNORE collection_items SET item_key = ?2 WHERE item_key = ?1",
            params![&old_key, &new_key],
        )?;
        tx.execute(
            "DELETE FROM collection_items WHERE item_key = ?1",
            [&old_key],
        )?;
        changed += 1;
    }
    let recent_keys: Vec<String> = {
        let mut stmt = tx.prepare("SELECT item_key FROM recent WHERE item_key LIKE 'archive:%'")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for old_key in recent_keys {
        let new_key = if old_key == old_base {
            new_base.clone()
        } else if let Some(rest) = old_key.strip_prefix(&old_prefix) {
            format!("{new_base}:{rest}")
        } else {
            continue;
        };
        tx.execute(
            "UPDATE OR IGNORE recent SET item_key = ?2 WHERE item_key = ?1",
            params![&old_key, &new_key],
        )?;
        tx.execute("DELETE FROM recent WHERE item_key = ?1", [&old_key])?;
        changed += 1;
    }
    Ok(changed)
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
        // 只读连接覆盖“列表 + 缩略图 + 压缩包状态 + 时间线”常见并发。
        // 低配机给 3-4 条即可，既能避免单连接排队，也不会占用过多页缓存。
        let read_conns = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(3)
            .clamp(3, 4);
        let db = Self {
            conn: Mutex::new(conn),
            read_pool: ReadPool::new(path, read_conns)?,
            read_gate: RwLock::new(()),
            secret: Mutex::new(None),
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
                live_len INTEGER,
                live_checked INTEGER NOT NULL DEFAULT 0,
                size INTEGER NOT NULL DEFAULT 0,
                mtime INTEGER NOT NULL DEFAULT 0,
                mtime_ns INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL DEFAULT 0,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                duration REAL,
                orientation INTEGER NOT NULL DEFAULT 0,
                -- 时间线聚合用的本地日期/小时。写入时由 mtime 计算，避免每次
                -- 导航都对所有行执行 datetime(...) 并做临时分组排序。
                local_day TEXT NOT NULL DEFAULT '',
                local_hour TEXT NOT NULL DEFAULT '',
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
                missing INTEGER NOT NULL DEFAULT 0,
                -- -1 表示旧库尚未校准；0/1 为已确认的缓存/封面状态。
                cache_ready INTEGER NOT NULL DEFAULT 0,
                cover_ready INTEGER NOT NULL DEFAULT 0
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
                -- 排序用时间：mtime<=0（ZIP 未记录时间）统一落到 -1，避免
                -- 表达式排序导致每页都建临时 B-Tree。
                sort_mtime INTEGER NOT NULL DEFAULT 0,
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
        // 旧库没有时间线本地日期列：补列并回填一次。之后扫描写入时直接维护，
        // 时间线聚合只需要按 local_day 分组，不再逐行做 datetime()。
        let has_local_day = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "local_day")
        };
        if !has_local_day {
            conn.execute(
                "ALTER TABLE media ADD COLUMN local_day TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        let has_local_hour = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "local_hour")
        };
        if !has_local_hour {
            conn.execute(
                "ALTER TABLE media ADD COLUMN local_hour TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        // 实况图信息扩展：live_len 记录 XMP 声明的视频长度；live_checked 标记
        // 该图片是否已做过实况检测，避免每次扫描重复读取文件头。老库默认 0，
        // 扫描时对未检测的图片补一次即可，不需要全表立即重扫。
        let has_live_len = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "live_len")
        };
        if !has_live_len {
            conn.execute("ALTER TABLE media ADD COLUMN live_len INTEGER", [])?;
        }
        let has_live_checked = {
            let mut stmt = conn.prepare("PRAGMA table_info(media)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "live_checked")
        };
        if !has_live_checked {
            conn.execute(
                "ALTER TABLE media ADD COLUMN live_checked INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
            // 已经标记为实况图的记录视为检测过；普通图片留给扫描补检。
            conn.execute("UPDATE media SET live_checked = 1 WHERE is_live = 1", [])?;
        }
        // 时区变化后旧的本地日期会失真。用一个固定时刻的本地时间作为探针，
        // 只有时区（或夏令时规则）变化时才整表重算，正常启动不做全表更新。
        let tz_probe: String =
            conn.query_row("SELECT datetime(1577836800, 'unixepoch', 'localtime')", [], |r| {
                r.get(0)
            })?;
        let stored_tz: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'timeline_tz_probe'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let needs_backfill = !has_local_day
            || !has_local_hour
            || stored_tz.as_deref() != Some(tz_probe.as_str());
        if needs_backfill {
            conn.execute(
                "UPDATE media SET
                    local_day = date(mtime, 'unixepoch', 'localtime'),
                    local_hour = strftime('%Y-%m-%dT%H', mtime, 'unixepoch', 'localtime')",
                [],
            )?;
            conn.execute(
                "INSERT INTO meta(key, value) VALUES('timeline_tz_probe', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![tz_probe],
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
        // 排序时间列：旧库补列后一次性回填；之后由 replace_archive_entries
        // 写入。只回填一次，避免每次启动都扫全表。
        let has_archive_sort_mtime = {
            let mut stmt = conn.prepare("PRAGMA table_info(archive_entries)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.flatten().any(|name| name == "sort_mtime")
        };
        if !has_archive_sort_mtime {
            conn.execute(
                "ALTER TABLE archive_entries ADD COLUMN sort_mtime INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
            conn.execute(
                "UPDATE archive_entries
                 SET sort_mtime = CASE WHEN mtime > 0 THEN mtime ELSE -1 END",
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
        // 书架卡片原先每张都要读 .ready、stat 封面文件。旧库加列时标记为
        // -1，第一次列表按需校准一次并写回；之后列表只读数据库。
        for column in ["cache_ready", "cover_ready"] {
            let exists = {
                let mut stmt = conn.prepare("PRAGMA table_info(archives)")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                rows.flatten().any(|name| name == column)
            };
            if !exists {
                conn.execute(
                    &format!(
                        "ALTER TABLE archives ADD COLUMN {column} INTEGER NOT NULL DEFAULT -1"
                    ),
                    [],
                )?;
            }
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
            -- 时间线导航按本地日期聚合。local_day 放在视图字段前面：
            -- 全部视图可以按日期顺序分组、不建临时表；照片/视频/实况
            -- 也能只读索引判断 kind/is_live，不再回表。
            DROP INDEX IF EXISTS idx_media_timeline_view_day;
            CREATE INDEX IF NOT EXISTS idx_media_timeline_day
                ON media(source, missing, local_day, kind, is_live);
            -- 目录范围的时间线：folder 先做范围过滤，kind/is_live/local_day
            -- 都在索引里，避免树形目录时间线对每个命中行回表。
            CREATE INDEX IF NOT EXISTS idx_media_timeline_folder_day
                ON media(source, missing, folder, kind, is_live, local_day);
            -- 首页/扫描摘要的计数只读索引，不再回表扫全表。
            CREATE INDEX IF NOT EXISTS idx_media_counts
                ON media(source, missing, kind, is_live);
            -- 实况视图：WHERE source/missing/is_live + ORDER BY mtime DESC, id DESC。
            -- 46 万行库上 count 从 ~40ms 降到 ~0.2ms、列表排序从临时 B-Tree
            -- 降为索引顺序读。is_live 必须在 kind 前面，因为实况查询不限制 kind。
            CREATE INDEX IF NOT EXISTS idx_media_live_mtime
                ON media(source, missing, is_live, mtime DESC, id DESC);
            -- 视频视图：WHERE kind='video' + ORDER BY mtime DESC, id DESC。
            -- 图片视图已被 idx_media_source_mtime 覆盖（is_live=0 过滤后顺序读）。
            CREATE INDEX IF NOT EXISTS idx_media_kind_mtime
                ON media(source, missing, kind, mtime DESC, id DESC);
            -- 收藏去重按大小/尺寸/时间分组；索引顺序与 GROUP BY 一致。
            CREATE INDEX IF NOT EXISTS idx_media_favorite_group
                ON media(source, missing, size, width, height, mtime);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_name
                ON archives(missing, name COLLATE NOCASE, id);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_mtime
                ON archives(missing, mtime, id);
            CREATE INDEX IF NOT EXISTS idx_archives_missing_size
                ON archives(missing, size, id);
            CREATE INDEX IF NOT EXISTS idx_archive_entries_preview
                ON archive_entries(archive_id, is_image, idx);
            -- 阅读页默认按“有效时间 + 文件名”排序，且升/降序都要保留
            -- 文件名升序（漫画/扫描件通常按文件名阅读）。混合方向无法用
            -- 单索引同时满足，因此分别建升序和降序两条，替代旧的 mtime 索引。
            DROP INDEX IF EXISTS idx_archive_entries_mtime;
            DROP INDEX IF EXISTS idx_archive_entries_sort_mtime;
            CREATE INDEX IF NOT EXISTS idx_archive_entries_sort_asc
                ON archive_entries(archive_id, is_image, sort_mtime ASC, name COLLATE NOCASE ASC, idx ASC);
            CREATE INDEX IF NOT EXISTS idx_archive_entries_sort_desc
                ON archive_entries(archive_id, is_image, sort_mtime DESC, name COLLATE NOCASE ASC, idx ASC);
            CREATE INDEX IF NOT EXISTS idx_archive_entries_name
                ON archive_entries(archive_id, is_image, name COLLATE NOCASE, idx);
            CREATE INDEX IF NOT EXISTS idx_archive_entries_size
                ON archive_entries(archive_id, is_image, size, idx);
            CREATE INDEX IF NOT EXISTS idx_collection_items_item
                ON collection_items(item_key);
            CREATE INDEX IF NOT EXISTS idx_recent_viewed
                ON recent(viewed_at DESC);
            -- 缩略图失败退避：固定坏文件不必每次扫描都重试解码。
            CREATE TABLE IF NOT EXISTS thumb_failures (
                thumb_key TEXT PRIMARY KEY,
                failed_at INTEGER NOT NULL
            );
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

    /// 旧版本在监听增量扫描时曾把 `S:/...` 形式的路径写进索引，与全量扫描
    /// 的 `S:\...` 形成两条同一文件的记录。设置页的手动“迁移旧路径”按钮
    /// 触发这里：把所有含正斜杠的索引路径统一成 Windows 路径，合并重复记录，
    /// 并把别名、收藏、集合和最近浏览里的路径键一并迁移。操作幂等。
    #[cfg(not(windows))]
    pub fn normalize_legacy_paths(&self) -> Result<PathNormalizeReport> {
        Ok(PathNormalizeReport::default())
    }

    #[cfg(windows)]
    pub fn normalize_legacy_paths(&self) -> Result<PathNormalizeReport> {
        let norm = crate::util::normalize_path_text;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut report = PathNormalizeReport::default();

        let media_rows: Vec<(i64, String, String, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT id, path, folder, live_path FROM media
                 WHERE instr(path, '/') > 0
                    OR instr(folder, '/') > 0
                    OR instr(COALESCE(live_path, ''), '/') > 0",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut media_groups: BTreeMap<String, Vec<(i64, String, String, Option<String>)>> =
            BTreeMap::new();
        for (id, path, folder, live_path) in media_rows {
            let canonical = norm(&path);
            let folder = norm(&folder);
            let live_path = live_path.as_deref().map(norm);
            media_groups
                .entry(canonical)
                .or_default()
                .push((id, path, folder, live_path));
        }
        for (canonical_path, mut group) in media_groups {
            group.sort_by_key(|row| row.0);
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM media WHERE path = ?1",
                    [&canonical_path],
                    |r| r.get(0),
                )
                .optional()?;
            let keeper_id = if let Some(id) = existing {
                group.retain(|row| row.0 != id);
                let (folder, live_path): (String, Option<String>) = tx.query_row(
                    "SELECT folder, live_path FROM media WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let new_folder = norm(&folder);
                let new_live = live_path.as_deref().map(norm);
                if new_folder != folder || new_live != live_path {
                    tx.execute(
                        "UPDATE media SET folder = ?2, live_path = ?3 WHERE id = ?1",
                        params![id, new_folder, new_live],
                    )?;
                    report.media_normalized += 1;
                }
                id
            } else {
                let (id, old_path, folder, live_path) = group.remove(0);
                if move_media_alias(&tx, &old_path, &canonical_path)? {
                    report.references += 1;
                }
                tx.execute(
                    "UPDATE media SET path = ?2, folder = ?3, live_path = ?4 WHERE id = ?1",
                    params![id, canonical_path, folder, live_path],
                )?;
                report.media_normalized += 1;
                id
            };
            for (id, old_path, _, _) in group {
                if id == keeper_id {
                    continue;
                }
                if move_media_alias(&tx, &old_path, &canonical_path)? {
                    report.references += 1;
                }
                tx.execute("DELETE FROM media WHERE id = ?1", [id])?;
                report.media_merged += 1;
            }
        }

        // 没有对应媒体行的孤立别名也一并规范化。
        let alias_rows: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT path, name FROM media_name_aliases WHERE instr(path, '/') > 0",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (old_path, name) in alias_rows {
            let new_path = norm(&old_path);
            if new_path == old_path {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO media_name_aliases(path, name) VALUES(?1, ?2)",
                params![&new_path, name],
            )?;
            tx.execute(
                "DELETE FROM media_name_aliases WHERE path = ?1",
                [&old_path],
            )?;
            report.references += 1;
        }
        report.references += normalize_media_references(&tx)?;

        let archive_rows: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, path FROM archives WHERE instr(path, '/') > 0",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut archive_groups: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
        for (id, path) in archive_rows {
            archive_groups
                .entry(norm(&path))
                .or_default()
                .push((id, path));
        }
        for (canonical_path, mut group) in archive_groups {
            group.sort_by_key(|row| row.0);
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM archives WHERE path = ?1",
                    [&canonical_path],
                    |r| r.get(0),
                )
                .optional()?;
            let keeper_id = if let Some(id) = existing {
                group.retain(|row| row.0 != id);
                id
            } else {
                let (id, _) = group.remove(0);
                tx.execute(
                    "UPDATE archives SET path = ?2 WHERE id = ?1",
                    params![id, &canonical_path],
                )?;
                report.archives_normalized += 1;
                id
            };
            for (old_id, _) in group {
                if old_id == keeper_id {
                    continue;
                }
                tx.execute(
                    "UPDATE OR IGNORE archive_entries SET archive_id = ?2 WHERE archive_id = ?1",
                    params![old_id, keeper_id],
                )?;
                tx.execute(
                    "DELETE FROM archive_entries WHERE archive_id = ?1",
                    [old_id],
                )?;
                tx.execute(
                    "UPDATE OR IGNORE progress SET archive_id = ?2 WHERE archive_id = ?1",
                    params![old_id, keeper_id],
                )?;
                tx.execute("DELETE FROM progress WHERE archive_id = ?1", [old_id])?;
                report.references += remap_archive_keys(&tx, old_id, keeper_id)?;
                tx.execute("DELETE FROM archives WHERE id = ?1", [old_id])?;
                report.archives_merged += 1;
            }
        }

        tx.commit()?;
        Ok(report)
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        let conn = self.read();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// 设置页一次读取多个 meta；避免 10 次单独加锁/查询，
    /// 也避免走写连接被扫描事务挡住。
    pub fn get_meta_many(&self, keys: &[&str]) -> HashMap<String, String> {
        if keys.is_empty() {
            return HashMap::new();
        }
        let placeholders = std::iter::repeat("?")
            .take(keys.len())
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<SqlValue> = keys
            .iter()
            .map(|key| SqlValue::Text((*key).to_string()))
            .collect();
        let conn = self.read();
        let mut out = HashMap::new();
        let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT key, value FROM meta WHERE key IN ({placeholders})"
        )) else {
            return out;
        };
        if let Ok(rows) = stmt.query_map(params_from_iter(params), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for (key, value) in rows.flatten() {
                out.insert(key, value);
            }
        }
        out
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

    /// 借用只读连接；查询结束（Guard Drop）后立刻归还连接池。
    pub fn read(&self) -> DbReadGuard<'_> {
        let gate = self
            .read_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        DbReadGuard {
            conn: Some(self.read_pool.acquire()),
            pool: &self.read_pool,
            _gate: gate,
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
        // 写锁会等待所有在途读 Guard 归还连接；随后池内不再有连接，
        // VACUUM 才能安全独占数据库文件。
        let _write_gate = self
            .read_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.read_pool.close_all();
        let result = (|| -> Result<()> {
            let conn = self.conn.lock().unwrap();
            conn.execute_batch("VACUUM; ANALYZE; PRAGMA optimize;")?;
            // 有读者时 checkpoint 可能返回 busy；优化本身已经完成，失败不影响结果。
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            Ok(())
        })();
        self.read_pool.reopen();
        result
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
             local_day=date(?3, 'unixepoch', 'localtime'),
             local_hour=strftime('%Y-%m-%dT%H', ?3, 'unixepoch', 'localtime'),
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

    /// 按 id 分页读取媒体路径，供扫描清理/范围清理使用。调用方只保留
    /// 待删除的 id 与 thumb_key，不再把全库行一次性装进 Vec。
    pub fn media_paths_page(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        self.media_paths_page_query(None, after_id, limit)
    }

    pub fn media_paths_under_page(
        &self,
        root: &str,
        after_id: i64,
        limit: i64,
    ) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        self.media_paths_page_query(Some(root), after_id, limit)
    }

    fn media_paths_page_query(
        &self,
        prefix: Option<&str>,
        after_id: i64,
        limit: i64,
    ) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        let limit = limit.clamp(1, 5000);
        let conn = self.read();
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
                 FROM media
                 WHERE id > ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')
                 ORDER BY id LIMIT ?4",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map(
                params![after_id, root, like_prefix(root), limit],
                map_row,
            );
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        } else {
            let mut stmt = match conn.prepare(
                "SELECT id, path, size, mtime, COALESCE(thumb_key, ''), source, COALESCE(missing, 0)
                 FROM media WHERE id > ?1 ORDER BY id LIMIT ?2",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = stmt.query_map(params![after_id, limit], map_row);
            match rows {
                Ok(iter) => iter.flatten().collect(),
                Err(_) => Vec::new(),
            }
        }
    }

    fn media_paths_query(
        &self,
        prefix: Option<&str>,
    ) -> Vec<(i64, String, i64, i64, String, String, i64)> {
        let conn = self.read();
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

    /// 批量删除媒体及其名称别名。用于设置保存后的范围清理，避免每条记录
    /// 单独开事务；调用方仍负责按 key 清理缩略图缓存。
    pub fn delete_media_batch(&self, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let placeholders = std::iter::repeat("?")
            .take(ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<SqlValue> = ids.iter().map(|id| SqlValue::Integer(*id)).collect();
        tx.execute(
            &format!(
                "DELETE FROM media_name_aliases
                 WHERE path IN (SELECT path FROM media WHERE id IN ({placeholders}))"
            ),
            params_from_iter(params.clone()),
        )?;
        tx.execute(
            &format!("DELETE FROM media WHERE id IN ({placeholders})"),
            params_from_iter(params),
        )?;
        tx.commit()?;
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
        let conn = self.read();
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

    /// 标记一条媒体为实况图，写入方案类型、视频偏移/长度或独立视频路径。
    /// 由扫描阶段检测到实况图后调用；普通图片不应调用。
    pub fn set_live_info(
        &self,
        path: &str,
        kind: &str,
        video_offset: u64,
        video_len: Option<u64>,
        video_path: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET is_live = 1, live_kind = ?1, live_offset = ?2, \
             live_len = ?3, live_path = ?4, live_checked = 1 WHERE path = ?5",
            rusqlite::params![
                kind,
                video_offset as i64,
                video_len.map(|n| n as i64),
                video_path,
                path
            ],
        )?;
        Ok(())
    }

    /// 文件内容变化后清除旧的实况标记，等待本次扫描重新检测。
    pub fn clear_live_info(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET is_live = 0, live_kind = NULL, live_offset = NULL, \
             live_len = NULL, live_path = NULL, live_checked = 0 WHERE path = ?1",
            [path],
        )?;
        Ok(())
    }

    /// 标记一张图片已做过实况检测，但不是实况图。
    /// 这样后续扫描可直接跳过，不再重复读取文件头。
    pub fn mark_live_checked(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET live_checked = 1 WHERE path = ?1 AND live_checked = 0",
            [path],
        )?;
        Ok(())
    }

    /// 这张图片是否已做过实况检测。
    pub fn live_checked(&self, path: &str) -> bool {
        let conn = self.read();
        conn.query_row(
            "SELECT live_checked FROM media WHERE path = ?1",
            [path],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(0)
            != 0
    }

    /// 实况图的视频读取信息：源文件路径、方案类型、偏移、长度、独立视频路径。
    pub fn media_live_info(&self, id: i64) -> Option<crate::live::LiveMediaInfo> {
        let conn = self.read();
        conn.query_row(
            "SELECT path, COALESCE(live_kind, 'motion_photo'), live_offset, live_len, live_path \
             FROM media WHERE id = ?1 AND is_live = 1",
            [id],
            |r| {
                let offset: Option<i64> = r.get(2)?;
                let len: Option<i64> = r.get(3)?;
                let path: Option<String> = r.get(4)?;
                Ok(crate::live::LiveMediaInfo {
                    path: r.get(0)?,
                    kind: crate::live::LiveKind::from_str(&r.get::<_, String>(1)?)
                        .unwrap_or(crate::live::LiveKind::MotionPhoto),
                    video_offset: offset.unwrap_or(0).max(0) as u64,
                    video_len: len.filter(|n| *n > 0).map(|n| n as u64),
                    video_path: path.filter(|s| !s.is_empty()),
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    /// 移动媒体后同步更新路径、所在目录与文件名。thumb_key 由路径派生，
    /// 调用方负责清理旧缩略图缓存；这里只维护索引字段。
    /// 移动文件后同步路径；thumb_key 也要一起换成新路径对应的键，
    /// 否则记录会指向一个已经被改名/删除的旧缓存。
    pub fn set_media_path(
        &self,
        id: i64,
        path: &str,
        folder: &str,
        name: &str,
        thumb_key: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media SET path = ?2, folder = ?3, name = ?4, thumb_key = ?5 WHERE id = ?1",
            params![id, path, folder, name, thumb_key],
        )?;
        Ok(())
    }

    /// 媒体路径变化后，同步更新以旧路径为 key 的收藏/最近浏览关联。
    pub fn rename_media_key(&self, old_key: &str, new_key: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE OR IGNORE collection_items SET item_key = ?2 WHERE item_key = ?1",
            params![old_key, new_key],
        )?;
        conn.execute(
            "UPDATE OR IGNORE favorite_origins SET original_key = ?2 WHERE original_key = ?1",
            params![old_key, new_key],
        )?;
        conn.execute(
            "UPDATE OR IGNORE recent SET item_key = ?2 WHERE item_key = ?1",
            params![old_key, new_key],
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
        let conn = self.read();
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
        let conn = self.read();
        conn.query_row(SELECT_MEDIA_BY_PATH_SQL, [path], media_full_from_row)
            .optional()
            .ok()
            .flatten()
    }

    /// 一次性读出全库媒体快照，供扫描阶段预加载。
    /// 通过 LEFT JOIN 把别名和实况检测标记一并取出，避免逐文件查三次库。
    /// 不按 missing 过滤，行为与 media_by_path 保持一致（缺失记录仍参与路径比对）。
    pub fn all_media_for_scan(&self) -> Result<HashMap<String, ScanMediaEntry>> {
        let conn = self.read();
        let sql = "SELECT m.id, m.path, m.source, m.name, m.kind,
                          COALESCE(m.thumb_key, ''), m.size, m.mtime,
                          COALESCE(m.mtime_ns, 0), m.created_at, m.duration,
                          COALESCE(m.orientation, 0),
                          a.name, m.live_checked
                   FROM media m
                   LEFT JOIN media_name_aliases a ON a.path = m.path";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            let media = MediaFull {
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
            };
            let alias: Option<String> = r.get(12)?;
            let name_alias = alias.filter(|s| !s.is_empty());
            let live_checked = r.get::<_, i64>(13)? != 0;
            Ok((media.path.clone(), ScanMediaEntry {
                media,
                name_alias,
                live_checked,
            }))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, entry) = row?;
            map.insert(path, entry);
        }
        Ok(map)
    }

    /// 一次读出所有缩略图失败标记，供扫描预加载（避免逐文件查库）。
    pub fn all_thumb_failures(&self) -> HashMap<String, i64> {
        let conn = self.read();
        let mut out = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT thumb_key, failed_at FROM thumb_failures") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            }) {
                for row in rows.flatten() {
                    out.insert(row.0, row.1);
                }
            }
        }
        out
    }

    /// 记录缩略图生成失败时间（写连接，低频）。
    pub fn mark_thumb_failure(&self, thumb_key: &str, failed_at: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO thumb_failures(thumb_key, failed_at) VALUES(?1, ?2)
             ON CONFLICT(thumb_key) DO UPDATE SET failed_at = excluded.failed_at",
            rusqlite::params![thumb_key, failed_at],
        );
    }

    /// 缩略图生成成功后清除失败标记。
    pub fn clear_thumb_failure(&self, thumb_key: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "DELETE FROM thumb_failures WHERE thumb_key = ?1",
            [thumb_key],
        );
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
        let conn = self.read();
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
        let conn = self.read();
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
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        // RETURNING 直接拿到 id，扫描循环不必再按 path 查一次。
        let id = conn.query_row(
            r#"INSERT INTO archives(path, name, size, mtime, fingerprint, entry_count, image_count, cover_entry, missing, indexed_at, cover_checked_at, cache_ready, cover_ready)
               VALUES(?1, ?2, ?3, ?4, ?5, -1, 0, NULL, 0, NULL, NULL, -1, -1)
               ON CONFLICT(path) DO UPDATE SET
                 name = excluded.name,
                 size = excluded.size,
                 mtime = excluded.mtime,
                 fingerprint = excluded.fingerprint,
                 missing = 0
               RETURNING id"#,
            params![path, name, size, mtime, fingerprint],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn all_archive_paths(&self) -> Vec<(i64, String, String)> {
        self.archive_paths_query(None)
    }

    /// 单目录重扫只需要该目录前缀下的压缩包记录。
    pub fn archive_paths_under(&self, root: &str) -> Vec<(i64, String, String)> {
        self.archive_paths_query(Some(root))
    }

    /// 启动自检用：索引里已记录封面条目的压缩包。
    /// 封面缓存文件可能被清理、随缓存目录迁移或旧版本遗留而丢失，
    /// 浏览时只读缓存不会现场重建，这里供后台任务补齐。
    pub fn archives_with_cover_entry(&self, limit: i64) -> Vec<i64> {
        let conn = self.read();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id FROM archives
             WHERE missing = 0 AND cover_entry IS NOT NULL AND cover_entry >= 0
             ORDER BY id LIMIT ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![limit], |row| row.get::<_, i64>(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// 缓存自检用：当前所有媒体缩略图 key，用于判断哪些缓存文件还有记录引用。
    pub fn all_thumb_keys(&self) -> std::collections::HashSet<String> {
        let conn = self.read();
        let Ok(mut stmt) = conn.prepare("SELECT thumb_key FROM media WHERE thumb_key <> ''") else {
            return Default::default();
        };
        stmt.query_map([], |row| row.get::<_, String>(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// 缓存自检用：每个压缩包的名称、指纹和封面条目，
    /// 用来判断解压缓存目录和封面文件是否还有记录引用。
    pub fn all_archive_cache_refs(&self) -> Vec<(String, String, Option<i64>)> {
        let conn = self.read();
        let Ok(mut stmt) = conn.prepare("SELECT name, fingerprint, cover_entry FROM archives") else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    fn archive_paths_query(&self, prefix: Option<&str>) -> Vec<(i64, String, String)> {
        let conn = self.read();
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

    /// 压缩包被移动到新的扫描目录后，只更新索引里的路径。
    /// 文件内容未变（指纹不变），条目索引与解压缓存都可继续复用。
    /// 移动压缩包后同步路径、名称与指纹。
    /// 指纹包含路径，移动后必须一起更新，否则下一次扫描会把它当成“文件变了”，
    /// 删掉封面、重置索引再重建一遍。
    pub fn set_archive_path(
        &self,
        id: i64,
        path: &str,
        name: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE archives SET path = ?2, name = ?3, fingerprint = ?4 WHERE id = ?1",
            params![id, path, name, fingerprint],
        )?;
        Ok(())
    }

    pub fn delete_archive(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM archive_entries WHERE archive_id = ?1", [id])?;
        conn.execute("DELETE FROM progress WHERE archive_id = ?1", [id])?;
        conn.execute("DELETE FROM archives WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 批量删除压缩包及其条目/进度。缓存目录由调用方先行清理。
    pub fn delete_archive_batch(&self, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let placeholders = std::iter::repeat("?")
            .take(ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<SqlValue> = ids.iter().map(|id| SqlValue::Integer(*id)).collect();
        for table in ["archive_entries", "progress"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE archive_id IN ({placeholders})"),
                params_from_iter(params.clone()),
            )?;
        }
        tx.execute(
            &format!("DELETE FROM archives WHERE id IN ({placeholders})"),
            params_from_iter(params),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn archive_by_id(&self, id: i64) -> Option<ArchiveFull> {
        let conn = self.read();
        conn.query_row(
            "SELECT id, name, path, size, mtime, fingerprint, entry_count, image_count, cover_entry, cover_checked_at,
                    indexed_at IS NOT NULL, cache_ready, cover_ready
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
                    cache_ready: r.get(11)?,
                    cover_ready: r.get(12)?,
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
                    indexed_at IS NOT NULL, cache_ready, cover_ready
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
                    cache_ready: r.get(11)?,
                    cover_ready: r.get(12)?,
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
                 indexed_at = NULL, cover_checked_at = NULL,
                 cache_ready = 0, cover_ready = 0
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
             SET cover_entry = ?2, cover_checked_at = datetime('now','localtime'),
                 cover_ready = CASE WHEN ?2 IS NULL THEN 0 ELSE 1 END
             WHERE id = ?1",
            params![id, idx],
        )?;
        Ok(())
    }

    pub fn set_archive_cache_ready(&self, id: i64, ready: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE archives SET cache_ready = ?2 WHERE id = ?1",
            params![id, if ready { 1i64 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn set_archive_cover_ready(&self, id: i64, ready: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE archives SET cover_ready = ?2 WHERE id = ?1",
            params![id, if ready { 1i64 } else { 0 }],
        )?;
        Ok(())
    }

    /// 把第一次列表校准出的缓存/封面状态批量写回，后续列表不再碰磁盘。
    pub fn update_archive_card_flags(&self, updates: &[(i64, Option<bool>, Option<bool>)]) {
        if updates.is_empty() {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction() else {
            return;
        };
        for (id, cache_ready, cover_ready) in updates {
            if let Some(ready) = cache_ready {
                let _ = tx.execute(
                    "UPDATE archives SET cache_ready = ?2 WHERE id = ?1",
                    params![id, if *ready { 1i64 } else { 0 }],
                );
            }
            if let Some(ready) = cover_ready {
                let _ = tx.execute(
                    "UPDATE archives SET cover_ready = ?2 WHERE id = ?1",
                    params![id, if *ready { 1i64 } else { 0 }],
                );
            }
        }
        let _ = tx.commit();
    }

    /// 整体清空图片/压缩包缓存后调用，所有卡片的缓存和封面状态都归零。
    pub fn clear_archive_card_flags(&self) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "UPDATE archives SET cache_ready = 0, cover_ready = 0",
                [],
            );
        }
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
                 (archive_id, idx, name, raw_name, size, crc, is_image, width, height, mtime, sort_mtime, thumb_key)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9,
                         CASE WHEN ?9 > 0 THEN ?9 ELSE -1 END, NULL)",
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
                 cover_checked_at = datetime('now','localtime'),
                 cover_ready = 0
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

    /// 压缩包书架一次取回整页卡片的进度、预览条目和封面尺寸。
    /// 原来每张卡各查 3 次，50 张就是 150 次查询；这里合并成 3 条 SQL。
    pub fn archive_card_extras(
        &self,
        archives: &[(i64, Option<i64>)],
    ) -> HashMap<i64, ArchiveCardExtras> {
        let mut out: HashMap<i64, ArchiveCardExtras> = HashMap::new();
        if archives.is_empty() {
            return out;
        }
        // 每张卡都先占一个空条目，调用方就能区分“批量查询结果为空”和
        // “根本没有这张卡的批量数据”，避免再逐卡回查。
        for (id, _) in archives {
            out.entry(*id).or_default();
        }
        let conn = self.read();

        let ids = archives
            .iter()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT archive_id, last_index, updated_at FROM progress
             WHERE archive_id IN ({ids})"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            }) {
                for (id, last_index, updated_at) in rows.flatten() {
                    out.entry(id).or_default().progress = Some((last_index, updated_at));
                }
            }
        }

        // 每个分支必须包一层 SELECT：SQLite 的复合查询只允许最外层写
        // ORDER BY/LIMIT，直接拼 UNION ALL 会让整条语句准备失败，
        // 多压缩包时所有卡片都拿不到预览条目。分块还能避开 SQLite
        // 默认 500 个复合 SELECT 的上限（500 张卡再加精选卡就是 501）。
        const PREVIEW_CHUNK: usize = 100;
        for chunk in archives.chunks(PREVIEW_CHUNK) {
            let mut preview_sql = Vec::with_capacity(chunk.len());
            for (id, _) in chunk {
                preview_sql.push(format!(
                    "SELECT * FROM (
                        SELECT archive_id, idx, name, size, is_image, width, height, mtime
                        FROM archive_entries WHERE archive_id = {id} AND is_image = 1
                        ORDER BY idx ASC LIMIT 8
                     )"
                ));
            }
            let Ok(mut stmt) = conn.prepare(&preview_sql.join(" UNION ALL ")) else {
                continue;
            };
            let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    ArchiveEntryView {
                        index: row.get(1)?,
                        name: row.get(2)?,
                        size: row.get(3)?,
                        is_image: row.get::<_, i64>(4)? != 0,
                        width: row.get(5)?,
                        height: row.get(6)?,
                        mtime: row.get(7)?,
                    },
                ))
            }) else {
                continue;
            };
            for (id, entry) in rows.flatten() {
                out.entry(id).or_default().preview.push(entry);
            }
        }

        let cover_pairs = archives
            .iter()
            .filter_map(|(id, cover)| cover.map(|idx| format!("({id}, {idx})")))
            .collect::<Vec<_>>();
        if !cover_pairs.is_empty() {
            // 500 张卡片时 OR 写法会让 SQLite 对 archive_entries 全表逐行
            // 评估 500 个条件；行值 IN 能直接走主键 (archive_id, idx)。
            if let Ok(mut stmt) = conn.prepare(&format!(
                "SELECT archive_id, width, height FROM archive_entries
                 WHERE (archive_id, idx) IN ({}) AND is_image = 1",
                cover_pairs.join(", ")
            )) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)? as u32,
                        row.get::<_, i64>(2)? as u32,
                    ))
                }) {
                    for (id, width, height) in rows.flatten() {
                        out.entry(id).or_default().cover_size = Some((width, height));
                    }
                }
            }
        }
        out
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
        want_count: bool,
    ) -> (Vec<ArchiveEntryView>, i64, bool) {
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
        let total: i64 = if want_count {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM archive_entries WHERE {where_sql}"),
                params_from_iter(params.clone()),
                |row| row.get(0),
            )
            .unwrap_or(0)
        } else {
            -1
        };
        let direction = if dir == Some("desc") { "DESC" } else { "ASC" };
        let order = match sort.unwrap_or("mtime") {
            "name" => format!("name COLLATE NOCASE {direction}, idx ASC"),
            "size" => format!("size {direction}, idx ASC"),
            // 压缩包条目只有 ZIP 修改时间；sort_mtime 把 0 归一成 -1，
            // 查询可以直接命中 (archive_id, is_image, sort_mtime, name, idx)。
            "mtime" | "taken_at" => format!(
                "sort_mtime {direction}, name COLLATE NOCASE ASC, idx ASC"
            ),
            _ => "name COLLATE NOCASE ASC, idx ASC".into(),
        };
        let sql = format!(
            "SELECT idx, name, size, is_image, width, height, mtime
             FROM archive_entries WHERE {where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
        );
        let mut all = params;
        all.push(SqlValue::Integer(limit.clamp(1, 500).saturating_add(1)));
        all.push(SqlValue::Integer(offset.max(0)));
        let mut stmt = match conn.prepare(&sql) {
            Ok(stmt) => stmt,
            Err(_) => return (Vec::new(), total, false),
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
        let mut entries = match rows {
            Ok(iter) => iter.flatten().collect::<Vec<_>>(),
            Err(_) => Vec::new(),
        };
        let has_more = entries.len() as i64 > limit.clamp(1, 500)
            || (want_count && offset.max(0) + (entries.len() as i64) < total);
        entries.truncate(limit.clamp(1, 500) as usize);
        (entries, total, has_more)
    }

    /// 计算“上次阅读条目”在当前排序下的位置，避免详情接口返回整包条目。
    /// 先取目标行的排序键，再数它前面有多少行；比窗口函数给整包条目
    /// 编号更省内存，也不需要为每一行建临时 B-Tree。
    pub fn archive_resume_position(
        &self,
        archive_id: i64,
        target_idx: i64,
        sort: Option<&str>,
        dir: Option<&str>,
    ) -> Option<i64> {
        let descending = dir == Some("desc");
        let op = if descending { ">" } else { "<" };
        let conn = self.read();
        let target = conn
            .query_row(
                "SELECT name, size, sort_mtime, idx
                 FROM archive_entries
                 WHERE archive_id = ?1 AND is_image = 1 AND idx = ?2",
                params![archive_id, target_idx],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()?;
        let (target_name, target_size, target_sort_mtime, target_idx) = target;
        let (sql, args): (String, Vec<SqlValue>) = match sort.unwrap_or("mtime") {
            "name" => (
                format!(
                    "SELECT COUNT(*) FROM archive_entries b
                     WHERE b.archive_id = ?1 AND b.is_image = 1
                       AND (b.name COLLATE NOCASE {op} ?2
                            OR (b.name COLLATE NOCASE = ?2 AND b.idx < ?3))"
                ),
                vec![
                    SqlValue::Integer(archive_id),
                    SqlValue::Text(target_name),
                    SqlValue::Integer(target_idx),
                ],
            ),
            "size" => (
                format!(
                    "SELECT COUNT(*) FROM archive_entries b
                     WHERE b.archive_id = ?1 AND b.is_image = 1
                       AND (b.size {op} ?2 OR (b.size = ?2 AND b.idx < ?3))"
                ),
                vec![
                    SqlValue::Integer(archive_id),
                    SqlValue::Integer(target_size),
                    SqlValue::Integer(target_idx),
                ],
            ),
            "mtime" | "taken_at" => (
                format!(
                    "SELECT COUNT(*) FROM archive_entries b
                     WHERE b.archive_id = ?1 AND b.is_image = 1
                       AND (b.sort_mtime {op} ?2
                            OR (b.sort_mtime = ?2
                                AND (b.name COLLATE NOCASE < ?3
                                     OR (b.name COLLATE NOCASE = ?3 AND b.idx < ?4))))"
                ),
                vec![
                    SqlValue::Integer(archive_id),
                    SqlValue::Integer(target_sort_mtime),
                    SqlValue::Text(target_name),
                    SqlValue::Integer(target_idx),
                ],
            ),
            _ => (
                "SELECT COUNT(*) FROM archive_entries b
                 WHERE b.archive_id = ?1 AND b.is_image = 1
                   AND (b.name COLLATE NOCASE < ?2
                        OR (b.name COLLATE NOCASE = ?2 AND b.idx < ?3))"
                    .into(),
                vec![
                    SqlValue::Integer(archive_id),
                    SqlValue::Text(target_name),
                    SqlValue::Integer(target_idx),
                ],
            ),
        };
        conn.query_row(&sql, params_from_iter(args), |row| row.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// 压缩包阅读页只查当前页条目是否收藏，避免每次翻页加载整包收藏。
    pub fn favorite_archive_entry_indices_subset(
        &self,
        archive_id: i64,
        indices: &[i64],
    ) -> Vec<i64> {
        if indices.is_empty() {
            return Vec::new();
        }
        let keys = indices
            .iter()
            .map(|idx| format!("archive:{}:{}", archive_id, idx))
            .collect::<Vec<_>>();
        let placeholders = std::iter::repeat("?")
            .take(keys.len())
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<SqlValue> = keys
            .iter()
            .map(|key| SqlValue::Text(key.clone()))
            .collect();
        let conn = self.read();
        let mut stmt = match conn.prepare(&format!(
            "SELECT ci.item_key FROM collection_items ci
             JOIN collections c ON c.id = ci.collection_id
             WHERE c.kind = 'favorite' AND ci.item_key IN ({placeholders})"
        )) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params_from_iter(params), |row| row.get::<_, String>(0));
        rows.map(|rows| {
            rows.flatten()
                .filter_map(|key| key.rsplit(':').next()?.parse::<i64>().ok())
                .collect()
        })
        .unwrap_or_default()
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
        let conn = self.read();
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

    /// 首页/扫描摘要计数。三个媒体计数合并为一条覆盖索引聚合，
    /// 避免每次 summary 都分别扫三遍 media。
    pub fn counts(&self) -> (i64, i64, i64, i64) {
        let conn = self.read();
        let (photos, videos, live): (i64, i64, i64) = conn
            .query_row(
                "SELECT
                   COALESCE(SUM(CASE WHEN kind='image' AND is_live=0 THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN kind='video' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN is_live=1 THEN 1 ELSE 0 END), 0)
                 FROM media WHERE source='library' AND missing=0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap_or((0, 0, 0));
        let archives: i64 = conn
            .query_row("SELECT COUNT(*) FROM archives WHERE missing=0", [], |r| r.get(0))
            .unwrap_or(0);
        (photos, videos, live, archives)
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

    /// 主图库「收藏筛选」视图的总数。
    ///
    /// 用通用写法时，SQLite 要对 media 每一行执行一次相关 EXISTS；
    /// 12.5 万媒体实测约 119 ms。这里从收藏键反向 join 媒体（收藏通常只占
    /// 全库几个百分点），只需几千次主键点查，且不再依赖行数增长。
    pub fn favorite_library_count(&self) -> i64 {
        let conn = self.read();
        conn.query_row(
            "SELECT COUNT(DISTINCT m.id)
             FROM collection_items ci
             JOIN collections c ON c.id = ci.collection_id
             JOIN media m ON m.path = substr(ci.item_key, 7)
             WHERE c.kind = 'favorite'
               AND ci.item_key LIKE 'media:%'
               AND m.source = 'library' AND m.missing = 0",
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

#[cfg(test)]
mod tests {
    use super::{ArchiveEntryRow, Db};

    #[test]
    fn archive_card_extras_reads_preview_and_cover_for_multiple_archives() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-card-extras-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db = Db::open(&base.join("gallery.db")).unwrap();
        let mut specs = Vec::new();
        for i in 1..=3i64 {
            db.upsert_archive(
                &format!(r"D:\bench\archive_{i}.zip"),
                &format!("archive_{i}.zip"),
                1000 + i,
                1700000000 + i,
                &format!("{i:064x}"),
            )
            .unwrap();
            let entries = (0..10)
                .map(|idx| ArchiveEntryRow {
                    idx,
                    name: format!("{idx:03}.jpg"),
                    size: 100 + idx,
                    crc: Some(0),
                    is_image: true,
                    width: 1920,
                    height: 1080,
                    mtime: 1700000000,
                })
                .collect::<Vec<_>>();
            db.replace_archive_entries(i, &entries, 10, 10, Some(0))
                .unwrap();
            specs.push((i, Some(0)));
        }

        let extras = db.archive_card_extras(&specs);
        for (id, _) in &specs {
            let card = extras.get(id).expect("每张卡都要有批量结果");
            assert_eq!(card.preview.len(), 8, "多压缩包 UNION 不能丢预览");
            assert_eq!(card.preview[0].index, 0);
            assert_eq!(card.cover_size, Some((1920, 1080)));
        }

        let archive = db.archive_by_id(1).unwrap();
        assert_eq!(archive.cache_ready, -1);
        assert_eq!(archive.cover_ready, 0);
        db.set_archive_cache_ready(1, true).unwrap();
        db.update_archive_card_flags(&[
            (1, None, Some(true)),
            (2, Some(true), Some(false)),
        ]);
        assert_eq!(db.archive_by_id(1).unwrap().cache_ready, 1);
        assert_eq!(db.archive_by_id(1).unwrap().cover_ready, 1);
        assert_eq!(db.archive_by_id(2).unwrap().cache_ready, 1);
        db.clear_archive_card_flags();
        assert_eq!(db.archive_by_id(2).unwrap().cover_ready, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn upsert_archive_returns_id_and_keeps_it_on_conflict() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-upsert-archive-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db = Db::open(&base.join("gallery.db")).unwrap();

        let first = db
            .upsert_archive(r"D:\bench\a.zip", "a.zip", 10, 100, "fp1")
            .unwrap();
        let second = db
            .upsert_archive(r"D:\bench\a.zip", "a.zip", 20, 200, "fp2")
            .unwrap();
        assert_eq!(first, second, "同一路径的冲突更新应返回原 id");

        let archive = db.archive_by_id(first).unwrap();
        assert_eq!(archive.size, 20);
        assert_eq!(archive.fingerprint, "fp2");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn favorite_library_count_only_counts_existing_library_rows() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-fav-view-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db = Db::open(&base.join("gallery.db")).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            for (path, source, missing) in [
                (r"D:\lib\a.jpg", "library", 0),
                (r"D:\lib\b.jpg", "library", 0),
                (r"D:\lib\gone.jpg", "library", 1),
                (r"D:\fav\a.jpg", "favorite", 0),
            ] {
                conn.execute(
                    "INSERT INTO media(path, source, name, folder, kind, is_live, size, mtime,
                        mtime_ns, created_at, width, height, duration, orientation, local_day,
                        local_hour, thumb_key, missing)
                     VALUES(?1, ?2, 'x.jpg', 'D:\\', 'image', 0, 1, 1700000000, 0,
                        1700000000, 10, 10, 0, 0, '2024-01-01', 1, 'k', ?3)",
                    rusqlite::params![path, source, missing],
                )
                .unwrap();
            }
        }
        // 两条有效收藏、一条指向缺失记录、一条收藏副本自身的键。
        for key in [
            r"media:D:\lib\a.jpg",
            r"media:D:\lib\b.jpg",
            r"media:D:\lib\gone.jpg",
            r"media:D:\fav\a.jpg",
        ] {
            db.set_favorite(key, true).unwrap();
        }
        // 重复收藏不应让总数翻倍。
        db.set_favorite(r"media:D:\lib\a.jpg", true).unwrap();
        assert_eq!(db.favorite_library_count(), 2);
        db.set_favorite(r"media:D:\lib\a.jpg", false).unwrap();
        assert_eq!(db.favorite_library_count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn normalize_legacy_paths_merges_slash_duplicates_and_migrates_refs() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-normalize-paths-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db = Db::open(&base.join("gallery.db")).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch(
                r#"
                INSERT INTO media(path, source, name, folder, kind, size, mtime, mtime_ns)
                VALUES
                    ('D:\lib\a.jpg', 'library', 'a.jpg', 'D:\lib', 'image', 10, 1700000000, 1),
                    ('D:/lib/a.jpg', 'library', 'a.jpg', 'D:/lib', 'image', 10, 1700000000, 1),
                    ('D:/lib/b.jpg', 'library', 'b.jpg', 'D:/lib', 'image', 20, 1700000000, 1);
                INSERT INTO media_name_aliases(path, name)
                VALUES ('D:/lib/a.jpg', '旧别名A'), ('D:/lib/b.jpg', '旧别名B');
                INSERT INTO archives(path, name, size, mtime, fingerprint)
                VALUES ('D:\lib\pack.zip', 'pack.zip', 100, 1700000000, 'fp'),
                       ('D:/lib/pack.zip', 'pack.zip', 100, 1700000000, 'fp');
                INSERT INTO archive_entries(archive_id, idx, name)
                SELECT id, 0, '1.jpg' FROM archives WHERE path = 'D:/lib/pack.zip';
                "#,
            )
            .unwrap();
        }
        db.set_favorite(r"media:D:/lib/a.jpg", true).unwrap();
        db.touch_recent(r"media:D:/lib/a.jpg");

        let report = db.normalize_legacy_paths().unwrap();
        assert_eq!(report.media_normalized, 1);
        assert_eq!(report.media_merged, 1);
        assert_eq!(report.archives_normalized, 0);
        assert_eq!(report.archives_merged, 1);
        assert!(report.references >= 4);

        {
            let conn = db.conn.lock().unwrap();
            let media_count: i64 = conn
                .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
                .unwrap();
            assert_eq!(media_count, 2);
            let slash_rows: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM media WHERE instr(path, '/') > 0 OR instr(folder, '/') > 0",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(slash_rows, 0);
            let b_folder: String = conn
                .query_row(
                    r"SELECT folder FROM media WHERE path = 'D:\lib\b.jpg'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(b_folder, r"D:\lib");
            let alias_a: String = conn
                .query_row(
                    r"SELECT name FROM media_name_aliases WHERE path = 'D:\lib\a.jpg'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(alias_a, "旧别名A");
            let alias_b: String = conn
                .query_row(
                    r"SELECT name FROM media_name_aliases WHERE path = 'D:\lib\b.jpg'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(alias_b, "旧别名B");
            let archive_count: i64 = conn
                .query_row("SELECT COUNT(*) FROM archives", [], |r| r.get(0))
                .unwrap();
            assert_eq!(archive_count, 1);
            let keeper_id: i64 = conn
                .query_row(
                    r"SELECT id FROM archives WHERE path = 'D:\lib\pack.zip'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let entry_keeper: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM archive_entries WHERE archive_id = ?1",
                    [keeper_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(entry_keeper >= 1);
            let fav_count: i64 = conn
                .query_row(
                    r"SELECT COUNT(*) FROM collection_items WHERE item_key = 'media:D:\lib\a.jpg'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(fav_count, 1);
            let recent_count: i64 = conn
                .query_row(
                    r"SELECT COUNT(*) FROM recent WHERE item_key = 'media:D:\lib\a.jpg'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(recent_count, 1);
        }

        let again = db.normalize_legacy_paths().unwrap();
        assert_eq!(again.media_normalized + again.media_merged, 0);
        assert_eq!(again.archives_normalized + again.archives_merged, 0);
        assert_eq!(again.references, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn migrates_legacy_media_live_columns() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-live-migrate-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db_path = base.join("gallery.db");
        // 手动建一张旧的 media 表：没有 live_len / live_checked 列。
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE media (
                    id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, source TEXT NOT NULL,
                    name TEXT NOT NULL, folder TEXT NOT NULL, kind TEXT NOT NULL,
                    is_live INTEGER NOT NULL DEFAULT 0, live_kind TEXT, live_path TEXT,
                    live_offset INTEGER, size INTEGER NOT NULL DEFAULT 0,
                    mtime INTEGER NOT NULL DEFAULT 0, mtime_ns INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL DEFAULT 0, width INTEGER NOT NULL DEFAULT 0,
                    height INTEGER NOT NULL DEFAULT 0, duration REAL, orientation INTEGER NOT NULL DEFAULT 0,
                    local_day TEXT NOT NULL DEFAULT '', local_hour TEXT NOT NULL DEFAULT '',
                    thumb_key TEXT, missing INTEGER NOT NULL DEFAULT 0, indexed_at TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media(path, source, name, folder, kind, is_live, live_kind, live_offset)
                 VALUES('D:\\a.jpg','library','a.jpg','D:\\','image',1,'motion_photo',100)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media(path, source, name, folder, kind, is_live)
                 VALUES('D:\\b.jpg','library','b.jpg','D:\\','image',0)",
                [],
            )
            .unwrap();
        }
        // 打开时自动迁移补列。
        let db = Db::open(&db_path).unwrap();
        assert!(db.live_checked(r"D:\a.jpg")); // 已是实况图 → 视为检测过
        assert!(!db.live_checked(r"D:\b.jpg")); // 普通图 → 等待扫描补检
        // 迁移后写入完整实况信息应成功。
        db.set_live_info(r"D:\b.jpg", "embedded_mp4", 512, Some(2048), None)
            .unwrap();
        assert!(db.live_checked(r"D:\b.jpg"));
        let info = db.media_live_info(2).unwrap();
        assert_eq!(info.kind, crate::live::LiveKind::EmbeddedMp4);
        assert_eq!(info.video_offset, 512);
        assert_eq!(info.video_len, Some(2048));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preload_scan_index_includes_alias_and_live_checked() {
        let base = std::env::temp_dir().join(format!(
            "gallery-db-scan-index-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let db = Db::open(&base.join("gallery.db")).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch(
                "INSERT INTO media(path, source, name, folder, kind, size, mtime, mtime_ns, live_checked)
                 VALUES('D:\\p\\a.jpg','library','a.jpg','D:\\p','image',100,1700000000,123,1),
                       ('D:\\p\\b.jpg','library','b.jpg','D:\\p','image',200,1700000001,456,0);
                 INSERT INTO media_name_aliases(path, name) VALUES('D:\\p\\a.jpg','别名A');
                 INSERT INTO thumb_failures(thumb_key, failed_at) VALUES('badkey', 1700000000);",
            )
            .unwrap();
        }
        let index = db.all_media_for_scan().unwrap();
        assert_eq!(index.len(), 2);
        let a = index.get(r"D:\p\a.jpg").unwrap();
        assert_eq!(a.media.size, 100);
        assert_eq!(a.media.mtime_ns, 123);
        assert_eq!(a.name_alias.as_deref(), Some("别名A"));
        assert!(a.live_checked);
        let b = index.get(r"D:\p\b.jpg").unwrap();
        assert_eq!(b.name_alias, None);
        assert!(!b.live_checked);
        let failures = db.all_thumb_failures();
        assert_eq!(failures.get("badkey"), Some(&1700000000));
        db.clear_thumb_failure("badkey");
        assert!(db.all_thumb_failures().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
