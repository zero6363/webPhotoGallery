use crate::config::Config;
use crate::db::{ArchiveEntryRow, MediaUpsert};
use crate::filehash;
use crate::media;
use crate::state::{AppState, ScanStatus};
use crate::thumbs;
use crate::util;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use walkdir::WalkDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanOutcome {
    Completed,
    Cancelled,
}

pub fn start_scan(state: &AppState, path: Option<String>) -> bool {
    // 上一次扫描还在终止收尾时不允许再入队，避免新旧任务共用取消标志。
    if state.scan_cancel_requested.load(Ordering::Acquire) {
        return false;
    }
    let requested = path
        .map(|value| value.trim().trim_end_matches(['\\', '/']).to_string())
        .filter(|value| !value.is_empty());
    if let Some(target) = &requested {
        if !Path::new(target).is_dir() {
            return false;
        }
    }

    let label = scan_scope_label(requested.as_deref());
    let labels = {
        let Ok(mut queue) = state.scan_queue.lock() else {
            return false;
        };
        let active_same = state
            .scan
            .lock()
            .map(|status| status.running && status.scope == label)
            .unwrap_or(false);
        if active_same
            || queue
                .iter()
                .any(|queued| scan_scope_label(queued.as_deref()) == label)
        {
            return true;
        }
        queue.push_back(requested.clone());
        queue
            .iter()
            .map(|queued| scan_scope_label(queued.as_deref()))
            .collect::<Vec<_>>()
    };

    state.set_scan_status(|status| {
        // 没有运行中的任务时，队列里的第一个任务马上会成为当前任务，
        // 界面只展示真正还在等待的任务。
        let waiting: Vec<String> = if status.running {
            labels.clone()
        } else {
            labels.iter().skip(1).cloned().collect()
        };
        status.queued = waiting.len();
        status.queue = waiting;
        if !status.running {
            status.scope = label.clone();
            status.phase = "queued".into();
            status.message = format!("已加入扫描队列：{}", label);
        }
    });

    if !state.scan_worker_running.swap(true, Ordering::AcqRel) {
        let state = state.clone();
        std::thread::spawn(move || scan_queue_worker(state));
    }
    true
}

/// 终止当前扫描或清空尚未开始的扫描队列。
/// 正在扫描时只设置取消标志并清空队列；扫描线程会在安全边界保留已完成的
/// 索引写入后退出，不执行剩余的清理和收尾。
pub fn cancel_scan(state: &AppState) -> bool {
    let (running, queued, phase) = state
        .scan
        .lock()
        .map(|s| (s.running, s.queued, s.phase.clone()))
        .unwrap_or((false, 0, String::new()));
    if !running && queued == 0 && phase != "queued" && phase != "cancelling" {
        return false;
    }

    if running {
        state.scan_cancel_requested.store(true, Ordering::Release);
        if let Ok(mut queue) = state.scan_queue.lock() {
            queue.clear();
        }
        state.set_scan_status(|s| {
            s.phase = "cancelling".into();
            s.message = "正在终止扫描：当前文件完成后停止，已完成的进度会保留".into();
            s.queued = 0;
            s.queue.clear();
        });
    } else {
        state.scan_cancel_requested.store(false, Ordering::Release);
        if let Ok(mut queue) = state.scan_queue.lock() {
            queue.clear();
        }
        state.set_scan_status(|s| {
            s.running = false;
            s.phase = "cancelled".into();
            s.cancelled = true;
            s.queued = 0;
            s.queue.clear();
            s.current.clear();
            s.finished_at = Some(util::now_local_string());
            s.message = "已终止扫描队列：尚未开始的任务已取消".into();
        });
    }
    true
}

fn is_cancelled(state: &AppState) -> bool {
    state.scan_cancel_requested.load(Ordering::Acquire)
}

fn finish_cancelled_scan(state: &AppState, started: Instant) -> ScanOutcome {
    state.refresh_scan_counts();
    let (done, total, added, updated, skipped, errors) = state
        .scan
        .lock()
        .map(|s| {
            (
                s.done,
                s.total,
                s.added,
                s.updated,
                s.skipped,
                s.errors,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0));
    state.set_scan_status(|s| {
        s.phase = "cancelled".into();
        s.cancelled = true;
        s.running = false;
        s.queued = 0;
        s.queue.clear();
        s.current.clear();
        s.finished_at = Some(util::now_local_string());
        s.total_ms = started.elapsed().as_millis() as u64;
        s.message = if total > 0 {
            format!(
                "已终止扫描：处理到 {} / {}，新增 {}，更新 {}，未变 {}，错误 {}；未完成的文件和后续清理已停止",
                done, total, added, updated, skipped, errors
            )
        } else {
            format!(
                "已终止扫描：新增 {}，更新 {}，未变 {}，错误 {}；未完成的文件和后续清理已停止",
                added, updated, skipped, errors
            )
        };
    });
    ScanOutcome::Cancelled
}

fn scan_scope_label(path: Option<&str>) -> String {
    match path {
        Some(value) if !value.trim().is_empty() => util::path_string(Path::new(value)),
        _ => "整个图库".into(),
    }
}

/// 设置页保存扫描内容后立即移除已关闭/已删除目录下的旧索引。
/// 只处理原本或现在属于某个扫描根目录的记录，避免误删旧版导入数据。
/// 返回（清理的媒体数，清理的压缩包数）。
pub fn purge_scope_changes(
    state: &AppState,
    old_cfg: &Config,
    new_cfg: &Config,
) -> (usize, usize) {
    let mut media_removed = 0usize;
    for (id, path, _, _, thumb_key, source, missing) in state.db.all_media_paths() {
        // 收藏目录独立管理；missing 记录是旧库导入时明确保留的条目。
        if source == "favorite" || missing != 0 {
            continue;
        }
        let p = Path::new(&path);
        let old_scope = old_cfg.scan_option_for_scope(p);
        let new_scope = new_cfg.scan_option_for_scope(p);
        if old_scope.is_none() && new_scope.is_none() {
            continue;
        }
        let still_allowed = new_scope.as_ref().is_some_and(|option| option.photos);
        if still_allowed {
            continue;
        }
        if state.db.delete_media(id).is_ok() {
            crate::thumbs::drop_cache_for_key(state, &thumb_key);
            media_removed += 1;
        }
    }

    let mut archives_removed = 0usize;
    for (id, path, _) in state.db.all_archive_paths() {
        let p = Path::new(&path);
        let old_scope = old_cfg.scan_option_for_scope(p);
        let new_scope = new_cfg.scan_option_for_scope(p);
        if old_scope.is_none() && new_scope.is_none() {
            continue;
        }
        let still_allowed = new_scope.as_ref().is_some_and(|option| option.archives);
        if still_allowed {
            continue;
        }
        if let Some(archive) = state.db.archive_by_id(id) {
            let _ = crate::archive_cache::drop_archive_cache(state, &archive);
        }
        if state.db.delete_archive(id).is_ok() {
            archives_removed += 1;
        }
    }

    if media_removed > 0 || archives_removed > 0 {
        state.refresh_scan_counts();
    }
    (media_removed, archives_removed)
}

fn append_scan_warning(status: &mut ScanStatus, message: String) {
    if status.warning.is_empty() {
        status.warning = message;
    } else if status.warning.len() < 1200 && !status.warning.contains(&message) {
        status.warning.push_str("；");
        status.warning.push_str(&message);
    }
}

fn generate_scan_thumb(state: &AppState, path: &Path, kind: &str) {
    let thumb_started = Instant::now();
    let path_str = util::path_string(path);
    let name = util::file_name(path);
    let label = if kind == "video" {
        "视频封面"
    } else {
        "图片缩略图"
    };
    let Some(item) = state.db.media_by_path(&path_str) else {
        state.set_scan_status(|s| {
            s.thumb_done += 1;
            s.thumb_errors += 1;
            s.errors += 1;
            let elapsed = thumb_started.elapsed().as_millis() as u64;
            s.thumb_ms += elapsed;
            if kind == "video" {
                s.video_thumb_ms += elapsed;
            } else {
                s.image_thumb_ms += elapsed;
            }
            append_scan_warning(s, format!("{}生成失败 {}：索引记录不存在", label, name));
        });
        return;
    };
    state.set_scan_status(|s| {
        s.current = format!("生成{}：{}", label, name);
        s.message = format!(
            "正在生成{} {}/{}：{}",
            label,
            (s.thumb_done + 1).min(s.thumb_total.max(1)),
            s.thumb_total,
            name
        );
    });
    match crate::thumbs::ensure_thumb(state, &item, "grid") {
        Ok(_) => {
            state.set_scan_status(|s| {
                s.thumb_done += 1;
                let elapsed = thumb_started.elapsed().as_millis() as u64;
                s.thumb_ms += elapsed;
                if kind == "video" {
                    s.video_thumb_ms += elapsed;
                } else {
                    s.image_thumb_ms += elapsed;
                }
            });
        }
        Err(err) => {
            state.set_scan_status(|s| {
                s.thumb_done += 1;
                s.thumb_errors += 1;
                s.errors += 1;
                let elapsed = thumb_started.elapsed().as_millis() as u64;
                s.thumb_ms += elapsed;
                if kind == "video" {
                    s.video_thumb_ms += elapsed;
                } else {
                    s.image_thumb_ms += elapsed;
                }
                append_scan_warning(s, format!("{}生成失败 {}：{}", label, name, err));
            });
        }
    }
}

/// 扫描阶段验证压缩包封面文件是否还在；有已知封面条目时直接补生成，
/// 未索引且从未尝试过时才重新快速找第一张图。
fn ensure_scan_archive_cover(state: &AppState, path: &Path, archive_id: i64) {
    let ext = util::extension_lower(path);
    if !matches!(ext.as_str(), "zip" | "cbz") {
        return;
    }
    let Some(archive) = state.db.archive_by_id(archive_id) else {
        return;
    };
    if archive.entry_count < 0 && archive.cover_checked_at.is_none() {
        match try_quick_archive_cover(state, path, &archive.fingerprint) {
            Ok((entry_count, idx)) => {
                let _ = state
                    .db
                    .set_archive_quick_entry_count(archive_id, entry_count);
                let _ = state.db.set_archive_cover_attempt(archive_id, idx);
                if idx.is_some() {
                    return;
                }
            }
            Err(err) => {
                let _ = state.db.set_archive_cover_attempt(archive_id, None);
                state.set_scan_status(|s| {
                    append_scan_warning(
                        s,
                        format!("压缩包封面生成失败 {}：{}", archive.name, err),
                    );
                });
                return;
            }
        }
    }
    let idx = archive.cover_entry.or_else(|| {
        if archive.entry_count >= 0 && archive.image_count > 0 {
            state
                .db
                .archive_entries(archive.id, true)
                .into_iter()
                .find(|entry| entry.is_image)
                .map(|entry| entry.index)
        } else {
            None
        }
    });
    let Some(idx) = idx else {
        return;
    };
    let cover = crate::thumbs::archive_cover_path(state, &archive.fingerprint, idx);
    if cover.is_file() && std::fs::metadata(&cover).map(|m| m.len() > 0).unwrap_or(false) {
        return;
    }
    if let Err(err) = crate::thumbs::ensure_archive_cover(
        state,
        &util::path_string(path),
        &archive.fingerprint,
        idx,
    ) {
        state.set_scan_status(|s| {
            s.errors += 1;
            append_scan_warning(
                s,
                format!("压缩包封面生成失败 {}：{}", archive.name, err),
            );
        });
    }
}

fn scan_queue_worker(state: AppState) {
    loop {
        let job = {
            let Ok(mut queue) = state.scan_queue.lock() else {
                state.set_scan_status(|s| {
                    s.running = false;
                    s.phase = "error".into();
                    s.message = "扫描队列不可用".into();
                    s.finished_at = Some(util::now_local_string());
                });
                return;
            };
            queue.pop_front()
        };
        let Some(job) = job else {
            state.set_scan_status(|s| {
                s.running = false;
                s.queued = 0;
                s.queue.clear();
                if s.phase != "error" && s.phase != "cancelled" {
                    s.phase = "done".into();
                }
                s.finished_at = Some(util::now_local_string());
            });
            state.scan_worker_running.store(false, Ordering::Release);
            let has_more = state
                .scan_queue
                .lock()
                .map(|queue| !queue.is_empty())
                .unwrap_or(false);
            if has_more
                && state
                    .scan_worker_running
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                continue;
            }
            break;
        };

        // 终止请求可能发生在上一次扫描刚结束、任务已经从队列弹出的瞬间。
        // 此时不要启动新扫描，直接收尾为已终止。
        if state.scan_cancel_requested.swap(false, Ordering::AcqRel) {
            if let Ok(mut queue) = state.scan_queue.lock() {
                queue.clear();
            }
            state.set_scan_status(|s| {
                s.running = false;
                s.phase = "cancelled".into();
                s.cancelled = true;
                s.queued = 0;
                s.queue.clear();
                s.current.clear();
                s.finished_at = Some(util::now_local_string());
                s.message = "已终止扫描：任务在开始前被取消".into();
            });
            state.scan_worker_running.store(false, Ordering::Release);
            break;
        }

        let labels = {
            let Ok(queue) = state.scan_queue.lock() else {
                continue;
            };
            queue
                .iter()
                .map(|queued| scan_scope_label(queued.as_deref()))
                .collect::<Vec<_>>()
        };
        let scope = scan_scope_label(job.as_deref());
        state.set_scan_status(|s| {
            s.running = true;
            s.phase = "collect".into();
            s.cancelled = false;
            s.scope = scope.clone();
            s.queued = labels.len();
            s.queue = labels;
            s.total = 0;
            s.done = 0;
            s.added = 0;
            s.updated = 0;
            s.skipped = 0;
            s.removed = 0;
            s.errors = 0;
            s.images = 0;
            s.videos = 0;
            s.archives = 0;
            s.archive_errors = 0;
            s.scan_threads = 0;
            s.collect_ms = 0;
            s.media_ms = 0;
            s.media_info_ms = 0;
            s.probe_ms = 0;
            s.image_probe_ms = 0;
            s.video_probe_ms = 0;
            s.thumb_ms = 0;
            s.image_thumb_ms = 0;
            s.video_thumb_ms = 0;
            s.archive_ms = 0;
            s.cleanup_ms = 0;
            s.total_ms = 0;
            s.thumb_total = 0;
            s.thumb_done = 0;
            s.thumb_errors = 0;
            s.thumb_skipped = false;
            s.warning.clear();
            s.current.clear();
            s.message = format!("正在收集文件…（{}）", scope);
            s.started_at = Some(util::now_local_string());
            s.finished_at = None;
        });

        let outcome = match scan_worker(&state, job.as_deref().map(Path::new)) {
            Ok(outcome) => outcome,
            Err(err) => {
                state.set_scan_status(|s| {
                    s.phase = "error".into();
                    s.message = format!("扫描失败: {}", err);
                    s.finished_at = Some(util::now_local_string());
                });
                state.refresh_scan_counts();
                ScanOutcome::Completed
            }
        };
        state.refresh_scan_counts();

        if outcome == ScanOutcome::Cancelled {
            // 清理取消标志并保证队列不会在下一次循环被重新拾起。
            state.scan_cancel_requested.store(false, Ordering::Release);
            if let Ok(mut queue) = state.scan_queue.lock() {
                queue.clear();
            }
            state.set_scan_status(|s| {
                s.running = false;
                s.phase = "cancelled".into();
                s.cancelled = true;
                s.queued = 0;
                s.queue.clear();
                s.finished_at = Some(util::now_local_string());
            });
            state.scan_worker_running.store(false, Ordering::Release);
            break;
        }
        state.scan_cancel_requested.store(false, Ordering::Release);

        let remaining = state
            .scan_queue
            .lock()
            .map(|queue| {
                queue
                    .iter()
                    .map(|queued| scan_scope_label(queued.as_deref()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if remaining.is_empty() {
            state.set_scan_status(|s| {
                s.running = false;
                s.queued = 0;
                s.queue.clear();
                s.finished_at = Some(util::now_local_string());
            });
            // 关闭队列和“加入队列”之间有竞态：先置空闲，再检查一次。
            // 如果这时刚好有新任务进来，重新占用 worker；否则退出。
            state.scan_worker_running.store(false, Ordering::Release);
            let has_more = state
                .scan_queue
                .lock()
                .map(|queue| !queue.is_empty())
                .unwrap_or(false);
            if has_more
                && state
                    .scan_worker_running
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                continue;
            }
            break;
        }
        state.set_scan_status(|s| {
            s.running = true;
            s.queued = remaining.len();
            s.queue = remaining;
            s.message = "当前扫描完成，开始队列中的下一个任务…".into();
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessOutcome {
    Added,
    Updated,
    Unchanged,
}

#[derive(Clone, Debug)]
struct IndexedMeta {
    size: i64,
    mtime: i64,
    mtime_ns: i64,
    sha256: Option<String>,
}

impl IndexedMeta {
    fn from_record(record: &filehash::IndexRecord) -> Self {
        let raw_mtime = if record.mtime.is_finite() && record.mtime > 0.0 {
            record.mtime
        } else {
            0.0
        };
        let mtime = raw_mtime.floor() as i64;
        let mtime_ns = ((raw_mtime - mtime as f64) * 1_000_000_000.0)
            .round()
            .clamp(0.0, 999_999_999.0) as i64;
        let sha256 = record
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|value| value.to_ascii_lowercase());
        Self {
            size: record.size.max(0),
            mtime,
            mtime_ns,
            sha256,
        }
    }
}

struct MediaJob {
    path: PathBuf,
    kind: &'static str,
    indexed: Option<IndexedMeta>,
    source: &'static str,
    thumb: bool,
}

fn process_media_job(state: &AppState, job: MediaJob) {
    let path_str = util::path_string(&job.path);
    let info_started = Instant::now();
    let (outcome, probe_ms) = match &job.indexed {
        Some(meta) => (
            import_indexed_media(state, &job.path, job.kind, job.source, meta),
            0,
        ),
        None => match process_media_timed(state, &job.path, job.kind, job.source) {
            Ok((outcome, probe_ms)) => (Ok(outcome), probe_ms),
            Err(err) => (Err(err), 0),
        },
    };
    let info_ms = info_started.elapsed().as_millis() as u64;
    match outcome {
        Ok(outcome) => {
            if job.thumb {
                generate_scan_thumb(state, &job.path, job.kind);
            }
            state.set_scan_status(|s| {
                s.media_info_ms += info_ms;
                s.probe_ms += probe_ms;
                if job.kind == "video" {
                    s.video_probe_ms += probe_ms;
                } else {
                    s.image_probe_ms += probe_ms;
                }
                match outcome {
                    ProcessOutcome::Added => s.added += 1,
                    ProcessOutcome::Updated => s.updated += 1,
                    ProcessOutcome::Unchanged => s.skipped += 1,
                }
                s.done += 1;
                s.current = util::file_name(&job.path);
            });
        }
        Err(err) => {
            state.set_scan_status(|s| {
                s.media_info_ms += info_ms;
                s.probe_ms += probe_ms;
                if job.kind == "video" {
                    s.video_probe_ms += probe_ms;
                } else {
                    s.image_probe_ms += probe_ms;
                }
                s.errors += 1;
                if job.thumb {
                    s.thumb_done += 1;
                    s.thumb_errors += 1;
                }
                s.done += 1;
                s.current = util::file_name(&job.path);
                s.message = format!("跳过: {} ({})", path_str, err);
            });
        }
    }
}

fn run_media_jobs(state: &AppState, jobs: Vec<MediaJob>, threads: usize) -> bool {
    if jobs.is_empty() {
        return is_cancelled(state);
    }
    let threads = threads.max(1).min(jobs.len());
    let queue = Arc::new(Mutex::new(jobs.into_iter().collect::<VecDeque<_>>()));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let queue = Arc::clone(&queue);
            scope.spawn(move || loop {
                if is_cancelled(state) {
                    break;
                }
                let job = queue
                    .lock()
                    .ok()
                    .and_then(|mut queue| queue.pop_front());
                let Some(job) = job else {
                    break;
                };
                if is_cancelled(state) {
                    break;
                }
                process_media_job(state, job);
            });
        }
    });
    is_cancelled(state)
}

fn scan_worker(state: &AppState, target: Option<&Path>) -> anyhow::Result<ScanOutcome> {
    let scan_started = Instant::now();
    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }
    let cfg = state.config();
    let scan_threads = cfg.scan_threads.clamp(1, 16) as usize;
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
    let configured_roots: Vec<PathBuf> = cfg
        .scan_roots
        .iter()
        .map(|s| PathBuf::from(s))
        .filter(|p| p.is_dir())
        .collect();

    let spec = thumbs::render_spec(&cfg);
    let previous_spec = state.db.get_meta("thumb_render_spec");
    let disk_spec = thumbs::cache_render_spec(state);
    let spec_changed =
        previous_spec.as_deref() != Some(spec.as_str()) || disk_spec.as_deref() != Some(spec.as_str());
    if spec_changed {
        // 单目录重扫通常只覆盖图库的一部分；只有目标目录已经包含全部
        // 扫描根（例如用户只有一个扫描根，或重扫的是它们的共同父目录）
        // 时才等同于整库，可以安全地清空全部缩略图缓存。
        let covers_library = match target {
            None => true,
            Some(path) => {
                // 收藏目录可能独立于扫描根；它没有单独的缩略图缓存分区，
                // 但收藏页会按需补生成，因此这里以“是否覆盖全部扫描根”
                // 判断是否等同于整库扫描。
                !configured_roots.is_empty()
                    && configured_roots
                        .iter()
                        .all(|root| is_same_or_child(root, path))
            }
        };
        if !covers_library {
            state.set_scan_status(|s| {
                append_scan_warning(
                    s,
                    "缩略图渲染参数已变化；本次只重扫指定目录，请对整个图库扫描一次以重建全部缩略图".to_string(),
                );
            });
        } else {
            match thumbs::clear_image_cache(state) {
                Ok(freed) => {
                    let _ = state.db.set_meta("thumb_render_spec", &spec);
                    state.set_scan_status(|s| {
                        if previous_spec.is_some() || disk_spec.is_some() {
                            append_scan_warning(
                                s,
                                format!(
                                    "缩略图渲染参数已变化，已清理旧图片/视频缩略图缓存（{} 字节），本次会按新参数重建",
                                    freed
                                ),
                            );
                        }
                    });
                }
                Err(err) => {
                    state.set_scan_status(|s| {
                        append_scan_warning(
                            s,
                            format!("旧缩略图缓存清理失败，继续使用现有缓存：{}", err),
                        );
                    });
                }
            }
        }
    }

    let requested = target.map(|p| p.to_path_buf());
    if let Some(path) = &requested {
        let related = configured_roots.iter().any(|root| {
            is_same_or_child(path, root) || is_same_or_child(root, path)
        }) || favorite_root
            .as_ref()
            .is_some_and(|root| is_same_or_child(path, root) || is_same_or_child(root, path));
        if !related {
            return Err(anyhow::anyhow!(
                "目录不在已配置的扫描范围或收藏目录中：{}",
                path.display()
            ));
        }
    }

    // 单目录重扫只扫描用户选中的这棵树，不再展开其下配置的子目录；
    // 扫描选项使用最近的祖先目录配置，避免遗漏父目录中的直属文件。
    let mut roots: Vec<PathBuf> = if let Some(path) = &requested {
        vec![path.clone()]
    } else {
        configured_roots
    };
    roots.sort_by_key(|p| p.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !kept.iter().any(|k| is_same_or_child(&root, k)) {
            kept.push(root);
        }
    }
    let cleanup_roots: Vec<PathBuf> = match &requested {
        Some(path) => vec![path.clone()],
        None => kept.clone(),
    };
    let favorite_scan_root = match &requested {
        Some(path) => favorite_root.as_ref().and_then(|root| {
            if is_same_or_child(path, root) {
                Some(path.clone())
            } else if is_same_or_child(root, path) {
                Some(root.clone())
            } else {
                None
            }
        }),
        None => favorite_root.clone(),
    };
    let use_filehash = requested.is_none();

    let mut files: Vec<(PathBuf, &'static str, Option<IndexedMeta>)> = Vec::new();
    let mut favorite_files: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut archive_files: Vec<(PathBuf, Option<IndexedMeta>)> = Vec::new();
    let mut external_roots: Vec<PathBuf> = Vec::new();
    for root in &kept {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        let scan_options = cfg.scan_options_for_scope(root);

        let index_result: anyhow::Result<Option<Vec<filehash::IndexRecord>>> = if use_filehash {
            filehash::read(root)
        } else {
            Ok(None)
        };
        match index_result {
            Ok(Some(records)) if records.is_empty() => {
                eprintln!(
                    "{} 的 filehash.db 没有 active 记录，回退到递归扫描",
                    root.display()
                );
                state.set_scan_status(|s| {
                    s.message = format!("filehash.db 为空，回退递归扫描：{}", root.display());
                });
            }
            Ok(Some(records)) => {
                external_roots.push(root.clone());
                let mut imported = 0usize;
                for record in records {
                    if is_cancelled(state) {
                        return Ok(finish_cancelled_scan(state, scan_started));
                    }
                    let Some(path) = external_file_path(
                        &cfg,
                        base,
                        root,
                        favorite_root.as_deref(),
                        &record.rel_path,
                    ) else {
                        continue;
                    };
                    let ext = util::extension_lower(&path);
                    let meta = IndexedMeta::from_record(&record);
                    if scan_options.photos && util::is_image_ext(&ext) {
                        files.push((path, "image", Some(meta)));
                        imported += 1;
                    } else if scan_options.photos && util::is_video_ext(&ext) {
                        files.push((path, "video", Some(meta)));
                        imported += 1;
                    } else if scan_options.archives && util::is_archive_ext(&ext) {
                        archive_files.push((path, Some(meta)));
                        imported += 1;
                    }
                }
                state.set_scan_status(|s| {
                    s.message = format!(
                        "{}：从 filehash.db 读取 {} 个文件",
                        util::path_string(root),
                        imported
                    );
                });
                continue;
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!(
                    "读取 {} 的 filehash.db 失败，回退到递归扫描: {err:#}",
                    root.display()
                );
                state.set_scan_status(|s| {
                    s.message = format!("filehash.db 不可用，回退递归扫描：{}", root.display());
                });
            }
        }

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
            if is_cancelled(state) {
                return Ok(finish_cancelled_scan(state, scan_started));
            }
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
            if scan_options.photos && util::is_image_ext(&ext) {
                files.push((entry.path().to_path_buf(), "image", None));
            } else if scan_options.photos && util::is_video_ext(&ext) {
                files.push((entry.path().to_path_buf(), "video", None));
            } else if scan_options.archives && util::is_archive_ext(&ext) {
                archive_files.push((entry.path().to_path_buf(), None));
            }
        }
    }

    // 收藏目录独立成一套来源，不和文件夹图库混在一起。
    if let Some(root) = &favorite_scan_root {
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
            if is_cancelled(state) {
                return Ok(finish_cancelled_scan(state, scan_started));
            }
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

    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }
    let collect_ms = scan_started.elapsed().as_millis() as u64;
    let total = files.len() + favorite_files.len() + archive_files.len();
    let images = files.iter().filter(|(_, kind, _)| *kind == "image").count();
    let videos = files.iter().filter(|(_, kind, _)| *kind == "video").count();
    let image_total = images + favorite_files.iter().filter(|(_, kind)| *kind == "image").count();
    let video_total = videos + favorite_files.iter().filter(|(_, kind)| *kind == "video").count();
    // 原图浏览模式只跳过图片缩略图；视频封面是视频卡片正常浏览所必需的，
    // 仍然在扫描阶段生成或校验。
    let thumb_image_total = if cfg.gallery_image_mode == "original" {
        0
    } else {
        image_total
    };
    let thumb_total = thumb_image_total + video_total;
    let thumb_skipped = cfg.gallery_image_mode == "original" && image_total > 0;
    state.set_scan_status(|s| {
        s.phase = "process".into();
        s.total = total;
        s.images = image_total;
        s.videos = video_total;
        s.archives = archive_files.len();
        s.scan_threads = scan_threads;
        s.collect_ms = collect_ms;
        s.thumb_total = thumb_total;
        s.thumb_done = 0;
        s.thumb_errors = 0;
        s.thumb_skipped = thumb_skipped;
        s.message = if thumb_skipped {
            if video_total > 0 {
                format!(
                    "原图浏览模式：跳过图片缩略图，仍生成 {} 个视频封面",
                    video_total
                )
            } else {
                "原图浏览模式：跳过图片缩略图".into()
            }
        } else {
            format!("待处理 {} 个文件", total)
        };
    });

    if total == 0 {
        state.set_scan_status(|s| {
            if s.warning.is_empty() {
                s.warning = "这个范围内没有可扫描的图片、视频或压缩包".into();
            }
            s.message = "没有发现新文件，正在清理失效索引…".into();
        });
        if kept.is_empty() && favorite_scan_root.is_none() {
            state.set_scan_status(|s| {
                s.phase = "done".into();
                s.message = "没有可扫描的目录，请先在设置里添加扫描目录或检查收藏目录".into();
                s.finished_at = Some(util::now_local_string());
                s.current.clear();
            });
            return Ok(ScanOutcome::Completed);
        }
    }

    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }

    let mut seen_media: HashSet<String> = HashSet::new();
    let mut seen_archives: HashSet<String> = HashSet::new();
    let mut existing_archives: HashMap<String, String> = state
        .db
        .all_archive_paths()
        .into_iter()
        .map(|(_, path, fp)| (path, fp))
        .collect();

    // 先把本批媒体整理成独立任务，再按 scan_threads 并发处理。
    // 顺序模式（默认 1）与旧版本行为一致；多线程时每个文件独立完成
    // 索引和缩略图校验，不会改变单个文件的处理顺序语义。
    let mut jobs: Vec<MediaJob> = Vec::with_capacity(files.len() + favorite_files.len());
    for (path, kind, indexed) in &files {
        seen_media.insert(util::path_string(path));
        jobs.push(MediaJob {
            path: path.clone(),
            kind,
            indexed: indexed.clone(),
            source: "library",
            thumb: *kind == "video" || cfg.gallery_image_mode != "original",
        });
    }
    for (path, kind) in &favorite_files {
        seen_media.insert(util::path_string(path));
        jobs.push(MediaJob {
            path: path.clone(),
            kind,
            indexed: None,
            source: "favorite",
            thumb: *kind == "video" || cfg.gallery_image_mode != "original",
        });
    }

    let media_started = Instant::now();
    let media_cancelled = run_media_jobs(state, jobs, scan_threads);
    let media_ms = media_started.elapsed().as_millis() as u64;
    state.set_scan_status(|s| {
        s.media_ms = media_ms;
    });
    if media_cancelled {
        return Ok(finish_cancelled_scan(state, scan_started));
    }

    let archive_started = Instant::now();
    for (path, indexed) in &archive_files {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        let path_str = util::path_string(path);
        seen_archives.insert(path_str.clone());
        let (size, mtime) = if let Some(meta) = indexed {
            (meta.size, meta.mtime)
        } else {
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
            (size, mtime)
        };
        let name = util::file_name(path);
        let fingerprint = util::sha256_hex(&format!("{}|{}|{}", path_str, size, mtime));
        let changed = existing_archives
            .get(&path_str)
            .map(|old| old != &fingerprint)
            .unwrap_or(true);
        let previous_archive = state
            .db
            .archive_id_by_path(&path_str)
            .and_then(|id| state.db.archive_by_id(id));

        if let Err(err) = state
            .db
            .upsert_archive(&path_str, &name, size, mtime, &fingerprint)
        {
            state.set_scan_status(|s| {
                s.errors += 1;
                s.done += 1;
                s.message = format!("压缩包记录失败 {}：{}", name, err);
            });
            continue;
        }
        let Some(archive_id) = state.db.archive_id_by_path(&path_str) else {
            state.set_scan_status(|s| {
                s.errors += 1;
                s.done += 1;
            });
            continue;
        };

        if changed {
            // 文件变了，旧条目和旧封面都不再可信；先退回“未索引”，
            // 但不在这里读取完整压缩包，等用户打开预览时再建立索引。
            if let Some(old) = previous_archive {
                let _ = crate::thumbs::drop_archive_cover_cache(
                    state,
                    &old.fingerprint,
                    old.cover_entry,
                );
            }
            let _ = state.db.reset_archive_index(archive_id);
        }

        let ext = util::extension_lower(path);
        if matches!(ext.as_str(), "zip" | "cbz") {
            // 无论封面是否尝试过，都检查封面缓存文件是否还在；
            // 源压缩包未变化而缓存被清空时，扫描会补生成。
            ensure_scan_archive_cover(state, path, archive_id);
        } else if let Some(archive) = state.db.archive_by_id(archive_id) {
            // rar / 7z 当前不做完整索引，也不尝试封面。
            if archive.cover_checked_at.is_none() {
                let _ = state.db.set_archive_cover_attempt(archive_id, None);
            }
        }

        existing_archives.insert(path_str, fingerprint);
        state.set_scan_status(|s| {
            s.done += 1;
            s.current = name.clone();
        });
    }
    let archive_ms = archive_started.elapsed().as_millis() as u64;
    state.set_scan_status(|s| {
        s.archive_ms = archive_ms;
    });

    // 清理本次没有扫到的记录
    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }
    let cleanup_started = Instant::now();
    state.set_scan_status(|s| {
        s.phase = "cleanup".into();
        s.message = "正在清理本次未扫描到的失效索引…".into();
    });
    for (id, path, _, _, thumb_key, source, missing) in state.db.all_media_paths() {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        if seen_media.contains(&path) {
            continue;
        }
        // missing=1 是旧库导入时用户明确选择保留的记录。即使原图暂时不在，
        // 也不能在整库扫描时把它和对应缩略图一起清掉；以后原图恢复后还能继续用。
        if missing != 0 {
            continue;
        }
        let p = Path::new(&path);
        let in_favorite = favorite_scan_root
            .as_ref()
            .is_some_and(|root| is_same_or_child(p, root));
        let in_scope = if source == "favorite" {
            in_favorite
        } else {
            cleanup_roots.iter().any(|r| p.starts_with(r)) || in_favorite
        };
        if in_scope || (requested.is_none() && !p.exists()) {
            let _ = state.db.delete_media(id);
            crate::thumbs::drop_cache_for_key(state, &thumb_key);
            state.set_scan_status(|s| s.removed += 1);
        }
    }
    for (id, path, _) in state.db.all_archive_paths() {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        if seen_archives.contains(&path) {
            continue;
        }
        let p = Path::new(&path);
        let in_roots = cleanup_roots.iter().any(|r| p.starts_with(r));
        let in_external_index_root = external_roots
            .iter()
            .any(|root| is_same_or_child(p, root));
        if in_roots || (requested.is_none() && !p.exists()) {
            // 外部索引可能只收录部分压缩包；仍存在且该目录仍启用压缩包扫描时，
            // 不主动删除旧记录，避免“兼容索引”误删图库里的其他压缩包。
            if in_external_index_root && cfg.scan_options_for_scope(p).archives && p.exists() {
                continue;
            }
            if let Some(archive) = state.db.archive_by_id(id) {
                let _ = crate::archive_cache::drop_archive_cache(state, &archive);
            }
            let _ = state.db.delete_archive(id);
            state.set_scan_status(|s| s.removed += 1);
        }
    }

    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }
    state.db.set_meta("last_scan_at", &util::now_local_string())?;
    state.db.set_meta("scan_done", "1")?;
    state.refresh_scan_counts();
    let cleanup_ms = cleanup_started.elapsed().as_millis() as u64;
    let external_note = if external_roots.is_empty() {
        String::new()
    } else {
        format!("；{} 个目录使用 filehash.db", external_roots.len())
    };
    let (thumb_total, thumb_done, thumb_errors, thumb_skipped) = state
        .scan
        .lock()
        .map(|s| (s.thumb_total, s.thumb_done, s.thumb_errors, s.thumb_skipped))
        .unwrap_or((0, 0, 0, false));
    let thumb_note = if thumb_skipped {
        if thumb_total > 0 {
            format!(
                "；原图模式跳过图片缩略图，视频封面 {}/{}（失败 {}）",
                thumb_done, thumb_total, thumb_errors
            )
        } else {
            "；原图模式跳过图片缩略图".to_string()
        }
    } else if thumb_total > 0 {
        format!(
            "；缩略图与视频封面 {}/{}（失败 {}）",
            thumb_done, thumb_total, thumb_errors
        )
    } else {
        String::new()
    };
    state.set_scan_status(|s| {
        s.phase = "done".into();
        s.cancelled = false;
        s.cleanup_ms = cleanup_ms;
        s.total_ms = scan_started.elapsed().as_millis() as u64;
        s.finished_at = Some(util::now_local_string());
        s.current.clear();
        s.message = format!(
            "完成：新增 {}，更新 {}，未变 {}，移除 {}，错误 {}{}{}",
            s.added, s.updated, s.skipped, s.removed, s.errors, thumb_note, external_note
        );
    });
    Ok(ScanOutcome::Completed)
}

fn platform_path(path: PathBuf) -> PathBuf {
    PathBuf::from(
        path.to_string_lossy()
            .replace('\\', "/")
            .replace('/', &std::path::MAIN_SEPARATOR.to_string()),
    )
}

fn external_file_path(
    cfg: &crate::config::Config,
    base: &Path,
    root: &Path,
    favorite_root: Option<&Path>,
    rel_path: &str,
) -> Option<PathBuf> {
    let normalized = rel_path.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let rel = PathBuf::from(&normalized);
    if rel.is_absolute()
        || rel
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let path = platform_path(root.join(&rel));
    if !path.is_file()
        || favorite_root.is_some_and(|favorite| is_same_or_child(&path, favorite))
        || cfg.is_under_excluded(base, &path)
    {
        return None;
    }
    if let Some(parent) = rel.parent() {
        for component in parent.components() {
            if let Component::Normal(name) = component {
                if util::is_hidden_dir(&name.to_string_lossy()) {
                    return None;
                }
            }
        }
    }
    Some(path)
}

fn import_indexed_media(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
    indexed: &IndexedMeta,
) -> anyhow::Result<ProcessOutcome> {
    let path_str = util::path_string(path);
    // 走 filehash 索引时也要补创建时间：索引里只有修改时间，缺失时用它兜底。
    let created_at = fs::metadata(path)
        .ok()
        .map(|meta| file_created(&meta, indexed.mtime))
        .unwrap_or(indexed.mtime);
    let existing = state.db.existing_fingerprint(&path_str);
    if let Some((old_size, old_mtime, _, old_thumb, old_source)) = &existing {
        if *old_size == indexed.size
            && *old_mtime == indexed.mtime
            && !old_thumb.is_empty()
            && old_source == source
        {
            state.db.ensure_media_created_at(&path_str, created_at)?;
            return Ok(ProcessOutcome::Unchanged);
        }
    }

    let name = state
        .db
        .media_name_alias(&path_str)
        .unwrap_or_else(|| util::file_name(path));
    let thumb_key = indexed
        .sha256
        .as_ref()
        .map(|sha| format!("fh{sha}"))
        .unwrap_or_else(|| media::thumb_key(&path_str, indexed.size, indexed.mtime_ns));
    let item = MediaUpsert {
        path: path_str,
        source: source.to_string(),
        name,
        folder: util::folder_string(path),
        kind: kind.to_string(),
        size: indexed.size,
        mtime: indexed.mtime,
        mtime_ns: indexed.mtime_ns,
        created_at,
        width: 0,
        height: 0,
        duration: None,
        thumb_key,
    };
    state.db.upsert_media(&item)?;
    Ok(if existing.is_some() {
        ProcessOutcome::Updated
    } else {
        ProcessOutcome::Added
    })
}

fn is_same_or_child(child: &Path, parent: &Path) -> bool {
    let norm = |value: &Path| {
        value
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let c = norm(child);
    let p = norm(parent);
    c == p || c.starts_with(&(p.clone() + "\\"))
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

/// 扫描阶段只找压缩包中靠前的第一张图片，读取并生成封面；同时从中央目录
/// 统计整个压缩包的文件条目数，不遍历完整条目表，也不要为了计数把大文件
/// 从头读一遍。超过条目数或时间预算就放弃封面，等用户打开预览时再建立完整索引。
fn try_quick_archive_cover(
    state: &AppState,
    path: &Path,
    fingerprint: &str,
) -> anyhow::Result<(i64, Option<i64>)> {
    const MAX_ENTRIES: usize = 64;
    const MAX_TIME: std::time::Duration = std::time::Duration::from_secs(2);

    let zip = crate::zip_read::ZipFile::open(path)?;
    let entry_count = zip
        .entries()
        .iter()
        .filter(|entry| !entry.is_dir && !zip_name_is_junk(&entry.name))
        .count() as i64;
    let started = std::time::Instant::now();
    for entry in zip.entries().iter().take(MAX_ENTRIES) {
        if started.elapsed() > MAX_TIME {
            return Ok((entry_count, None));
        }
        if entry.is_dir || entry.is_encrypted() || zip_name_is_junk(&entry.name) {
            continue;
        }
        let ext = entry
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !util::is_image_ext(&ext) || entry.size > 64 * 1024 * 1024 {
            continue;
        }
        let idx = entry.index as i64;
        match crate::thumbs::ensure_archive_cover(
            state,
            &util::path_string(path),
            fingerprint,
            idx,
        ) {
            Ok(_) => return Ok((entry_count, Some(idx))),
            Err(_) => return Ok((entry_count, None)),
        }
    }
    Ok((entry_count, None))
}

pub(crate) fn describe_zip_error(path: &Path, err: &anyhow::Error) -> String {
    let raw = err.to_string();
    let length = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let mut head = [0u8; 8];
    let read = File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .unwrap_or(0);
    if length < 22 {
        return format!("文件只有 {} 字节，ZIP 未下载完整或已损坏", length);
    }
    if read >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
        return "文件内容实际是 JPEG 图片，不是 ZIP；请改回图片后缀或换正确的压缩包".into();
    }
    if raw.contains("EOCD") {
        return format!("ZIP 缺少 EOCD 目录，文件可能损坏或未下载完整（{}）", raw);
    }
    if !raw.contains("EOCD") && !head.starts_with(b"PK") {
        return format!("文件头不是 ZIP 的 PK 标记，可能不是 ZIP（{}）", raw);
    }
    raw
}

pub(crate) fn index_zip(state: &AppState, archive_id: i64, path: &Path) -> anyhow::Result<()> {
    let zip = crate::zip_read::ZipFile::open(path)?;
    let mut entries: Vec<ArchiveEntryRow> = Vec::new();
    let mut entry_count = 0i64;
    let mut image_count = 0i64;
    let mut cover_entry: Option<i64> = None;

    for entry in zip.entries() {
        if entry.is_dir || zip_name_is_junk(&entry.name) {
            continue;
        }
        let ext = entry
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_image = util::is_image_ext(&ext);
        let idx = entry.index as i64;
        if is_image && cover_entry.is_none() {
            cover_entry = Some(idx);
        }
        entry_count += 1;
        if is_image {
            image_count += 1;
        }
        entries.push(ArchiveEntryRow {
            idx,
            name: entry.name.clone(),
            size: entry.size.min(i64::MAX as u64) as i64,
            crc: Some(entry.crc32 as i64),
            is_image,
            width: 0,
            height: 0,
            mtime: entry.mtime,
        });
    }

    state
        .db
        .replace_archive_entries(archive_id, &entries, entry_count, image_count, cover_entry)?;
    if let Some(idx) = cover_entry {
        if let Some(archive) = state.db.archive_by_id(archive_id) {
            let _ = crate::thumbs::ensure_archive_cover(
                state,
                &archive.path,
                &archive.fingerprint,
                idx,
            );
        }
    }
    Ok(())
}

fn process_media(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
) -> anyhow::Result<ProcessOutcome> {
    process_media_timed(state, path, kind, source).map(|(outcome, _)| outcome)
}

fn process_media_timed(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
) -> anyhow::Result<(ProcessOutcome, u64)> {
    let meta = fs::metadata(path)?;
    let size = meta.len() as i64;
    let (mtime, mtime_ns) = file_mtime(&meta);
    let created_at = file_created(&meta, mtime);
    let path_str = util::path_string(path);
    let existing = state.db.existing_fingerprint(&path_str);
    if let Some((old_size, old_mtime, old_mtime_ns, thumb, old_source)) = &existing {
        if *old_size == size
            && *old_mtime == mtime
            && *old_mtime_ns == mtime_ns
            && !thumb.is_empty()
            && old_source == source
        {
            // 内容没变，但创建时间可能不同（旧库回填的是修改时间），补写一次。
            state.db.ensure_media_created_at(&path_str, created_at)?;
            return Ok((ProcessOutcome::Unchanged, 0));
        }
    }

    let probe_started = Instant::now();
    let probe = if kind == "video" {
        media::probe_video(path, state.ffmpeg_path().as_deref())
    } else {
        media::probe_image(path)
    };
    let probe_ms = probe_started.elapsed().as_millis() as u64;
    // 旧库第一次扫描只回填 mtime_ns，继续复用旧缓存键，避免全库重新生成缩略图。
    let key = match &existing {
        Some((_, old_mtime, old_mtime_ns, thumb, _))
            if !thumb.is_empty() && *old_mtime_ns == 0 && *old_mtime == mtime =>
        {
            thumb.clone()
        }
        _ => media::thumb_key(&path_str, size, mtime_ns),
    };
    let name = state
        .db
        .media_name_alias(&path_str)
        .unwrap_or_else(|| util::file_name(path));
    let item = MediaUpsert {
        path: path_str,
        source: source.to_string(),
        name,
        folder: util::folder_string(path),
        kind: kind.to_string(),
        size,
        mtime,
        mtime_ns,
        created_at,
        width: probe.width,
        height: probe.height,
        duration: probe.duration,
        thumb_key: key,
    };
    state.db.upsert_media(&item)?;
    Ok((
        if existing.is_some() {
            ProcessOutcome::Updated
        } else {
            ProcessOutcome::Added
        },
        probe_ms,
    ))
}

/// 把单个已落盘的文件纳入媒体索引，供收藏等即时操作使用。
pub(crate) fn index_media_file(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
) -> anyhow::Result<()> {
    process_media(state, path, kind, source).map(|_| ())
}

/// 文件创建时间；某些文件系统或跨盘拷贝会缺失，缺失时回退修改时间。
fn file_created(meta: &fs::Metadata, fallback: i64) -> i64 {
    meta.created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .filter(|secs| *secs > 0)
        .unwrap_or(fallback)
}

fn file_mtime(meta: &fs::Metadata) -> (i64, i64) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| {
            (
                d.as_secs() as i64,
                d.as_nanos().min(i64::MAX as u128) as i64,
            )
        })
        .unwrap_or((0, 0))
}

pub fn status(state: &AppState) -> ScanStatus {
    state.scan.lock().map(|s| s.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::platform_path;
    use std::path::{Path, PathBuf};

    #[test]
    fn platform_path_normalizes_filehash_separators() {
        let path = platform_path(PathBuf::from("D:/相册/a/b.png"));
        assert!(path.ends_with(Path::new("a").join("b.png")));
        if std::path::MAIN_SEPARATOR == '/' {
            assert!(path.to_string_lossy().contains('/'));
        } else {
            assert!(!path.to_string_lossy().contains('/'));
        }
    }
}
