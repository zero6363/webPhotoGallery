use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default, Debug)]
struct Stats {
    media_seen: usize,
    media_imported: usize,
    media_missing: usize,
    archives_seen: usize,
    archives_imported: usize,
    progress_imported: usize,
    favorites_imported: usize,
    scan_roots: Vec<String>,
    notes: Vec<String>,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("迁移失败: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut source_arg: Option<PathBuf> = None;
    let mut base_arg: Option<PathBuf> = None;
    let mut keep_missing = false;
    let mut write_config = true;
    let mut dry_run = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--source" => source_arg = args.next().map(PathBuf::from),
            "--base" => base_arg = args.next().map(PathBuf::from),
            "--keep-missing" => keep_missing = true,
            "--no-config" => write_config = false,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => anyhow::bail!("未知参数: {other}"),
        }
    }

    let source = source_arg.unwrap_or_else(|| PathBuf::from("."));
    let base = base_arg.context("必须用 --base 指定新数据目录，例如 --base D:\\GalleryData")?;
    if !dry_run {
        fs::create_dir_all(&base)
            .with_context(|| format!("创建新数据目录失败: {}", base.display()))?;
    }

    let source_dir = if source.is_dir() {
        source.clone()
    } else {
        source.parent().unwrap_or(Path::new(".")).to_path_buf()
    };

    let mut stats = Stats::default();
    let mut found = 0usize;

    let album = source_dir.join("album.db");
    if album.is_file() {
        found += 1;
        migrate_album(&album, &base, keep_missing, dry_run, &mut stats)?;
    }

    let gallery = source_dir.join("gallery.db");
    if gallery.is_file() {
        found += 1;
        migrate_photo_gallery(&gallery, &base, keep_missing, dry_run, &mut stats)?;
    }

    let gally = source_dir.join("gally.db");
    if gally.is_file() {
        found += 1;
        migrate_gally(&gally, &base, keep_missing, dry_run, &mut stats)?;
    }

    if found == 0 {
        anyhow::bail!(
            "在 {} 没有找到 album.db / gallery.db / gally.db",
            source_dir.display()
        );
    }

    if write_config {
        merge_config(&source_dir, &base, dry_run, &mut stats)?;
    }

    println!("\n迁移完成{}", if dry_run { "（预演，未写入）" } else { "" });
    println!("媒体：发现 {}，导入 {}，跳过不存在 {}", stats.media_seen, stats.media_imported, stats.media_missing);
    println!("压缩包：发现 {}，导入 {}", stats.archives_seen, stats.archives_imported);
    println!("阅读进度：{}，单图收藏：{}", stats.progress_imported, stats.favorites_imported);
    if !stats.scan_roots.is_empty() {
        println!("扫描目录：");
        for root in &stats.scan_roots {
            println!("  - {root}");
        }
    }
    for note in &stats.notes {
        println!("提示：{note}");
    }
    println!("新数据目录：{}", base.display());
    Ok(())
}

fn print_help() {
    println!(
        "gallery-migrate 0.1\n\n用法:\n  gallery-migrate --source <旧数据目录或db> --base <新数据目录> [选项]\n\n选项:\n  --keep-missing   连找不到源文件的旧记录也导入（默认跳过）\n  --no-config      不合并旧配置里的扫描目录\n  --dry-run        只统计，不写新数据库"
    );
}

fn open_readonly(path: &Path) -> Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("打开旧数据库失败: {}", path.display()))
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn migrate_album(
    path: &Path,
    base: &Path,
    keep_missing: bool,
    dry_run: bool,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(path)?;
    if !table_exists(&src, "photos") {
        stats.notes.push(format!("{} 没有 photos 表，已跳过", path.display()));
        return Ok(());
    }
    println!("读取旧相册数据库: {}", path.display());
    let target = if dry_run {
        None
    } else {
        Some(gallery_server::db::Db::open(&base.join("gallery.db"))?)
    };
    let mut rows = src.prepare(
        "SELECT file_path, file_name, dir, file_size, width, height, create_time
         FROM photos",
    )?;
    let mut iter = rows.query([])?;
    let mut tx = target.as_ref().map(|db| db.conn());
    if let Some(conn) = tx.as_mut() {
        conn.execute_batch("BEGIN IMMEDIATE")?;
    }
    while let Some(row) = iter.next()? {
        stats.media_seen += 1;
        let path: String = row.get(0)?;
        let name: String = row.get(1).unwrap_or_default();
        let old_dir: String = row.get(2).unwrap_or_default();
        let old_size: i64 = row.get(3).unwrap_or(0);
        let width: u32 = row.get::<_, i64>(4).unwrap_or(0).max(0) as u32;
        let height: u32 = row.get::<_, i64>(5).unwrap_or(0).max(0) as u32;
        let create_time: String = row.get(6).unwrap_or_default();
        let p = Path::new(&path);
        let exists = p.is_file();
        if !exists && !keep_missing {
            stats.media_missing += 1;
            continue;
        }
        let meta = fs::metadata(p).ok();
        let size = meta.as_ref().map(|m| m.len() as i64).unwrap_or(old_size);
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or_else(|| parse_datetime(&create_time).unwrap_or(0));
        let folder = p
            .parent()
            .map(path_string)
            .filter(|s| !s.is_empty())
            .unwrap_or(old_dir);
        let file_name = if name.is_empty() {
            p.file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            name
        };
        if let Some(conn) = tx.as_mut() {
            insert_media(
                conn,
                &path,
                &file_name,
                &folder,
                kind_for(&path),
                false,
                None,
                None,
                None,
                size,
                mtime,
                normalize_datetime(&create_time),
                width,
                height,
                None,
                if exists { 0 } else { 1 },
            )?;
        }
        stats.media_imported += 1;
    }
    drop(iter);
    drop(rows);
    if let Some(conn) = tx.as_mut() {
        conn.execute_batch("COMMIT")?;
    }
    Ok(())
}

fn migrate_photo_gallery(
    path: &Path,
    base: &Path,
    keep_missing: bool,
    dry_run: bool,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(path)?;
    if !table_exists(&src, "media") {
        return Ok(());
    }
    let cols: Vec<String> = src
        .prepare("PRAGMA table_info(media)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<_, _>>()?;
    if !cols.iter().any(|c| c == "type") || cols.iter().any(|c| c == "kind") {
        return Ok(());
    }
    println!("读取旧版 webPhotoGallery 数据库: {}", path.display());
    let target = if dry_run {
        None
    } else {
        Some(gallery_server::db::Db::open(&base.join("gallery.db"))?)
    };
    let mut stmt = src.prepare(
        "SELECT path, name, folder, type, is_live, live_kind, live_path, live_offset,
                size, mtime, taken_at, width, height, duration
         FROM media",
    )?;
    let mut iter = stmt.query([])?;
    let mut tx = target.as_ref().map(|db| db.conn());
    if let Some(conn) = tx.as_mut() {
        conn.execute_batch("BEGIN IMMEDIATE")?;
    }
    while let Some(row) = iter.next()? {
        stats.media_seen += 1;
        let path: String = row.get(0)?;
        let exists = Path::new(&path).is_file();
        if !exists && !keep_missing {
            stats.media_missing += 1;
            continue;
        }
        let name: String = row.get(1).unwrap_or_default();
        let folder: String = row.get(2).unwrap_or_default();
        let kind: String = row.get(3).unwrap_or_else(|_| "image".into());
        let is_live: bool = row.get::<_, i64>(4).unwrap_or(0) != 0;
        let live_kind: Option<String> = row.get(5).ok();
        let live_path: Option<String> = row.get(6).ok();
        let live_offset: Option<i64> = row.get(7).ok();
        let size: i64 = row.get(8).unwrap_or(0);
        let mtime: i64 = row.get::<_, f64>(9).unwrap_or(0.0) as i64;
        let taken_at: Option<String> = row.get(10).ok();
        let width: u32 = row.get::<_, i64>(11).unwrap_or(0).max(0) as u32;
        let height: u32 = row.get::<_, i64>(12).unwrap_or(0).max(0) as u32;
        let duration: Option<f64> = row.get(13).ok();
        if let Some(conn) = tx.as_mut() {
            insert_media(
                conn,
                &path,
                &name,
                &folder,
                &kind,
                is_live,
                live_kind.as_deref(),
                live_path.as_deref(),
                live_offset,
                size,
                mtime,
                taken_at,
                width,
                height,
                duration,
                if exists { 0 } else { 1 },
            )?;
        }
        stats.media_imported += 1;
    }
    drop(iter);
    drop(stmt);
    if let Some(conn) = tx.as_mut() {
        conn.execute_batch("COMMIT")?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_media(
    conn: &Connection,
    path: &str,
    name: &str,
    folder: &str,
    kind: &str,
    is_live: bool,
    live_kind: Option<&str>,
    live_path: Option<&str>,
    live_offset: Option<i64>,
    size: i64,
    mtime: i64,
    taken_at: Option<String>,
    width: u32,
    height: u32,
    duration: Option<f64>,
    missing: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO media(path, name, folder, kind, is_live, live_kind, live_path, live_offset,
                           size, mtime, taken_at, width, height, duration, thumb_key,
                           local_day, local_hour, missing, indexed_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,NULL,
                date(?10, 'unixepoch', 'localtime'),
                strftime('%Y-%m-%dT%H', ?10, 'unixepoch', 'localtime'), ?15,?16)
         ON CONFLICT(path) DO NOTHING",
        params![
            path,
            name,
            folder,
            kind,
            if is_live { 1 } else { 0 },
            live_kind,
            live_path,
            live_offset,
            size,
            mtime,
            taken_at,
            width,
            height,
            duration,
            missing,
            gallery_server::util::now_local_string(),
        ],
    )?;
    Ok(())
}

fn migrate_gally(
    path: &Path,
    base: &Path,
    keep_missing: bool,
    dry_run: bool,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(path)?;
    if !table_exists(&src, "archives") {
        return Ok(());
    }
    println!("读取旧版 Gally 数据库: {}", path.display());
    let target = if dry_run {
        None
    } else {
        Some(gallery_server::db::Db::open(&base.join("gallery.db"))?)
    };
    let mut stmt = src.prepare("SELECT id, path, name, size, image_count FROM archives")?;
    let mut iter = stmt.query([])?;
    let mut tx = target.as_ref().map(|db| db.conn());
    if let Some(conn) = tx.as_mut() {
        conn.execute_batch("BEGIN IMMEDIATE")?;
    }
    let mut id_map: Vec<(String, i64)> = Vec::new();
    while let Some(row) = iter.next()? {
        stats.archives_seen += 1;
        let old_id: String = row.get(0)?;
        let path: String = row.get(1)?;
        let name: String = row.get(2).unwrap_or_default();
        let size: i64 = row.get(3).unwrap_or(0);
        let exists = Path::new(&path).is_file();
        if !exists && !keep_missing {
            continue;
        }
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(conn) = tx.as_mut() {
            let fingerprint = format!(
                "migrated:{}",
                gallery_server::util::sha256_hex(&path)
            );
            conn.execute(
                "INSERT INTO archives(path, name, size, mtime, fingerprint, entry_count, image_count, indexed_at, missing, cache_ready, cover_ready)
                 VALUES(?1,?2,?3,?4,?5,-1,0,NULL,?6,-1,-1)
                 ON CONFLICT(path) DO NOTHING",
                params![
                    path,
                    name,
                    size,
                    mtime,
                    fingerprint,
                    if exists { 0 } else { 1 },
                ],
            )?;
            if let Ok(new_id) = conn.query_row(
                "SELECT id FROM archives WHERE path=?1",
                [&path],
                |r| r.get::<_, i64>(0),
            ) {
                id_map.push((old_id, new_id));
                stats.archives_imported += 1;
            }
        } else {
            stats.archives_imported += 1;
        }
    }
    drop(iter);
    drop(stmt);

    if let Some(conn) = tx.as_mut() {
        if table_exists(&src, "progress") {
            if let Ok(mut pstmt) =
                src.prepare("SELECT archive_id, last_index, updated_at FROM progress")
            {
                if let Ok(mut prows) = pstmt.query([]) {
                    while let Ok(Some(row)) = prows.next() {
                        let old_id: String = row.get(0).unwrap_or_default();
                        let last_index: i64 = row.get(1).unwrap_or(0);
                        let updated_at: String = row.get(2).unwrap_or_default();
                        if let Some((_, new_id)) = id_map.iter().find(|(old, _)| *old == old_id) {
                            conn.execute(
                                "INSERT INTO progress(archive_id, last_index, updated_at)
                                 VALUES(?1,?2,?3)
                                 ON CONFLICT(archive_id) DO UPDATE SET last_index=excluded.last_index, updated_at=excluded.updated_at",
                                params![new_id, last_index, updated_at],
                            )?;
                            stats.progress_imported += 1;
                        }
                    }
                }
            }
        }

        if table_exists(&src, "fav_images") {
            conn.execute(
                "INSERT INTO collections(name, kind, created_at) VALUES('Gally 收藏','favorite',?1)
                 ON CONFLICT(name) DO NOTHING",
                [gallery_server::util::now_local_string()],
            )?;
            let collection_id: i64 = conn.query_row(
                "SELECT id FROM collections WHERE name='Gally 收藏'",
                [],
                |r| r.get(0),
            )?;
            if let Ok(mut fstmt) =
                src.prepare("SELECT archive_id, img_index, added_at FROM fav_images")
            {
                if let Ok(mut frows) = fstmt.query([]) {
                    while let Ok(Some(row)) = frows.next() {
                        let old_id: String = row.get(0).unwrap_or_default();
                        let img_index: i64 = row.get(1).unwrap_or(0);
                        let added_at: String = row.get(2).unwrap_or_default();
                        if let Some((_, new_id)) = id_map.iter().find(|(old, _)| *old == old_id) {
                            conn.execute(
                                "INSERT OR IGNORE INTO collection_items(collection_id, item_key, kind, added_at)
                                 VALUES(?1,?2,'image',?3)",
                                params![
                                    collection_id,
                                    format!("archive:{new_id}:{img_index}"),
                                    added_at
                                ],
                            )?;
                            stats.favorites_imported += 1;
                        }
                    }
                }
            }
        }
        conn.execute_batch("COMMIT")?;
    }
    Ok(())
}

fn merge_config(source_dir: &Path, base: &Path, dry_run: bool, stats: &mut Stats) -> Result<()> {
    let mut roots: Vec<String> = Vec::new();
    let cfg_path = source_dir.join("config.json");
    if let Ok(raw) = fs::read_to_string(&cfg_path) {
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = value.get("SCAN_PATHS").and_then(|v| v.as_array()) {
                roots.extend(arr.iter().filter_map(|v| v.as_str().map(str::to_string)));
            }
            if let Some(arr) = value.get("scan_roots").and_then(|v| v.as_array()) {
                roots.extend(arr.iter().filter_map(|v| v.as_str().map(str::to_string)));
            }
        }
    }
    if roots.is_empty() {
        if let Ok(text) = fs::read_to_string(source_dir.join("dirs.txt")) {
            roots.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                    .map(str::to_string),
            );
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|r| seen.insert(r.to_lowercase()));
    stats.scan_roots = roots.clone();
    if roots.is_empty() || dry_run {
        return Ok(());
    }
    let mut cfg = gallery_server::config::Config::load_or_create(base)?;
    for root in roots {
        if !cfg.scan_roots.iter().any(|r| r.eq_ignore_ascii_case(&root)) {
            cfg.scan_roots.push(root);
        }
    }
    cfg.save(base)?;
    Ok(())
}

fn kind_for(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "mp4" | "mov" | "m4v" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "ts" | "mts" | "m2ts"
    ) {
        "video"
    } else {
        "image"
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn parse_datetime(value: &str) -> Option<i64> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|dt| dt.and_utc().timestamp())
}

fn normalize_datetime(value: &str) -> Option<String> {
    let cleaned = value.trim().replace('T', " ");
    if cleaned.len() >= 19 {
        Some(cleaned[..19].to_string())
    } else if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}
