use crate::db::{ArchiveEntryRow, MediaUpsert};
use crate::media;
use crate::state::{AppState, ScanStatus};
use crate::util;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub fn start_scan(state: &AppState) -> bool {
    {
        let Ok(mut status) = state.scan.lock() else {
            return false;
        };
        if status.running {
            return false;
        }
        *status = ScanStatus {
            running: true,
            phase: "collect".into(),
            message: "正在收集文件…".into(),
            started_at: Some(util::now_local_string()),
            media_count: status.media_count,
            archive_count: status.archive_count,
            ..Default::default()
        };
    }
    let state = state.clone();
    std::thread::spawn(move || {
        let result = scan_worker(&state);
        if let Err(err) = result {
            state.set_scan_status(|s| {
                s.running = false;
                s.phase = "error".into();
                s.message = format!("扫描失败: {}", err);
                s.finished_at = Some(util::now_local_string());
            });
        }
        state.refresh_scan_counts();
    });
    true
}

fn scan_worker(state: &AppState) -> anyhow::Result<()> {
    let cfg = state.config();
    let base = state.base.as_ref();
    let favorite_root = {
        let raw = if cfg.favorite_dir.trim().is_empty() {
            "收藏"
        } else {
            cfg.favorite_dir.as_str()
        };
        let path = cfg.path(base, raw);
        path.is_dir().then_some(path)
    };
    let mut roots: Vec<PathBuf> = cfg
        .scan_roots
        .iter()
        .map(|s| PathBuf::from(s))
        .filter(|p| p.is_dir())
        .collect();
    roots.sort_by_key(|p| p.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !kept.iter().any(|k| is_same_or_child(&root, k)) {
            kept.push(root);
        }
    }

    let mut files: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut favorite_files: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut archive_files: Vec<PathBuf> = Vec::new();
    for root in &kept {
        let walker = WalkDir::new(root).follow_links(false).into_iter();
        for entry in walker.filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                if util::is_hidden_dir(&name) {
                    return false;
                }
                if cfg.is_under_excluded(base, e.path()) {
                    return false;
                }
            }
            true
        }) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            if favorite_root
                .as_ref()
                .is_some_and(|f| is_same_or_child(entry.path(), f))
            {
                continue;
            }
            let ext = util::extension_lower(entry.path());
            if cfg.scan_photos && util::is_image_ext(&ext) {
                files.push((entry.path().to_path_buf(), "image"));
            } else if cfg.scan_photos && util::is_video_ext(&ext) {
                files.push((entry.path().to_path_buf(), "video"));
            } else if cfg.scan_archives && util::is_archive_ext(&ext) {
                archive_files.push(entry.path().to_path_buf());
            }
        }
    }

    // 收藏目录独立成一套来源，不和文件夹图库混在一起。
    if let Some(root) = &favorite_root {
        let walker = WalkDir::new(root).follow_links(false).into_iter();
        for entry in walker.filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_dir() {
                return !util::is_hidden_dir(&e.file_name().to_string_lossy());
            }
            true
        }) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let ext = util::extension_lower(entry.path());
            if util::is_image_ext(&ext) {
                favorite_files.push((entry.path().to_path_buf(), "image"));
            } else if util::is_video_ext(&ext) {
                favorite_files.push((entry.path().to_path_buf(), "video"));
            }
        }
    }

    if kept.is_empty() && favorite_files.is_empty() {
        state.set_scan_status(|s| {
            s.running = false;
            s.phase = "done".into();
            s.message = "没有可扫描的目录，请先在设置里添加扫描目录或检查收藏目录".into();
            s.finished_at = Some(util::now_local_string());
        });
        return Ok(());
    }

    let total = files.len() + favorite_files.len() + archive_files.len();
    state.set_scan_status(|s| {
        s.phase = "process".into();
        s.total = total;
        s.message = format!("待处理 {} 个文件", total);
    });

    let mut seen_media: HashSet<String> = HashSet::new();
    let mut seen_archives: HashSet<String> = HashSet::new();
    let mut existing_archives: HashMap<String, String> = state
        .db
        .all_archive_paths()
        .into_iter()
        .map(|(_, path, fp)| (path, fp))
        .collect();

    for (path, kind) in &files {
        let path_str = util::path_string(path);
        seen_media.insert(path_str.clone());
        match process_media(state, path, kind, "library") {
            Ok(existed) => {
                state.set_scan_status(|s| {
                    if existed {
                        s.updated += 1;
                    } else {
                        s.added += 1;
                    }
                    s.done += 1;
                    s.current = util::file_name(path);
                });
            }
            Err(err) => {
                state.set_scan_status(|s| {
                    s.errors += 1;
                    s.done += 1;
                    s.current = util::file_name(path);
                    s.message = format!("跳过: {} ({})", path_str, err);
                });
            }
        }
    }

    for (path, kind) in &favorite_files {
        let path_str = util::path_string(path);
        seen_media.insert(path_str.clone());
        match process_media(state, path, kind, "favorite") {
            Ok(existed) => {
                state.set_scan_status(|s| {
                    if existed {
                        s.updated += 1;
                    } else {
                        s.added += 1;
                    }
                    s.done += 1;
                    s.current = util::file_name(path);
                });
            }
            Err(err) => {
                state.set_scan_status(|s| {
                    s.errors += 1;
                    s.done += 1;
                    s.current = util::file_name(path);
                    s.message = format!("跳过: {} ({})", path_str, err);
                });
            }
        }
    }

    for path in &archive_files {
        let path_str = util::path_string(path);
        seen_archives.insert(path_str.clone());
        let Ok(meta) = fs::metadata(path) else {
            state.set_scan_status(|s| {
                s.errors += 1;
                s.done += 1;
            });
            continue;
        };
        let size = meta.len() as i64;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let name = util::file_name(path);
        let fingerprint = util::sha256_hex(&format!("{}|{}|{}", path_str, size, mtime));
        let changed = existing_archives
            .get(&path_str)
            .map(|old| old != &fingerprint)
            .unwrap_or(true);

        let _ = state.db.upsert_archive(&path_str, &name, size, mtime, &fingerprint);
        let archive_id = state.db.archive_id_by_path(&path_str);
        let needs_index = changed
            || archive_id
                .and_then(|id| state.db.archive_by_id(id))
                .map(|a| a.entry_count == 0)
                .unwrap_or(true);
        if needs_index {
            if let Some(id) = archive_id {
                let ext = util::extension_lower(path);
                if matches!(ext.as_str(), "zip" | "cbz") {
                    if let Err(err) = index_zip(state, id, path) {
                        let _ = state.db.clear_archive_entries(id);
                        state.set_scan_status(|s| {
                            s.message = format!("压缩包索引失败 {}: {}", name, err);
                        });
                    }
                } else {
                    let _ = state.db.clear_archive_entries(id);
                }
            }
        }
        existing_archives.insert(path_str, fingerprint);
        state.set_scan_status(|s| {
            s.done += 1;
            s.current = name.clone();
        });
    }

    // 清理本次没有扫到的记录
    for (id, path, _, _, thumb_key, source) in state.db.all_media_paths() {
        if seen_media.contains(&path) {
            continue;
        }
        let p = Path::new(&path);
        let in_favorite = favorite_root
            .as_ref()
            .is_some_and(|root| is_same_or_child(p, root));
        let in_scope = if source == "favorite" {
            in_favorite
        } else {
            kept.iter().any(|r| p.starts_with(r)) || in_favorite
        };
        if in_scope || !p.exists() {
            let _ = state.db.delete_media(id);
            crate::thumbs::drop_cache_for_key(state, &thumb_key);
            state.set_scan_status(|s| s.removed += 1);
        }
    }
    for (id, path, _) in state.db.all_archive_paths() {
        if seen_archives.contains(&path) {
            continue;
        }
        let p = Path::new(&path);
        let in_roots = kept.iter().any(|r| p.starts_with(r));
        if in_roots || !p.exists() {
            let _ = state.db.delete_archive(id);
            state.set_scan_status(|s| s.removed += 1);
        }
    }

    state.db.set_meta("last_scan_at", &util::now_local_string())?;
    state.db.set_meta("scan_done", "1")?;
    state.refresh_scan_counts();
    state.set_scan_status(|s| {
        s.running = false;
        s.phase = "done".into();
        s.finished_at = Some(util::now_local_string());
        s.current.clear();
        s.message = format!(
            "完成：新增 {}，更新 {}，移除 {}，错误 {}",
            s.added, s.updated, s.removed, s.errors
        );
    });
    Ok(())
}

fn is_same_or_child(child: &Path, parent: &Path) -> bool {
    let c = child.to_string_lossy().to_ascii_lowercase();
    let p = parent.to_string_lossy().to_ascii_lowercase();
    c == p || c.starts_with(&(p + "\\"))
}

fn decode_zip_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_string();
    }
    let (decoded, _, _) = encoding_rs::GBK.decode(raw);
    decoded.into_owned()
}

fn zip_name_is_junk(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("__macosx/") || lower.contains("/__macosx/") {
        return true;
    }
    if lower.ends_with(".ds_store") || lower.ends_with("thumbs.db") {
        return true;
    }
    name.split('/').any(|part| part.starts_with('.'))
}

fn index_zip(state: &AppState, archive_id: i64, path: &Path) -> anyhow::Result<()> {
    let file = File::open(path)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file))?;
    let mut entries: Vec<ArchiveEntryRow> = Vec::new();
    let mut entry_count = 0i64;
    let mut image_count = 0i64;
    let mut cover_entry: Option<i64> = None;

    for i in 0..zip.len() {
        let Ok(file) = zip.by_index(i) else {
            continue;
        };
        if file.is_dir() {
            continue;
        }
        let name = decode_zip_name(file.name_raw()).replace('\\', "/");
        if name.is_empty() || zip_name_is_junk(&name) {
            continue;
        }
        let ext = name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_image = util::is_image_ext(&ext);
        let idx = i as i64;
        if is_image && cover_entry.is_none() {
            cover_entry = Some(idx);
        }
        entry_count += 1;
        if is_image {
            image_count += 1;
        }
        entries.push(ArchiveEntryRow {
            idx,
            name,
            size: file.size() as i64,
            crc: Some(file.crc32() as i64),
            is_image,
            width: 0,
            height: 0,
            taken_at: None,
        });
    }

    state
        .db
        .replace_archive_entries(archive_id, &entries, entry_count, image_count, cover_entry)?;
    Ok(())
}

fn process_media(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
) -> anyhow::Result<bool> {
    let meta = fs::metadata(path)?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let path_str = util::path_string(path);
    let existing = state.db.existing_fingerprint(&path_str);
    if let Some((old_size, old_mtime, thumb, old_source)) = &existing {
        if *old_size == size && *old_mtime == mtime && !thumb.is_empty() && old_source == source {
            return Ok(true);
        }
    }

    let probe = if kind == "video" {
        media::probe_video(path, mtime, state.ffmpeg_path().as_deref())
    } else {
        media::probe_image(path, mtime)
    };
    let key = media::thumb_key(&path_str, size, mtime);
    let item = MediaUpsert {
        path: path_str,
        source: source.to_string(),
        name: util::file_name(path),
        folder: util::folder_string(path),
        kind: kind.to_string(),
        size,
        mtime,
        taken_at: probe.taken_at,
        width: probe.width,
        height: probe.height,
        duration: probe.duration,
        thumb_key: key,
    };
    state.db.upsert_media(&item)?;
    Ok(existing.is_some())
}

pub fn status(state: &AppState) -> ScanStatus {
    state.scan.lock().map(|s| s.clone()).unwrap_or_default()
}
