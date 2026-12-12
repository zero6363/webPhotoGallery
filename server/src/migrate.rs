use crate::config::Config;
use crate::db::Db;
use crate::util;
use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Stats {
    pub media_seen: usize,
    pub media_imported: usize,
    pub media_existing: usize,
    pub media_missing: usize,
    pub archives_seen: usize,
    pub archives_imported: usize,
    pub archives_existing: usize,
    pub thumbs_moved: usize,
    pub thumbs_failed: usize,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OldConfigInfo {
    pub path: String,
    pub database: Option<String>,
    pub thumbnail_dir: Option<String>,
    pub scan_roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatabaseInfo {
    pub kind: String,
    pub path: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Preview {
    pub source: String,
    pub config: Option<OldConfigInfo>,
    pub databases: Vec<DatabaseInfo>,
    pub media_count: usize,
    pub archive_count: usize,
    pub thumb_count: usize,
    pub thumb_dirs: Vec<String>,
    pub scan_roots: Vec<String>,
    pub notes: Vec<String>,
    pub target_base: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub running: bool,
    pub phase: String,
    pub message: String,
    pub error: Option<String>,
    pub source: String,
    pub target: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub stats: Stats,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub source: PathBuf,
    pub thumb_dir: Option<PathBuf>,
    pub keep_missing: bool,
    pub move_thumbnails: bool,
    pub merge_scan_roots: bool,
}

fn source_dir(source: &Path) -> PathBuf {
    if source.is_dir() {
        source.to_path_buf()
    } else {
        source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    }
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

fn table_count(conn: &Connection, table: &str) -> usize {
    if !table_exists(conn, table) {
        return 0;
    }
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
        r.get::<_, i64>(0)
    })
    .unwrap_or(0)
    .max(0) as usize
}

fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .collect::<HashSet<_>>();
    Ok(names)
}

fn column_or(cols: &HashSet<String>, name: &str, fallback: &str) -> String {
    if cols.contains(name) {
        name.to_string()
    } else {
        fallback.to_string()
    }
}

fn path_key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

fn json_get_ci<'a>(value: &'a serde_json::Value, names: &[&str]) -> Option<&'a serde_json::Value> {
    let obj = value.as_object()?;
    for (key, value) in obj {
        if names.iter().any(|name| key.eq_ignore_ascii_case(name)) {
            return Some(value);
        }
    }
    None
}

fn json_string_ci(value: &serde_json::Value, names: &[&str]) -> Option<String> {
    json_get_ci(value, names)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn json_strings_ci(value: &serde_json::Value, names: &[&str]) -> Vec<String> {
    json_get_ci(value, names)
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn resolve_config_path(config_dir: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        config_dir.join(path)
    }
}

fn old_config_candidates(source: &Path) -> Vec<PathBuf> {
    if source.is_file() {
        let is_json = source
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        return if is_json {
            vec![source.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    ["config.json", "Config.json"]
        .iter()
        .map(|name| source.join(name))
        .filter(|path| path.is_file())
        .collect()
}

fn load_old_config(source: &Path) -> Option<OldConfigInfo> {
    for path in old_config_candidates(source) {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let database = json_string_ci(
            &value,
            &["DB_PATH", "db_path", "database", "database_path"],
        )
        .map(|v| resolve_config_path(config_dir, &v).to_string_lossy().to_string());
        let thumbnail_dir = json_string_ci(
            &value,
            &[
                "THUMBNAIL_DIR",
                "thumbnail_dir",
                "thumb_dir",
                "thumbs_dir",
                "thumbnails",
            ],
        )
        .map(|v| resolve_config_path(config_dir, &v).to_string_lossy().to_string());

        let mut scan_roots: Vec<String> = json_strings_ci(
            &value,
            &["SCAN_PATHS", "scan_roots", "scan_paths"],
        )
        .into_iter()
        .map(|v| resolve_config_path(config_dir, &v).to_string_lossy().to_string())
        .collect();
        if scan_roots.is_empty() {
            let paths_file = json_string_ci(&value, &["paths_file", "PATHS_FILE"])
                .unwrap_or_else(|| "paths.txt".to_string());
            let paths_path = resolve_config_path(config_dir, &paths_file);
            if let Ok(text) = fs::read_to_string(paths_path) {
                scan_roots.extend(
                    text.lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        .map(|line| {
                            resolve_config_path(config_dir, line)
                                .to_string_lossy()
                                .to_string()
                        }),
                );
            }
        }

        if database.is_none() && thumbnail_dir.is_none() && scan_roots.is_empty() {
            continue;
        }
        let mut seen = HashSet::new();
        scan_roots.retain(|root| seen.insert(root.to_lowercase()));
        return Some(OldConfigInfo {
            path: path.display().to_string(),
            database,
            thumbnail_dir,
            scan_roots,
        });
    }
    None
}

fn db_kind(path: &Path) -> Option<(&'static str, usize)> {
    let conn = open_readonly(path).ok()?;
    if table_exists(&conn, "photos") {
        return Some(("album", table_count(&conn, "photos")));
    }
    if table_exists(&conn, "media") {
        return Some(("gallery", table_count(&conn, "media")));
    }
    if table_exists(&conn, "archives") {
        return Some(("gally", table_count(&conn, "archives")));
    }
    None
}

fn scan_roots_from_dir(dir: &Path) -> Vec<String> {
    let mut roots = Vec::new();
    if let Ok(raw) = fs::read_to_string(dir.join("config.json")) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
            roots.extend(
                json_strings_ci(&value, &["SCAN_PATHS", "scan_roots", "scan_paths"])
                    .into_iter()
                    .map(|root| {
                        resolve_config_path(dir, &root)
                            .to_string_lossy()
                            .to_string()
                    }),
            );
        }
    }
    for name in ["paths.txt", "dirs.txt"] {
        if let Ok(text) = fs::read_to_string(dir.join(name)) {
            roots.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                    .map(|line| {
                        resolve_config_path(dir, line)
                            .to_string_lossy()
                            .to_string()
                    }),
            );
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|root| seen.insert(root.to_lowercase()));
    roots
}

fn thumbnail_dirs(
    source: &Path,
    extra: Option<&Path>,
    config_thumb: Option<&Path>,
) -> Vec<PathBuf> {
    let dir = source_dir(source);
    let mut candidates = Vec::new();
    if let Some(extra) = extra {
        candidates.push(extra.to_path_buf());
    }
    if let Some(config_thumb) = config_thumb {
        candidates.push(config_thumb.to_path_buf());
    }
    candidates.extend([
        dir.join("thumbnails"),
        dir.join("cache").join("thumbs"),
        dir.join("thumbs"),
    ]);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for path in candidates {
        if path.is_dir() {
            let key = path_key(&path);
            if seen.insert(key) {
                out.push(path);
            }
        }
    }
    out
}

#[derive(Default)]
struct Discovery {
    config: Option<OldConfigInfo>,
    album: Vec<PathBuf>,
    gallery: Vec<PathBuf>,
    gally: Vec<PathBuf>,
    thumb_dirs: Vec<PathBuf>,
    scan_roots: Vec<String>,
    notes: Vec<String>,
    db_seen: HashSet<String>,
}

fn add_db(discovery: &mut Discovery, path: &Path, from_config: bool) {
    if !path.is_file() {
        if from_config {
            discovery
                .notes
                .push(format!("旧配置中的数据库不存在: {}", path.display()));
        }
        return;
    }
    let key = path_key(path);
    if !discovery.db_seen.insert(key) {
        return;
    }
    match db_kind(path) {
        Some((kind, _)) => match kind {
            "album" => discovery.album.push(path.to_path_buf()),
            "gallery" => discovery.gallery.push(path.to_path_buf()),
            "gally" => discovery.gally.push(path.to_path_buf()),
            _ => {}
        },
        None => discovery.notes.push(format!(
            "不是可识别的旧数据库，已跳过: {}",
            path.display()
        )),
    }
}

fn add_scan_root(discovery: &mut Discovery, root: String) {
    if root.trim().is_empty() {
        return;
    }
    if !discovery
        .scan_roots
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&root))
    {
        discovery.scan_roots.push(root);
    }
}

fn discover(source: &Path, extra_thumb: Option<&Path>) -> Result<Discovery> {
    if !source.exists() {
        return Err(anyhow!("旧数据路径不存在: {}", source.display()));
    }
    if let Some(extra) = extra_thumb {
        if !extra.is_dir() {
            return Err(anyhow!("旧缩略图目录不存在: {}", extra.display()));
        }
    }

    let dir = source_dir(source);
    let config = load_old_config(source);
    let mut discovery = Discovery::default();
    if let Some(info) = &config {
        if let Some(database) = info.database.as_deref() {
            add_db(&mut discovery, Path::new(database), true);
        }
        if let Some(thumb) = info.thumbnail_dir.as_deref() {
            let thumb = Path::new(thumb);
            if !thumb.is_dir() {
                discovery
                    .notes
                    .push(format!("旧配置中的缩略图目录不存在: {}", thumb.display()));
            }
        }
        for root in &info.scan_roots {
            add_scan_root(&mut discovery, root.clone());
        }
    }

    for name in ["album.db", "gallery.db", "gally.db"] {
        let path = dir.join(name);
        if path.is_file() {
            add_db(&mut discovery, &path, false);
        }
    }

    let config_thumb = config
        .as_ref()
        .and_then(|info| info.thumbnail_dir.as_deref())
        .map(PathBuf::from);
    discovery.thumb_dirs = thumbnail_dirs(source, extra_thumb, config_thumb.as_deref());
    for root in scan_roots_from_dir(&dir) {
        add_scan_root(&mut discovery, root);
    }
    discovery.config = config;
    Ok(discovery)
}

fn count_files(root: &Path) -> usize {
    let mut count = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                count += 1;
            }
        }
    }
    count
}

pub fn preview(source: &Path, thumb_dir: Option<&Path>) -> Result<Preview> {
    let discovery = discover(source, thumb_dir)?;
    let mut preview = Preview {
        source: source.display().to_string(),
        config: discovery.config,
        notes: discovery.notes,
        scan_roots: discovery.scan_roots,
        ..Default::default()
    };
    for path in discovery.album {
        if let Ok(conn) = open_readonly(&path) {
            let count = table_count(&conn, "photos");
            preview.media_count += count;
            preview.databases.push(DatabaseInfo {
                kind: "album".into(),
                path: path.display().to_string(),
                count,
            });
        }
    }
    for path in discovery.gallery {
        if let Ok(conn) = open_readonly(&path) {
            let count = table_count(&conn, "media");
            preview.media_count += count;
            preview.databases.push(DatabaseInfo {
                kind: "gallery".into(),
                path: path.display().to_string(),
                count,
            });
        }
    }
    for path in discovery.gally {
        if let Ok(conn) = open_readonly(&path) {
            let count = table_count(&conn, "archives");
            preview.archive_count += count;
            preview.databases.push(DatabaseInfo {
                kind: "gally".into(),
                path: path.display().to_string(),
                count,
            });
        }
    }
    for root in discovery.thumb_dirs {
        preview.thumb_count += count_files(&root);
        preview.thumb_dirs.push(root.display().to_string());
    }
    Ok(preview)
}

fn set_status(status: &Arc<Mutex<Status>>, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

fn publish(status: &Arc<Mutex<Status>>, phase: &str, stats: &Stats) {
    set_status(status, |s| {
        s.phase = phase.to_string();
        if phase != "完成" {
            s.message = format!("正在{phase}…");
        }
        s.stats = stats.clone();
    });
}

#[derive(Default)]
struct ThumbIndex {
    by_name: HashMap<String, PathBuf>,
    by_key: HashMap<String, PathBuf>,
    by_key_preview: HashMap<String, PathBuf>,
    by_key_fallback: HashMap<String, PathBuf>,
}

impl ThumbIndex {
    fn build(roots: &[PathBuf]) -> Self {
        let mut index = Self::default();
        for root in roots {
            let mut stack = vec![root.clone()];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if ft.is_dir() {
                        stack.push(path);
                    } else if ft.is_file() {
                        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                            index
                                .by_name
                                .entry(name.to_ascii_lowercase())
                                .or_insert_with(|| path.clone());
                            if let Some(key) = key_from_thumb_name(name) {
                                let lower_name = name.to_ascii_lowercase();
                                let lower_key = key.to_ascii_lowercase();
                                if lower_name.contains("_preview.") {
                                    index
                                        .by_key_preview
                                        .entry(lower_key.clone())
                                        .or_insert_with(|| path.clone());
                                    index
                                        .by_key_fallback
                                        .entry(lower_key)
                                        .or_insert_with(|| path.clone());
                                } else {
                                    let preferred =
                                        lower_name.contains("_thumb.") || lower_name.contains("_grid.");
                                    let target = if preferred {
                                        &mut index.by_key
                                    } else {
                                        &mut index.by_key_fallback
                                    };
                                    target
                                        .entry(lower_key)
                                        .or_insert_with(|| path.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        index
    }

    fn by_name(&self, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        self.by_name.get(&name).cloned()
    }

    fn by_key(&self, key: &str) -> Option<PathBuf> {
        let lower = key.to_ascii_lowercase();
        self.by_key
            .get(&lower)
            .or_else(|| self.by_key_fallback.get(&lower))
            .cloned()
    }

    fn preview_for_key(&self, key: &str) -> Option<PathBuf> {
        self.by_key_preview
            .get(&key.to_ascii_lowercase())
            .cloned()
    }
}

fn valid_thumb_key(key: &str) -> bool {
    let key = key.trim();
    key.len() >= 2
        && key.len() <= 160
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn key_from_thumb_name(name: &str) -> Option<String> {
    let stem = Path::new(name).file_stem()?.to_string_lossy().to_string();
    let mut key = stem.as_str();
    for suffix in ["_thumb", "_preview", "_grid"] {
        if let Some(v) = key.strip_suffix(suffix) {
            key = v;
            break;
        }
    }
    let key = key.trim();
    if !valid_thumb_key(key) {
        return None;
    }
    Some(key.to_string())
}

fn move_thumb(src: &Path, dest: &Path, quality: u8) -> Result<bool> {
    if dest.is_file() {
        // 目标缓存已有同一 key 的缩略图（例如重复导入），直接复用，
        // 不要因为源文件已经被上一次迁移移走而丢掉 thumb_key。
        return Ok(true);
    }
    if !src.is_file() {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "jpg" | "jpeg") {
        match fs::rename(src, dest) {
            Ok(()) => {}
            Err(_) => {
                fs::copy(src, dest)
                    .with_context(|| format!("移动旧缩略图失败: {}", src.display()))?;
                fs::remove_file(src)
                    .with_context(|| format!("删除旧缩略图失败: {}", src.display()))?;
            }
        }
        return Ok(true);
    }
    let img = image::ImageReader::open(src)
        .with_context(|| format!("打开旧缩略图失败: {}", src.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("解码旧缩略图失败: {}", src.display()))?;
    let rgb = img.to_rgb8();
    let out = BufWriter::new(File::create(dest)?);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(out, quality);
    encoder.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    drop(encoder);
    fs::remove_file(src).with_context(|| format!("删除旧缩略图失败: {}", src.display()))?;
    Ok(true)
}

fn move_thumb_pair(
    old_thumb: &Path,
    old_preview: Option<&Path>,
    thumb_root: &Path,
    render_tag: &str,
    key: &str,
    media_kind: &str,
    quality: u8,
    stats: &mut Stats,
) -> bool {
    let preview_is_same = old_preview
        .map(|preview| same_file(old_thumb, preview))
        .unwrap_or(false);
    let grid = crate::thumbs::cache_path_at(thumb_root, render_tag, key, "grid", media_kind);
    match move_thumb(old_thumb, &grid, quality) {
        Ok(true) => stats.thumbs_moved += 1,
        Ok(false) => {}
        Err(_) => stats.thumbs_failed += 1,
    }
    if let Some(preview) = old_preview {
        let dest = crate::thumbs::cache_path_at(thumb_root, render_tag, key, "preview", media_kind);
        if preview_is_same {
            // 旧库只有一个文件同时充当 grid 和 preview 时，先移动再在目标缓存里复制一份预览。
            if !dest.is_file() && grid.is_file() {
                let copied = dest
                    .parent()
                    .map(fs::create_dir_all)
                    .unwrap_or(Ok(()))
                    .and_then(|_| fs::copy(&grid, &dest).map(|_| ()));
                match copied {
                    Ok(()) => stats.thumbs_moved += 1,
                    Err(_) => stats.thumbs_failed += 1,
                }
            }
        } else {
            match move_thumb(preview, &dest, quality) {
                Ok(true) => stats.thumbs_moved += 1,
                Ok(false) => {}
                Err(_) => stats.thumbs_failed += 1,
            }
        }
    }
    grid.is_file()
}

#[allow(clippy::too_many_arguments)]
fn insert_media(
    conn: &Connection,
    path: &str,
    source: &str,
    name: &str,
    folder: &str,
    kind: &str,
    is_live: bool,
    live_kind: Option<&str>,
    live_path: Option<&str>,
    live_offset: Option<i64>,
    size: i64,
    mtime: i64,
    created_at: i64,
    width: u32,
    height: u32,
    duration: Option<f64>,
    thumb_key: Option<&str>,
    missing: i64,
) -> Result<usize> {
    let changed = conn.execute(
        "INSERT INTO media(path, source, name, folder, kind, is_live, live_kind, live_path, live_offset,
                           size, mtime, created_at, width, height, duration, thumb_key,
                           local_day, local_hour, missing, indexed_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,
                date(?11, 'unixepoch', 'localtime'),
                strftime('%Y-%m-%dT%H', ?11, 'unixepoch', 'localtime'), ?17,?18)
         ON CONFLICT(path) DO NOTHING",
        params![
            path,
            if source.trim().is_empty() { "library" } else { source },
            name,
            folder,
            kind,
            if is_live { 1 } else { 0 },
            live_kind,
            live_path,
            live_offset,
            size,
            mtime,
            created_at,
            width,
            height,
            duration,
            thumb_key,
            missing,
            util::now_local_string(),
        ],
    )?;
    if changed == 0 {
        if let Some(key) = thumb_key {
            conn.execute(
                "UPDATE media SET thumb_key=?1 WHERE path=?2 AND (thumb_key IS NULL OR thumb_key='')",
                params![key, path],
            )?;
        }
    }
    Ok(changed)
}

fn resolve_old_path(source: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        source.join(path)
    }
}

fn migrate_album(
    source: &Path,
    db_path: &Path,
    conn: &Connection,
    thumb_root: &Path,
    render_tag: &str,
    quality: u8,
    index: &ThumbIndex,
    opts: &Options,
    status: &Arc<Mutex<Status>>,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(db_path)?;
    if !table_exists(&src, "photos") {
        stats
            .notes
            .push(format!("{} 没有 photos 表，已跳过", db_path.display()));
        return Ok(());
    }
    let cols = columns(&src, "photos")?;
    let sql = format!(
        "SELECT file_path, file_name, dir, {}, {}, {}, {}, {}, {} FROM photos",
        column_or(&cols, "file_size", "0"),
        column_or(&cols, "width", "0"),
        column_or(&cols, "height", "0"),
        column_or(&cols, "create_time", "NULL"),
        column_or(&cols, "thumbnail_path", "NULL"),
        column_or(&cols, "hash", "NULL"),
    );
    let mut stmt = src.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        stats.media_seen += 1;
        if stats.media_seen % 200 == 0 {
            publish(status, "导入早期相册", stats);
        }
        let raw_path: String = row.get(0)?;
        let file_path = resolve_old_path(source, &raw_path).to_string_lossy().to_string();
        let file_name: String = row.get(1).unwrap_or_default();
        let folder: String = row.get(2).unwrap_or_default();
        let mut size: i64 = row.get(3).unwrap_or(0);
        let width: u32 = row.get::<_, i64>(4).unwrap_or(0).max(0) as u32;
        let height: u32 = row.get::<_, i64>(5).unwrap_or(0).max(0) as u32;
        // 拍摄时间已下线：旧库这一列只占用位，不导入。
        let _legacy_taken_at: Option<String> = row.get(6).ok();
        let old_thumb_path: Option<String> = row.get(7).ok();
        let old_hash: Option<String> = row.get(8).ok();

        let exists = Path::new(&file_path).is_file();
        if !exists && !opts.keep_missing {
            stats.media_missing += 1;
            continue;
        }
        let mut mtime = 0i64;
        if exists {
            if let Ok(meta) = fs::metadata(&file_path) {
                size = meta.len() as i64;
                mtime = meta
                    .modified()
                    .ok()
                    .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|value| value.as_secs() as i64)
                    .unwrap_or(0);
            }
        }

        let mut thumb_key = None;
        if let Some(raw) = old_thumb_path.as_deref().filter(|v| !v.trim().is_empty()) {
            let p = resolve_old_path(source, raw);
            let found = if p.is_file() {
                Some(p)
            } else {
                index.by_name(&p)
            };
            if let Some(found) = found {
                if let Some(key) = found
                    .file_name()
                    .and_then(|n| key_from_thumb_name(&n.to_string_lossy()))
                    .or_else(|| {
                        old_hash
                            .as_deref()
                            .map(str::trim)
                            .filter(|h| valid_thumb_key(h))
                            .map(str::to_string)
                    })
                {
                    let preview = index.preview_for_key(&key);
                    if opts.move_thumbnails {
                        if move_thumb_pair(
                            &found,
                            preview.as_deref(),
                            thumb_root,
                            render_tag,
                            &key,
                            "image",
                            quality,
                            stats,
                        ) {
                            thumb_key = Some(key.clone());
                        }
                    } else {
                        thumb_key = Some(key.clone());
                    }
                }
            }
        }
        let changed = insert_media(
            conn,
            &file_path,
            "library",
            &file_name,
            &folder,
            "image",
            false,
            None,
            None,
            None,
            size,
            mtime,
            mtime,
            width,
            height,
            None,
            thumb_key.as_deref(),
            if exists { 0 } else { 1 },
        )?;
        if changed > 0 {
            stats.media_imported += 1;
        } else {
            stats.media_existing += 1;
        }
    }
    Ok(())
}

fn migrate_gallery(
    source: &Path,
    db_path: &Path,
    conn: &Connection,
    thumb_root: &Path,
    render_tag: &str,
    quality: u8,
    index: &ThumbIndex,
    opts: &Options,
    status: &Arc<Mutex<Status>>,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(db_path)?;
    if !table_exists(&src, "media") {
        stats
            .notes
            .push(format!("{} 没有 media 表，已跳过", db_path.display()));
        return Ok(());
    }
    let cols = columns(&src, "media")?;
    let kind_expr = column_or(&cols, "type", &column_or(&cols, "kind", "'image'"));
    let thumb_expr = column_or(
        &cols,
        "thumb_token",
        &column_or(&cols, "thumb_key", "NULL"),
    );
    let sql = format!(
        "SELECT path, name, folder, {}, {}, {}, {}, {}, size, mtime, {}, {}, {}, {}, {} FROM media",
        kind_expr,
        column_or(&cols, "is_live", "0"),
        column_or(&cols, "live_kind", "NULL"),
        column_or(&cols, "live_path", "NULL"),
        column_or(&cols, "live_offset", "NULL"),
        column_or(&cols, "taken_at", "NULL"),
        column_or(&cols, "width", "0"),
        column_or(&cols, "height", "0"),
        column_or(&cols, "duration", "NULL"),
        thumb_expr,
    );
    let mut stmt = src.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        stats.media_seen += 1;
        if stats.media_seen % 200 == 0 {
            publish(status, "导入旧版图库", stats);
        }
        let raw_path: String = row.get(0)?;
        let path = resolve_old_path(source, &raw_path)
            .to_string_lossy()
            .to_string();
        let name: String = row.get(1).unwrap_or_default();
        let folder: String = row.get(2).unwrap_or_default();
        let kind: String = row.get(3).unwrap_or_else(|_| "image".into());
        let is_live = row.get::<_, i64>(4).unwrap_or(0) != 0;
        let live_kind: Option<String> = row.get(5).ok();
        let live_path: Option<String> = row.get(6).ok();
        let live_offset: Option<i64> = row.get(7).ok();
        let mut size: i64 = row.get(8).unwrap_or(0);
        let mut mtime: i64 = row.get::<_, f64>(9).unwrap_or(0.0) as i64;
        // 拍摄时间已下线：旧库的这一列只占用位，不导入。
        let _legacy_taken_at: Option<String> = row.get(10).ok();
        let width: u32 = row.get::<_, i64>(11).unwrap_or(0).max(0) as u32;
        let height: u32 = row.get::<_, i64>(12).unwrap_or(0).max(0) as u32;
        let duration: Option<f64> = row.get(13).ok();
        let old_key: Option<String> = row.get(14).ok();
        let source_kind: Option<String> = if cols.contains("source") {
            None
        } else {
            None
        };
        let _ = source_kind;

        let exists = Path::new(&path).is_file();
        if !exists && !opts.keep_missing {
            stats.media_missing += 1;
            continue;
        }
        if exists {
            if let Ok(meta) = fs::metadata(&path) {
                size = meta.len() as i64;
                mtime = meta
                    .modified()
                    .ok()
                    .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|value| value.as_secs() as i64)
                    .unwrap_or(0);
            }
        }
        let mut thumb_key = None;
        if let Some(key) = old_key
            .as_deref()
            .map(str::trim)
            .filter(|v| valid_thumb_key(v))
        {
            let key = key.to_string();
            let old_thumb = index.by_key(&key);
            if let Some(found) = old_thumb {
                let preview = index.preview_for_key(&key);
                if opts.move_thumbnails {
                    if move_thumb_pair(
                        &found,
                        preview.as_deref(),
                        thumb_root,
                        render_tag,
                        &key,
                        if kind == "video" { "video" } else { "image" },
                        quality,
                        stats,
                    ) {
                        thumb_key = Some(key.clone());
                    }
                } else {
                    thumb_key = Some(key.clone());
                }
            }
        }
        let changed = insert_media(
            conn,
            &path,
            "library",
            &name,
            &folder,
            &kind,
            is_live,
            live_kind.as_deref(),
            live_path.as_deref(),
            live_offset,
            size,
            mtime,
            mtime,
            width,
            height,
            duration,
            thumb_key.as_deref(),
            if exists { 0 } else { 1 },
        )?;
        if changed > 0 {
            stats.media_imported += 1;
        } else {
            stats.media_existing += 1;
        }
    }
    Ok(())
}

fn migrate_gally(
    db_path: &Path,
    conn: &Connection,
    opts: &Options,
    stats: &mut Stats,
) -> Result<()> {
    let src = open_readonly(db_path)?;
    if !table_exists(&src, "archives") {
        stats
            .notes
            .push(format!("{} 没有 archives 表，已跳过", db_path.display()));
        return Ok(());
    }
    let mut stmt = src.prepare("SELECT path, name, size, image_count FROM archives")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        stats.archives_seen += 1;
        let path: String = row.get(0)?;
        let name: String = row.get(1).unwrap_or_default();
        let size: i64 = row.get(2).unwrap_or(0);
        let _image_count: i64 = row.get(3).unwrap_or(0);
        let exists = Path::new(&path).is_file();
        if !exists && !opts.keep_missing {
            continue;
        }
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let fingerprint = format!("migrated:{}", util::sha256_hex(&path));
        let changed = conn.execute(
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
        if changed > 0 {
            stats.archives_imported += 1;
        } else {
            stats.archives_existing += 1;
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

pub fn run(base: &Path, opts: &Options, status: &Arc<Mutex<Status>>) -> Result<Stats> {
    let discovery = discover(&opts.source, opts.thumb_dir.as_deref())?;
    let dir = source_dir(&opts.source);
    if discovery.album.is_empty() && discovery.gallery.is_empty() && discovery.gally.is_empty() {
        let detail = discovery
            .notes
            .first()
            .map(|note| format!("；{note}"))
            .unwrap_or_default();
        return Err(anyhow!(
            "没有找到可识别的 album.db / gallery.db / gally.db{detail}"
        ));
    }

    fs::create_dir_all(base)
        .with_context(|| format!("创建目标图库目录失败: {}", base.display()))?;
    publish(status, "打开新图库", &Stats::default());
    let target_db_path = base.join("gallery.db");
    let target_config_existed = base.join("config.json").is_file();
    let target_db = Db::open(&target_db_path)?;
    let mut cfg = Config::load_or_create(base)?;
    let target_is_source = same_file(base, &dir);
    let mut roots_changed = false;
    if opts.merge_scan_roots {
        for root in &discovery.scan_roots {
            if !cfg
                .scan_roots
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(root))
            {
                cfg.scan_roots.push(root.clone());
                roots_changed = true;
            }
        }
    }
    if roots_changed && !target_is_source && !target_config_existed {
        cfg.save(base)?;
    }
    let thumb_root = cfg.thumb_root(base);
    let render_tag = crate::thumbs::render_tag(&cfg);
    let index = if opts.move_thumbnails {
        ThumbIndex::build(&discovery.thumb_dirs)
    } else {
        ThumbIndex::default()
    };
    let mut stats = Stats::default();
    let conn = target_db.conn();

    for db in &discovery.album {
        publish(status, "导入早期相册", &stats);
        if let Err(err) = migrate_album(
            &dir,
            db,
            &conn,
            &thumb_root,
            &render_tag,
            cfg.thumb_quality,
            &index,
            opts,
            status,
            &mut stats,
        ) {
            stats
                .notes
                .push(format!("{} 导入失败: {err:#}", db.display()));
        }
    }
    for db in &discovery.gallery {
        if same_file(db, &target_db_path) {
            stats.notes.push(format!(
                "{} 就是目标图库，已跳过",
                db.display()
            ));
            continue;
        }
        publish(status, "导入旧版图库", &stats);
        if let Err(err) = migrate_gallery(
            &dir,
            db,
            &conn,
            &thumb_root,
            &render_tag,
            cfg.thumb_quality,
            &index,
            opts,
            status,
            &mut stats,
        ) {
            stats
                .notes
                .push(format!("{} 导入失败: {err:#}", db.display()));
        }
    }
    for db in &discovery.gally {
        publish(status, "导入 Gally 压缩包", &stats);
        if let Err(err) = migrate_gally(db, &conn, opts, &mut stats) {
            stats
                .notes
                .push(format!("{} 导入失败: {err:#}", db.display()));
        }
    }
    drop(conn);
    if let Err(err) = target_db.set_meta("thumb_render_spec", &crate::thumbs::render_spec(&cfg)) {
        stats
            .notes
            .push(format!("写入缩略图渲染参数失败: {err}"));
    }
    if let Err(err) = crate::thumbs::mark_cache_current(&cfg, base) {
        stats
            .notes
            .push(format!("写入缩略图缓存标记失败: {err}"));
    }
    publish(status, "完成", &stats);
    Ok(stats)
}
