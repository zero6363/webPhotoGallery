use anyhow::{anyhow, Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

/// filehash.db 中的一条文件记录。
///
/// 这个库由外部扫描工具维护，`rel_path` 是相对于扫描根目录的路径。
#[derive(Debug, Clone)]
pub struct IndexRecord {
    pub rel_path: String,
    pub size: i64,
    pub mtime: f64,
    pub sha256: Option<String>,
}

/// 读取扫描根目录下的 filehash.db。
///
/// 返回 `Ok(None)` 表示没有这个文件；返回 `Ok(Some(records))` 表示
/// 外部索引可用，调用方应把它当作该目录的完整文件清单。
pub fn read(root: &Path) -> Result<Option<Vec<IndexRecord>>> {
    let db_path = root.join("filehash.db");
    if !db_path.is_file() {
        return Ok(None);
    }

    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("打开外部索引失败: {}", db_path.display()))?;
    conn.busy_timeout(Duration::from_secs(2))?;

    let table: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name='file_records'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if table.is_none() {
        return Err(anyhow!("filehash.db 缺少 file_records 表"));
    }

    let mut columns = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(file_records)")?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for name in names.flatten() {
            columns.insert(name.to_ascii_lowercase());
        }
    }
    if !columns.contains("rel_path") {
        return Err(anyhow!("filehash.db 的 file_records 表缺少 rel_path 字段"));
    }

    let size_expr = if columns.contains("file_size") {
        "file_size"
    } else {
        "NULL"
    };
    let mtime_expr = if columns.contains("mtime") { "mtime" } else { "NULL" };
    let sha_expr = if columns.contains("sha256") { "sha256" } else { "NULL" };
    let where_sql = if columns.contains("status") {
        "WHERE COALESCE(status, 'active') = 'active'"
    } else {
        ""
    };
    let sql = format!(
        "SELECT rel_path, {size_expr}, {mtime_expr}, {sha_expr}
         FROM file_records {where_sql}
         ORDER BY rel_path COLLATE NOCASE"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(IndexRecord {
            rel_path: row.get(0)?,
            size: row.get::<_, Option<i64>>(1)?.unwrap_or(0).max(0),
            mtime: row.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
            sha256: row.get(3)?,
        })
    })?;
    let records = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(records))
}

#[cfg(test)]
mod tests {
    use super::read;
    use rusqlite::Connection;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn reads_active_file_records() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gallery-filehash-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("filehash.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE file_records (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    rel_path TEXT NOT NULL,
                    sha256 TEXT,
                    file_size INTEGER,
                    mtime REAL,
                    status TEXT DEFAULT 'active'
                );
                INSERT INTO file_records (rel_path, sha256, file_size, mtime, status)
                VALUES ('a/photo.jpg', 'abc', 123, 100.5, 'active');
                INSERT INTO file_records (rel_path, file_size, mtime, status)
                VALUES ('old.png', 10, 20, 'deleted');",
            )
            .unwrap();
        }

        let records = read(&dir).unwrap().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].rel_path, "a/photo.jpg");
        assert_eq!(records[0].size, 123);
        assert_eq!(records[0].mtime, 100.5);
        assert_eq!(records[0].sha256.as_deref(), Some("abc"));
        let _ = fs::remove_dir_all(&dir);
    }
}
