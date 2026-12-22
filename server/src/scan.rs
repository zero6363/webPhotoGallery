use crate::config::Config;
use crate::db::{ArchiveEntryRow, MediaFull, MediaUpsert};
use crate::media;
use crate::state::{AppState, JobOrigin, QueueItem, ScanJob, ScanStatus, ScanSummary};
use crate::thumbs;
use crate::util;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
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
    enqueue_scan(state, path, JobOrigin::Manual)
}

fn queue_items(queue: &VecDeque<ScanJob>) -> Vec<QueueItem> {
    queue
        .iter()
        .map(|job| QueueItem {
            id: job.id,
            label: scan_scope_label(job.path.as_deref()),
            origin: job.origin.as_str(),
            origin_label: job.origin.label(),
            requested_at: job.requested_at,
        })
        .collect()
}

/// 自动任务入队结果。只有 `Enqueued` 才算真正领取了本轮待扫批次；
/// 同范围任务已在运行/排队或被拒绝时，调用方必须保留待扫状态等待重试。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Enqueued,
    /// 已有同范围任务正在运行或排队，本次没有新建任务。
    AlreadyScheduled,
    /// 被拒绝（正在终止收尾或目录不可用等）。
    Rejected,
}

/// 把一次扫描加入队列。手动与自动扫描共用同一个队列，
/// 所以自动任务不会和手动任务并行抢磁盘。
pub fn enqueue_scan(state: &AppState, path: Option<String>, origin: JobOrigin) -> bool {
    enqueue_job(state, path, origin, None) != EnqueueOutcome::Rejected
}

/// 自动扫描入队：`scope` 是实际扫描范围（当前根或子目录），
/// `auto_root` 始终是配置里的扫描根，用来把完成结果写回根记录。
pub fn enqueue_auto_scan(
    state: &AppState,
    scope: String,
    auto_root: String,
    origin: JobOrigin,
) -> EnqueueOutcome {
    enqueue_job(state, Some(scope), origin, Some(auto_root))
}

fn enqueue_job(
    state: &AppState,
    path: Option<String>,
    origin: JobOrigin,
    auto_root: Option<String>,
) -> EnqueueOutcome {
    // 上一次扫描还在终止收尾时不允许再入队，避免新旧任务共用取消标志。
    if state.scan_cancel_requested.load(Ordering::Acquire) {
        return EnqueueOutcome::Rejected;
    }
    let requested = path
        .map(|value| crate::config::clean_path(&value))
        .filter(|value| !value.is_empty());
    if let Some(target) = &requested {
        if !Path::new(target).is_dir() {
            return EnqueueOutcome::Rejected;
        }
    }

    let label = scan_scope_label(requested.as_deref());
    let items = {
        let Ok(mut queue) = state.scan_queue.lock() else {
            return EnqueueOutcome::Rejected;
        };
        let active_same = state
            .scan
            .lock()
            .map(|status| status.running && status.scope == label)
            .unwrap_or(false);
        if active_same
            || queue
                .iter()
                .any(|job| scan_scope_label(job.path.as_deref()) == label)
        {
            return EnqueueOutcome::AlreadyScheduled;
        }
        let id = state.scan_job_seq.fetch_add(1, Ordering::AcqRel);
        let epoch = state.scan_queue_epoch.load(Ordering::Acquire);
        queue.push_back(ScanJob {
            id,
            path: requested.clone(),
            auto_root,
            origin,
            requested_at: util::now_unix(),
            epoch,
        });
        queue_items(&queue)
    };

    state.set_scan_status(|status| {
        // 没有运行中的任务时，队列里的第一个任务马上会成为当前任务，
        // 界面只展示真正还在等待的任务。
        let skip = if status.running { 0 } else { 1 };
        let waiting: Vec<QueueItem> = items.iter().skip(skip).cloned().collect();
        status.queued = waiting.len();
        status.queue = waiting;
        if !status.running {
            status.scope = label.clone();
            status.phase = "queued".into();
            status.message = format!("已加入扫描队列：{}（{}触发）", label, origin.label());
        }
    });

    if !state.scan_worker_running.swap(true, Ordering::AcqRel) {
        let state = state.clone();
        std::thread::spawn(move || scan_queue_worker(state));
    }
    EnqueueOutcome::Enqueued
}

/// 只停止当前正在执行的扫描，队列里的其它任务保留并继续执行。
pub fn cancel_current(state: &AppState) -> bool {
    let running = state.scan.lock().map(|s| s.running).unwrap_or(false);
    if !running {
        return false;
    }
    state.scan_cancel_requested.store(true, Ordering::Release);
    state.set_scan_status(|s| {
        s.phase = "cancelling".into();
        s.message = "正在停止当前扫描：当前文件处理完后停止，已完成的进度会保留，队列中其它任务继续".into();
    });
    true
}

/// 清空尚未开始的扫描队列；正在执行的扫描不受影响。
pub fn clear_queue(state: &AppState) -> bool {
    let removed = {
        let Ok(mut queue) = state.scan_queue.lock() else {
            return false;
        };
        let count = queue.len();
        if count > 0 {
            queue.clear();
            // 递增代次，让已经被 worker 弹出但尚未开始的任务作废。
            state.scan_queue_epoch.fetch_add(1, Ordering::AcqRel);
        }
        count
    };
    if removed == 0 {
        return false;
    }
    state.set_scan_status(|s| {
        s.queued = 0;
        s.queue.clear();
        if !s.running {
            s.phase = "cancelled".into();
            s.cancelled = true;
            s.scope.clear();
            s.current.clear();
            s.finished_at = Some(util::now_local_string());
        }
        s.message = format!("已清空扫描队列：{removed} 个等待中的任务已取消");
    });
    true
}

/// 删除队列中的单个任务（按 id）。删不到返回 false——
/// 通常意味着它刚好被 worker 取走开始执行了，前端按“已经在跑”处理即可。
pub fn remove_queued(state: &AppState, id: u64) -> bool {
    let removed = {
        let Ok(mut queue) = state.scan_queue.lock() else {
            return false;
        };
        let before = queue.len();
        queue.retain(|job| job.id != id);
        before != queue.len()
    };
    if !removed {
        return false;
    }
    let items = state
        .scan_queue
        .lock()
        .map(|queue| queue_items(&queue))
        .unwrap_or_default();
    state.set_scan_status(|s| {
        s.queued = items.len();
        s.queue = items;
        if !s.running && s.queued == 0 {
            s.phase = "cancelled".into();
            s.cancelled = true;
        }
    });
    true
}

/// 停止当前扫描并清空整个队列。
pub fn cancel_all(state: &AppState) -> bool {
    let (running, queued) = state
        .scan
        .lock()
        .map(|s| (s.running, s.queued))
        .unwrap_or((false, 0));
    if !running && queued == 0 {
        return false;
    }
    let removed = {
        let Ok(mut queue) = state.scan_queue.lock() else {
            return false;
        };
        let count = queue.len();
        queue.clear();
        state.scan_queue_epoch.fetch_add(1, Ordering::AcqRel);
        count
    };

    if running {
        state.scan_cancel_requested.store(true, Ordering::Release);
        state.set_scan_status(|s| {
            s.phase = "cancelling".into();
            s.message = format!(
                "正在停止全部扫描：当前文件处理完后停止，另有 {removed} 个等待中的任务已取消"
            );
            s.queued = 0;
            s.queue.clear();
        });
    } else {
        state.scan_cancel_requested.store(false, Ordering::Release);
        state.set_scan_status(|s| {
            s.running = false;
            s.phase = "cancelled".into();
            s.cancelled = true;
            s.queued = 0;
            s.queue.clear();
            s.current.clear();
            s.scope.clear();
            s.finished_at = Some(util::now_local_string());
            s.message = "已全部停止：等待中的扫描任务已取消".into();
        });
    }
    true
}

fn is_cancelled(state: &AppState) -> bool {
    state.scan_cancel_requested.load(Ordering::Acquire)
}

fn finish_cancelled_scan(state: &AppState, started: Instant) -> ScanOutcome {
    state.refresh_scan_counts();
    let _ = state.db.set_meta("cache_measured_at", "");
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

/// 扫描阶段的最小文件体积（字节）。0 表示关闭过滤。
fn min_media_bytes(cfg: &Config) -> u64 {
    u64::from(cfg.min_media_size_kb) * 1024
}

/// 体积过小且能读到元数据的文件直接跳过；元数据读不到时交给后续探测报错，
/// 不在这里把可能有效的文件误杀。
fn is_too_small(meta: Option<&fs::Metadata>, min_bytes: u64) -> bool {
    min_bytes > 0 && meta.is_some_and(|m| m.len() < min_bytes)
}

/// 设置页保存扫描内容后立即移除已关闭/已删除目录下的旧索引。
/// 只处理原本或现在属于某个扫描根目录的记录，避免误删旧版导入数据。
/// 返回（清理的媒体数，清理的压缩包数）。
pub fn purge_scope_changes(
    state: &AppState,
    old_cfg: &Config,
    new_cfg: &Config,
) -> (usize, usize) {
    // 大多数“保存设置”只改了缩略图、主题、密码等，扫描范围完全没变。
    // 先比较范围签名，避免为了确认“无需清理”而把所有媒体/压缩包路径读一遍。
    // 最小体积阈值变化时也要复查一次：之前入库的 256B 占位图应立即消失。
    let min_size_changed = old_cfg.min_media_size_kb != new_cfg.min_media_size_kb;
    let scope_unchanged = old_cfg.scan_roots == new_cfg.scan_roots
        && old_cfg.scan_root_options == new_cfg.scan_root_options
        && old_cfg.scan_photos == new_cfg.scan_photos
        && old_cfg.scan_archives == new_cfg.scan_archives
        && !min_size_changed;
    if scope_unchanged {
        return (0, 0);
    }
    let new_min_bytes = min_media_bytes(new_cfg);

    // 只收集待删除的 id，按页读取，避免把全库行一次性装进内存。
    // 缩略图、封面和解压缓存这里故意不删：用户可能只是暂时把目录移出
    // 扫描范围，重新加回来后同样的路径/大小/修改时间能直接复用缓存；
    // 真正回收交给设置页的“清理失效缓存”。
    let mut media_to_delete: Vec<i64> = Vec::new();
    let mut after_id = 0i64;
    loop {
        let rows = state.db.media_paths_page(after_id, 1000);
        if rows.is_empty() {
            break;
        }
        for (id, path, size, _, _, source, missing) in rows {
            after_id = id;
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
            let too_small = min_size_changed
                && new_min_bytes > 0
                && size >= 0
                && (size as u64) < new_min_bytes;
            if still_allowed && !too_small {
                continue;
            }
            media_to_delete.push(id);
        }
    }

    let mut media_removed = 0usize;
    for chunk in media_to_delete.chunks(500) {
        match state.db.delete_media_batch(chunk) {
            Ok(()) => media_removed += chunk.len(),
            Err(_) => {
                // 批量失败时退回逐条删除，尽量保留已成功的部分。
                for id in chunk {
                    if state.db.delete_media(*id).is_ok() {
                        media_removed += 1;
                    }
                }
            }
        }
    }

    let mut archive_ids: Vec<i64> = Vec::new();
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
        archive_ids.push(id);
    }

    let mut archives_removed = 0usize;
    for chunk in archive_ids.chunks(500) {
        match state.db.delete_archive_batch(chunk) {
            Ok(()) => archives_removed += chunk.len(),
            Err(_) => {
                for id in chunk {
                    if state.db.delete_archive(*id).is_ok() {
                        archives_removed += 1;
                    }
                }
            }
        }
    }

    if media_removed > 0 || archives_removed > 0 {
        state.refresh_scan_counts();
    }
    (media_removed, archives_removed)
}

fn append_scan_warning(status: &mut ScanStatus, message: String) {
    // 明细逐条保存，最新插到最前，最多保留 200 条，避免超大库扫描时无限增长。
    if !status.warnings.iter().any(|item| item == &message) {
        status.warnings.insert(0, message.clone());
        if status.warnings.len() > 200 {
            status.warnings.truncate(200);
        }
    }
    // 兼容旧字段：拼接纯文本供旧前端与日志使用。
    if status.warning.is_empty() {
        status.warning = message;
    } else if status.warning.len() < 1200 && !status.warning.contains(&message) {
        status.warning.push_str("；");
        status.warning.push_str(&message);
    }
}

/// 缩略图失败后退避多久再重试（秒）。固定坏文件（错后缀、损坏等）不必每次扫描重解码。
const THUMB_FAIL_BACKOFF_SECS: i64 = 24 * 3600;

fn generate_scan_thumb(
    state: &AppState,
    ctx: &thumbs::ThumbContext,
    index: &thumbs::ThumbCacheIndex,
    item: &MediaFull,
    failures: &HashMap<String, i64>,
) {
    let thumb_started = Instant::now();
    let kind = item.kind.as_str();
    let name = item.name.clone();
    let label = if kind == "video" {
        "视频封面"
    } else {
        "图片缩略图"
    };
    // 退避期内跳过：避免固定坏文件反复消耗解码开销。
    // 缓存已命中的文件 ensure_thumb_indexed 内部会立即返回，这里只多一次内存查找。
    if let Some(&failed_at) = failures.get(&item.thumb_key) {
        if crate::util::now_unix().saturating_sub(failed_at) < THUMB_FAIL_BACKOFF_SECS {
            state.set_scan_status(|s| {
                s.thumb_done += 1;
                s.thumb_lazy = true;
            });
            return;
        }
    }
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
    match thumbs::ensure_thumb_indexed(state, ctx, index, item, "grid", None) {
        Ok(_) => {
            state.db.clear_thumb_failure(&item.thumb_key);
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
            // 记录失败时间，之后 24h 内跳过这个坏文件，避免每次扫描重复解码。
            state.db.mark_thumb_failure(&item.thumb_key, crate::util::now_unix());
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
                // {:#} 展开 anyhow 的完整错误链，避免只剩最外层“系统 HEIF 解码失败”看不到原因。
                append_scan_warning(s, format!("{}生成失败 {}：{:#}", label, name, err));
            });
        }
    }
}

/// 扫描阶段验证压缩包封面文件是否还在；有已知封面条目时直接补生成，
/// 未索引且从未尝试过时才重新快速找第一张图。
fn ensure_scan_archive_cover(
    state: &AppState,
    ctx: &thumbs::ThumbContext,
    path: &Path,
    archive_id: i64,
) {
    let ext = util::extension_lower(path);
    if !matches!(ext.as_str(), "zip" | "cbz") {
        return;
    }
    let Some(archive) = state.db.archive_by_id(archive_id) else {
        return;
    };
    if archive.entry_count < 0 && archive.cover_checked_at.is_none() {
        match try_quick_archive_cover(ctx, path, &archive.fingerprint) {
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
    }    let idx = archive.cover_entry.or_else(|| {
        if archive.entry_count >= 0 && archive.image_count > 0 {
            state
                .db
                .archive_entries_write(archive.id, true)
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
    match crate::thumbs::ensure_archive_cover_with_context(
        ctx,
        &util::path_string(path),
        &archive.fingerprint,
        idx,
    ) {
        Ok(_) => {
            let _ = state.db.set_archive_cover_ready(archive_id, true);
        }
        Err(err) => {
            let _ = state.db.set_archive_cover_ready(archive_id, false);
            state.set_scan_status(|s| {
                s.errors += 1;
                append_scan_warning(
                    s,
                    format!("压缩包封面生成失败 {}：{}", archive.name, err),
                );
            });
        }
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
            state.scan_current_job.lock().ok().map(|mut slot| *slot = None);
            state.set_scan_status(|s| {
                s.running = false;
                s.queued = 0;
                s.queue.clear();
                if s.phase != "error" && s.phase != "cancelled" {
                    s.phase = "done".into();
                }
                s.finished_at = Some(util::now_local_string());
            });
            state.force_scan_revision();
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

        // 队列被清空（清空队列 / 全部停止）后，代次会前进；
        // 已经被弹出但还没开始的任务直接作废，不再启动。
        if job.epoch != state.scan_queue_epoch.load(Ordering::Acquire) {
            continue;
        }

        // 「停止当前」可能发生在两个任务之间：这时的取消标志属于刚结束的
        // 那个任务，清掉后继续执行队列里的下一个，不吞掉别人的任务。
        if state.scan_cancel_requested.swap(false, Ordering::AcqRel) {
            let queued = state
                .scan_queue
                .lock()
                .map(|queue| queue.len())
                .unwrap_or(0);
            if queued == 0 {
                state.set_scan_status(|s| {
                    s.running = false;
                    s.phase = "cancelled".into();
                    s.cancelled = true;
                    s.queued = 0;
                    s.queue.clear();
                    s.current.clear();
                    s.finished_at = Some(util::now_local_string());
                    s.message = "已停止扫描：任务在开始前被取消".into();
                });
                state.scan_worker_running.store(false, Ordering::Release);
                break;
            }
        }

        let items = {
            let Ok(queue) = state.scan_queue.lock() else {
                continue;
            };
            queue_items(&queue)
        };
        let scope = scan_scope_label(job.path.as_deref());
        if let Ok(mut slot) = state.scan_current_job.lock() {
            *slot = Some(job.clone());
        }
        state.set_scan_status(|s| {
            s.running = true;
            s.phase = "collect".into();
            s.cancelled = false;
            s.scope = scope.clone();
            s.origin = job.origin.as_str();
            s.origin_label = job.origin.label();
            s.queued = items.len();
            s.queue = items;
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
            s.thumb_lazy = false;
            s.warning.clear();
            s.warnings.clear();
            s.current.clear();
            s.message = format!("正在收集文件…（{}）", scope);
            s.started_at = Some(util::now_local_string());
            s.finished_at = None;
        });

        let started = Instant::now();
        let outcome = match scan_worker(&state, job.path.as_deref().map(Path::new)) {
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
        crate::auto_scan::record_scan_finished(
            &state,
            job.auto_root.as_deref(),
            job.path.as_deref(),
            job.origin,
            outcome == ScanOutcome::Cancelled,
            started.elapsed().as_millis() as u64,
        );
        if let Ok(mut slot) = state.scan_current_job.lock() {
            *slot = None;
        }

        // 「停止当前」只结束当前任务：清掉标志后继续跑队列里剩下的任务。
        if outcome == ScanOutcome::Cancelled {
            state.scan_cancel_requested.store(false, Ordering::Release);
            let items = state
                .scan_queue
                .lock()
                .map(|queue| queue_items(&queue))
                .unwrap_or_default();
            if items.is_empty() {
                state.set_scan_status(|s| {
                    s.running = false;
                    s.phase = "cancelled".into();
                    s.cancelled = true;
                    s.queued = 0;
                    s.queue.clear();
                    s.finished_at = Some(util::now_local_string());
                    s.message = "已停止当前扫描：已完成的进度保留".into();
                });
                state.scan_worker_running.store(false, Ordering::Release);
                break;
            }
            state.set_scan_status(|s| {
                s.running = true;
                s.queued = items.len();
                s.queue = items;
                s.message = "已停止当前扫描，继续执行队列中的下一个任务…".into();
            });
            continue;
        }
        state.scan_cancel_requested.store(false, Ordering::Release);

        let remaining = state
            .scan_queue
            .lock()
            .map(|queue| queue_items(&queue))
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

struct MediaJob {
    path: PathBuf,
    kind: &'static str,
    source: &'static str,
    thumb: bool,
    /// 遍历时已从 WalkDir 取到的元数据，避免 prepare_media 再 stat 一次。
    /// Windows 上 walkdir 复用 FindFirstFile 结果，取它不额外 syscall。
    meta: Option<fs::Metadata>,
}

const SCAN_DB_BATCH: usize = 512;

struct PreparedMedia {
    outcome: ProcessOutcome,
    probe_ms: u64,
    item: Option<MediaFull>,
    upsert: Option<MediaUpsert>,
    created_at: i64,
    /// 实况图检测结果；None 表示这张图片不是实况图。
    live: Option<crate::live::LiveInfo>,
}

struct PendingMedia {
    upsert: MediaUpsert,
    outcome: ProcessOutcome,
    probe_ms: u64,
    info_ms: u64,
    thumb: bool,
    live: Option<crate::live::LiveInfo>,
}

fn record_media_outcome(
    state: &AppState,
    path: &str,
    kind: &str,
    outcome: ProcessOutcome,
    info_ms: u64,
    probe_ms: u64,
) {
    state.set_scan_status(|s| {
        s.media_info_ms += info_ms;
        s.probe_ms += probe_ms;
        if kind == "video" {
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
        s.current = util::file_name(Path::new(path));
    });
}

fn record_media_error(
    state: &AppState,
    path: &str,
    thumb: bool,
    info_ms: u64,
    err: impl std::fmt::Display,
) {
    state.set_scan_status(|s| {
        s.media_info_ms += info_ms;
        s.errors += 1;
        if thumb {
            s.thumb_done += 1;
            s.thumb_errors += 1;
        }
        s.done += 1;
        s.current = util::file_name(Path::new(path));
        s.message = format!("跳过: {} ({})", path, err);
    });
}

fn process_media_job(
    state: &AppState,
    job: MediaJob,
    ctx: &thumbs::ThumbContext,
    index: &thumbs::ThumbCacheIndex,
    media_index: Option<&ScanMediaIndex>,
    thumb_failures: &HashMap<String, i64>,
    pending: &mut Vec<PendingMedia>,
    created_updates: &mut Vec<(String, i64)>,
) {
    let path_str = util::path_string(&job.path);
    let info_started = Instant::now();
    let walked_meta = job.meta.as_ref();
    match prepare_media(
        state,
        &job.path,
        job.kind,
        job.source,
        job.thumb,
        media_index,
        walked_meta,
    ) {
        Ok(prepared) => {
            let info_ms = info_started.elapsed().as_millis() as u64;
            if let Some(item) = prepared.item {
                if item.created_at != prepared.created_at {
                    created_updates.push((item.path.clone(), prepared.created_at));
                }
                if job.thumb {
                    generate_scan_thumb(state, ctx, index, &item, thumb_failures);
                }
                record_media_outcome(
                    state,
                    &item.path,
                    &item.kind,
                    prepared.outcome,
                    info_ms,
                    prepared.probe_ms,
                );
            } else if let Some(upsert) = prepared.upsert {
                pending.push(PendingMedia {
                    upsert,
                    outcome: prepared.outcome,
                    probe_ms: prepared.probe_ms,
                    info_ms,
                    thumb: job.thumb,
                    live: prepared.live,
                });
            } else {
                record_media_error(
                    state,
                    &path_str,
                    job.thumb,
                    info_ms,
                    "内部错误：媒体记录既未命中也没有待写入数据",
                );
            }
        }
        Err(err) => {
            let info_ms = info_started.elapsed().as_millis() as u64;
            record_media_error(state, &path_str, job.thumb, info_ms, err);
        }
    }
}

fn flush_media_batch(
    state: &AppState,
    ctx: &thumbs::ThumbContext,
    index: &thumbs::ThumbCacheIndex,
    thumb_failures: &HashMap<String, i64>,
    pending: &mut Vec<PendingMedia>,
    created_updates: &mut Vec<(String, i64)>,
) {
    if !created_updates.is_empty() {
        let updates = std::mem::take(created_updates);
        if let Err(err) = state.db.update_media_created_at_batch(&updates) {
            let count = updates.len();
            state.set_scan_status(|s| {
                s.errors += count;
                append_scan_warning(
                    s,
                    format!("批量回填创建时间失败（{} 条）：{}", count, err),
                );
            });
        }
    }
    if pending.is_empty() {
        return;
    }

    let batch = std::mem::take(pending);
    let upserts: Vec<MediaUpsert> = batch.iter().map(|p| p.upsert.clone()).collect();
    match state.db.upsert_media_batch(&upserts) {
        Ok(items) => {
            let mut returned = items.into_iter();
            for item in batch {
                let Some(row) = returned.next() else {
                    record_media_error(
                        state,
                        &item.upsert.path,
                        item.thumb,
                        item.info_ms,
                        "批量写入后未返回媒体记录",
                    );
                    continue;
                };
                if let Some(live) = &item.live {
                    if let Err(err) = state.db.set_live_info(
                        &row.path,
                        live.kind.as_str(),
                        live.video_offset,
                        live.video_len,
                        live.video_path.as_deref().and_then(|p| p.to_str()),
                    ) {
                        record_media_error(
                            state,
                            &row.path,
                            item.thumb,
                            item.info_ms,
                            &anyhow::anyhow!("写入实况图信息失败: {err}"),
                        );
                    }
                } else if row.kind == "image" {
                    // 已探测但非实况图，打标记避免下次扫描重复检测。
                    let _ = state.db.mark_live_checked(&row.path);
                }
                if item.thumb {
                    generate_scan_thumb(state, ctx, index, &row, thumb_failures);
                }
                record_media_outcome(
                    state,
                    &row.path,
                    &row.kind,
                    item.outcome,
                    item.info_ms,
                    item.probe_ms,
                );
            }
        }
        Err(err) => {
            for item in batch {
                record_media_error(
                    state,
                    &item.upsert.path,
                    item.thumb,
                    item.info_ms,
                    &err,
                );
            }
        }
    }
}

fn run_media_jobs(
    state: &AppState,
    jobs: Vec<MediaJob>,
    threads: usize,
    ctx: &thumbs::ThumbContext,
    index: &thumbs::ThumbCacheIndex,
    media_index: &ScanMediaIndex,
    thumb_failures: &HashMap<String, i64>,
) -> bool {
    if jobs.is_empty() {
        return is_cancelled(state);
    }
    let threads = threads.max(1).min(jobs.len());
    let queue = Arc::new(Mutex::new(jobs.into_iter().collect::<VecDeque<_>>()));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let queue = Arc::clone(&queue);
            scope.spawn(move || {
                let mut pending: Vec<PendingMedia> = Vec::with_capacity(SCAN_DB_BATCH);
                let mut created_updates: Vec<(String, i64)> = Vec::with_capacity(SCAN_DB_BATCH);
                loop {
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
                    process_media_job(
                        state,
                        job,
                        ctx,
                        index,
                        Some(media_index),
                        thumb_failures,
                        &mut pending,
                        &mut created_updates,
                    );
                    if pending.len() >= SCAN_DB_BATCH
                        || created_updates.len() >= SCAN_DB_BATCH
                    {
                        flush_media_batch(
                            state,
                            ctx,
                            index,
                            thumb_failures,
                            &mut pending,
                            &mut created_updates,
                        );
                    }
                }
                // 取消时也把已经探测好的记录落盘，避免下一次扫描重复 probe。
                flush_media_batch(state, ctx, index, thumb_failures, &mut pending, &mut created_updates);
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
    let min_bytes = min_media_bytes(&cfg);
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
    let mut files: Vec<(PathBuf, &'static str, Option<fs::Metadata>)> = Vec::new();
    let mut favorite_files: Vec<(PathBuf, &'static str, Option<fs::Metadata>)> = Vec::new();
    let mut archive_files: Vec<PathBuf> = Vec::new();
    for root in &kept {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        let scan_options = cfg.scan_options_for_scope(root);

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
                let meta = entry.metadata().ok();
                if is_too_small(meta.as_ref(), min_bytes) {
                    continue;
                }
                files.push((entry.path().to_path_buf(), "image", meta));
            } else if scan_options.photos && util::is_video_ext(&ext) {
                let meta = entry.metadata().ok();
                if is_too_small(meta.as_ref(), min_bytes) {
                    continue;
                }
                files.push((entry.path().to_path_buf(), "video", meta));
            } else if scan_options.archives && util::is_archive_ext(&ext) {
                if is_too_small(entry.metadata().ok().as_ref(), min_bytes) {
                    continue;
                }
                archive_files.push(entry.path().to_path_buf());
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
            if util::is_image_ext(&ext) || util::is_video_ext(&ext) {
                let meta = entry.metadata().ok();
                if is_too_small(meta.as_ref(), min_bytes) {
                    continue;
                }
                let kind = if util::is_image_ext(&ext) { "image" } else { "video" };
                favorite_files.push((entry.path().to_path_buf(), kind, meta));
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
    let image_total = images + favorite_files.iter().filter(|(_, kind, _)| *kind == "image").count();
    let video_total = videos + favorite_files.iter().filter(|(_, kind, _)| *kind == "video").count();
    // 缩略图始终在扫描期后台生成（扫描可以慢慢跑），浏览期只读缓存、
    // 缺图回退原图，优先保障浏览速度。只有“缩略图”图片加载模式才生成
    // 图片缩略图；“原图”模式跳过。视频封面是视频卡片正常显示所必需的。
    let thumb_image_total = if cfg.gallery_image_mode == "original" {
        0
    } else {
        image_total
    };
    let thumb_video_total = video_total;
    let thumb_total = thumb_image_total + thumb_video_total;
    let thumb_skipped = cfg.gallery_image_mode == "original" && image_total > 0;
    let thumb_lazy = false;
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
        s.thumb_lazy = thumb_lazy;
        s.message = if thumb_lazy {
            format!(
                "只建索引，未命中缩略图将在浏览时回退原图；待处理 {} 个文件",
                total
            )
        } else if thumb_skipped {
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

    // 缩略图参数和缓存目录索引在一次扫描内保持不变；放在这里构建一次，
    // 后续每个文件不再 clone Config、重算 render_tag 或逐个 stat 缓存文件。
    let thumb_ctx = thumbs::ThumbContext::new(&cfg, base);
    let thumb_index = if thumb_total > 0 {
        thumbs::ThumbCacheIndex::scan(&thumb_ctx.root)
    } else {
        thumbs::ThumbCacheIndex::default()
    };

    if is_cancelled(state) {
        return Ok(finish_cancelled_scan(state, scan_started));
    }

    let mut seen_media: HashSet<String> = HashSet::new();
    let mut seen_archives: HashSet<String> = HashSet::new();
    let requested_prefix = requested.as_ref().map(|path| util::path_string(path));
    let archive_rows = match &requested_prefix {
        Some(prefix) => state.db.archive_paths_under(prefix),
        None => state.db.all_archive_paths(),
    };
    let mut existing_archives: HashMap<String, String> = archive_rows
        .into_iter()
        .map(|(_, path, fp)| (path, fp))
        .collect();

    // 先把本批媒体整理成独立任务，再按 scan_threads 并发处理。
    // 顺序模式（默认 1）与旧版本行为一致；多线程时每个文件独立完成
    // 索引和缩略图校验，不会改变单个文件的处理顺序语义。
    let mut jobs: Vec<MediaJob> = Vec::with_capacity(files.len() + favorite_files.len());
    // 缩略图始终在扫描阶段生成或校验；原图模式只跳过图片，视频封面仍生成。
    let want_thumb = |kind: &str| kind == "video" || cfg.gallery_image_mode != "original";
    for (path, kind, meta) in &files {
        seen_media.insert(util::path_string(path));
        jobs.push(MediaJob {
            path: path.clone(),
            kind,
            source: "library",
            thumb: want_thumb(kind),
            meta: meta.clone(),
        });
    }
    for (path, kind, meta) in &favorite_files {
        seen_media.insert(util::path_string(path));
        jobs.push(MediaJob {
            path: path.clone(),
            kind,
            source: "favorite",
            thumb: want_thumb(kind),
            meta: meta.clone(),
        });
    }

    // 一次性预加载全库媒体快照：把原本逐文件的 3 次 SQLite 查询（by_path +
    // alias + live_checked）压成一次全表顺序读，prepare_media 全部查内存。
    let media_index = match state.db.all_media_for_scan() {
        Ok(index) => index,
        Err(err) => {
            return Err(anyhow::anyhow!("预加载媒体索引失败：{err}"));
        }
    };
    // 一次读出缩略图失败标记，供退避判断；不逐文件查库。
    let thumb_failures = state.db.all_thumb_failures();
    let media_started = Instant::now();
    let media_cancelled = run_media_jobs(
        state,
        jobs,
        scan_threads,
        &thumb_ctx,
        &thumb_index,
        &media_index,
        &thumb_failures,
    );
    let media_ms = media_started.elapsed().as_millis() as u64;
    state.set_scan_status(|s| {
        s.media_ms = media_ms;
    });
    if media_cancelled {
        return Ok(finish_cancelled_scan(state, scan_started));
    }

    let archive_started = Instant::now();
    for path in &archive_files {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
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
        let previous_archive = state
            .db
            .archive_id_by_path(&path_str)
            .and_then(|id| state.db.archive_by_id(id));

        let archive_id = match state
            .db
            .upsert_archive(&path_str, &name, size, mtime, &fingerprint)
        {
            Ok(id) => id,
            Err(err) => {
                state.set_scan_status(|s| {
                    s.errors += 1;
                    s.done += 1;
                    s.message = format!("压缩包记录失败 {}：{}", name, err);
                });
                continue;
            }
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
            ensure_scan_archive_cover(state, &thumb_ctx, path, archive_id);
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
    // 按 id 分页读取待核对记录，避免把全库路径一次性装进 Vec；内存占用
    // 只与页大小（1000）相关，与图库规模无关。
    let mut after_id = 0i64;
    loop {
        let rows = match &requested_prefix {
            Some(prefix) => state.db.media_paths_under_page(prefix, after_id, 1000),
            None => state.db.media_paths_page(after_id, 1000),
        };
        if rows.is_empty() {
            break;
        }
        for (id, path, _, _, thumb_key, source, missing) in rows {
            after_id = id;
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
    }
    let archive_rows = match &requested_prefix {
        Some(prefix) => state.db.archive_paths_under(prefix),
        None => state.db.all_archive_paths(),
    };
    for (id, path, _) in archive_rows {
        if is_cancelled(state) {
            return Ok(finish_cancelled_scan(state, scan_started));
        }
        if seen_archives.contains(&path) {
            continue;
        }
        let p = Path::new(&path);
        let in_roots = cleanup_roots.iter().any(|r| p.starts_with(r));
        if in_roots || (requested.is_none() && !p.exists()) {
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
    // 扫描会大量补生成缩略图，旧的缓存占用统计不再可信；
    // 置空后设置页显示“尚未统计”，等用户点击清理时再重新统计。
    let _ = state.db.set_meta("cache_measured_at", "");
    state.refresh_scan_counts();
    let cleanup_ms = cleanup_started.elapsed().as_millis() as u64;
    let (thumb_total, thumb_done, thumb_errors, thumb_skipped, thumb_lazy) = state
        .scan
        .lock()
        .map(|s| {
            (
                s.thumb_total,
                s.thumb_done,
                s.thumb_errors,
                s.thumb_skipped,
                s.thumb_lazy,
            )
        })
        .unwrap_or((0, 0, 0, false, false));
    let thumb_note = if thumb_lazy {
        "；缩略图未预生成，浏览时未命中将回退原图".to_string()
    } else if thumb_skipped {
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
            "完成：新增 {}，更新 {}，未变 {}，移除 {}，错误 {}{}",
            s.added, s.updated, s.skipped, s.removed, s.errors, thumb_note
        );
    });
    state.force_scan_revision();
    Ok(ScanOutcome::Completed)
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

pub(crate) fn zip_name_is_junk(name: &str) -> bool {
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
    ctx: &thumbs::ThumbContext,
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
        match crate::thumbs::ensure_archive_cover_with_context(
            ctx,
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
            let ready = crate::thumbs::ensure_archive_cover(
                state,
                &archive.path,
                &archive.fingerprint,
                idx,
            )
            .is_ok();
            let _ = state.db.set_archive_cover_ready(archive_id, ready);
        }
    } else {
        let _ = state.db.set_archive_cover_ready(archive_id, false);
    }
    Ok(())
}

fn process_media(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
) -> anyhow::Result<ProcessOutcome> {
    let prepared = prepare_media(state, path, kind, source, true, None, None)?;
    if let Some(upsert) = &prepared.upsert {
        state.db.upsert_media(upsert)?;
    } else if let Some(item) = &prepared.item {
        if item.created_at != prepared.created_at {
            state.db
                .ensure_media_created_at(&item.path, prepared.created_at)?;
        }
    }
    Ok(prepared.outcome)
}

/// 探测并准备一条媒体记录。未变记录直接返回数据库中的完整行，供缩略图阶段
/// 复用；新增/更新记录只在这里探测，真正落库交给扫描批次统一提交。
/// 扫描开始时一次性预加载的全库媒体索引（path → 快照）。多线程 worker 只读共享。
pub(crate) type ScanMediaIndex = HashMap<String, crate::db::ScanMediaEntry>;

fn prepare_media(
    state: &AppState,
    path: &Path,
    kind: &str,
    source: &str,
    need_thumb: bool,
    index: Option<&ScanMediaIndex>,
    walked_meta: Option<&fs::Metadata>,
) -> anyhow::Result<PreparedMedia> {
    let meta;
    let meta_ref = if let Some(m) = walked_meta {
        m
    } else {
        meta = fs::metadata(path)?;
        &meta
    };
    let size = meta_ref.len() as i64;
    let (mtime, mtime_ns) = file_mtime(meta_ref);
    let created_at = file_created(meta_ref, mtime);
    let path_str = util::path_string(path);
    // 有预加载索引时全查内存；无索引（收藏即时索引等单文件路径）回退到逐条查库。
    let from_index = index.and_then(|m| m.get(&path_str));
    let (existing, live_checked, name_alias) = if let Some(entry) = from_index {
        // 命中索引：三个值一次拿到，零 DB 查询。
        (
            Some(entry.media.clone()),
            entry.live_checked,
            entry.name_alias.clone(),
        )
    } else if index.is_some() {
        // 扫描路径但索引里没有 → 新增文件，库中不会有记录，全部用默认值。
        (None, false, None)
    } else {
        // 无索引的单文件路径（收藏即时索引等）：回退到逐条查库。
        (
            state.db.media_by_path(&path_str),
            state.db.live_checked(&path_str),
            state.db.media_name_alias(&path_str),
        )
    };
    if let Some(old) = &existing {
        // 原图模式下的图片不需要缩略图；thumb_key 为空也仍然可以判定未变，
        // 否则每次扫描都会把整库图片重新 probe 一遍。
        let thumb_ready = !need_thumb || !old.thumb_key.is_empty();
        if old.size == size
            && old.mtime == mtime
            && old.mtime_ns == mtime_ns
            && thumb_ready
            && old.source == source
        {
            // 实况图只在首次扫描检测一次：live_checked=1 的文件直接跳过，
            // 不再每次扫描都读文件头。老库（live_checked=0）补检一次即可。
            if kind == "image" && !live_checked {
                match crate::live::detect_with_sidecar(path) {
                    Some(info) => {
                        let _ = state.db.set_live_info(
                            &path_str,
                            info.kind.as_str(),
                            info.video_offset,
                            info.video_len,
                            info.video_path.as_deref().and_then(|p| p.to_str()),
                        );
                    }
                    None => {
                        let _ = state.db.mark_live_checked(&path_str);
                    }
                }
            }
            return Ok(PreparedMedia {
                outcome: ProcessOutcome::Unchanged,
                probe_ms: 0,
                item: Some(old.clone()),
                upsert: None,
                created_at,
                live: None,
            });
        }
        // 文件发生变化：清除旧的实况标记，本次探测后重新判定。
        let _ = state.db.clear_live_info(&path_str);
    }

    let probe_started = Instant::now();
    let probe = if kind == "video" {
        media::probe_video(path, state.ffmpeg_path().as_deref())
    } else {
        media::probe_image(path, state.ffmpeg_path().as_deref())
    };
    // 实况图检测：只对图片做，兼容多厂商方案；读文件头的轻量嗅探。
    let live = if kind == "image" {
        crate::live::detect_with_sidecar(path)
    } else {
        None
    };
    let probe_ms = probe_started.elapsed().as_millis() as u64;
    // 旧库第一次扫描只回填 mtime_ns，继续复用旧缓存键，避免全库重新生成缩略图。
    let key = match &existing {
        Some(old) if !old.thumb_key.is_empty() && old.mtime_ns == 0 && old.mtime == mtime => {
            old.thumb_key.clone()
        }
        _ => media::thumb_key(&path_str, size, mtime_ns),
    };
    let name = name_alias.unwrap_or_else(|| util::file_name(path));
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
        orientation: probe.orientation,
    };
    Ok(PreparedMedia {
        outcome: if existing.is_some() {
            ProcessOutcome::Updated
        } else {
            ProcessOutcome::Added
        },
        probe_ms,
        item: None,
        upsert: Some(item),
        created_at,
        live,
    })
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

pub(crate) fn file_mtime(meta: &fs::Metadata) -> (i64, i64) {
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

/// 顶部状态按钮使用的轻量快照；不包含队列与耗时明细。
pub fn summary(state: &AppState) -> ScanSummary {
    state.scan_summary()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn temp_state(tag: &str) -> (AppState, PathBuf) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gallery-scan-{tag}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let state = AppState::new(base.clone(), Config::default()).unwrap();
        (state, base)
    }

    fn push_job(state: &AppState, path: Option<String>) -> u64 {
        let id = state.scan_job_seq.fetch_add(1, Ordering::AcqRel);
        let epoch = state.scan_queue_epoch.load(Ordering::Acquire);
        state
            .scan_queue
            .lock()
            .unwrap()
            .push_back(ScanJob {
                id,
                path,
                auto_root: None,
                origin: JobOrigin::Interval,
                requested_at: util::now_unix(),
                epoch,
            });
        id
    }

    #[test]
    fn auto_enqueue_reports_duplicate_and_rejection_explicitly() {
        let (state, base) = temp_state("enqueue-outcome");
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        let root_str = root.to_string_lossy().to_string();
        // 同范围任务已排队时不能假装入队成功。
        push_job(&state, Some(root_str.clone()));
        assert_eq!(
            enqueue_auto_scan(
                &state,
                root_str.clone(),
                root_str.clone(),
                JobOrigin::Watch
            ),
            EnqueueOutcome::AlreadyScheduled
        );
        // 目录不存在直接拒绝。
        let missing = base.join("missing").to_string_lossy().to_string();
        assert_eq!(
            enqueue_auto_scan(&state, missing.clone(), missing, JobOrigin::Watch),
            EnqueueOutcome::Rejected
        );
        // 正常入队会记录 auto_root，并保持手动/自动共用的队列语义。
        let sub = root.join("2024");
        fs::create_dir_all(&sub).unwrap();
        let sub_str = sub.to_string_lossy().to_string();
        // 测试里不启动后台扫描线程，只验证入队结果与任务字段。
        state.scan_worker_running.store(true, Ordering::Release);
        assert_eq!(
            enqueue_auto_scan(
                &state,
                sub_str.clone(),
                root_str.clone(),
                JobOrigin::Watch
            ),
            EnqueueOutcome::Enqueued
        );
        let queue = state.scan_queue.lock().unwrap();
        let job = queue.back().unwrap();
        assert_eq!(job.path.as_deref(), Some(sub_str.as_str()));
        assert_eq!(job.auto_root.as_deref(), Some(root_str.as_str()));
        drop(queue);
        // 清空队列，避免临时目录里留下后台扫描线程。
        clear_queue(&state);
        drop(state);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn auto_scan_finish_writes_to_root_and_keeps_new_watch_pending() {
        let (state, base) = temp_state("auto-root-record");
        let root = base.join("root");
        let sub = root.join("2024");
        fs::create_dir_all(&sub).unwrap();
        let root_str = root.to_string_lossy().to_string();
        let sub_str = sub.to_string_lossy().to_string();
        let root_key = crate::config::scan_path_key_for_compare(&root_str);
        let sub_key = crate::config::scan_path_key_for_compare(&sub_str);
        {
            let mut auto = state.auto_scan.lock().unwrap();
            let record = auto.records.entry(root_key.clone()).or_default();
            record.path = root_str.clone();
            // 扫描进行期间新封存了一批变化，收尾时必须原样保留。
            record.watch_pending = true;
            record.watch_scope = Some(sub_str.clone());
            record.incremental_streak = 2;
        }
        crate::auto_scan::record_scan_finished(
            &state,
            Some(&root_str),
            Some(&sub_str),
            JobOrigin::Watch,
            false,
            1234,
        );
        {
            let auto = state.auto_scan.lock().unwrap();
            let record = auto.records.get(&root_key).expect("结果应写回扫描根记录");
            assert_eq!(record.last_ms, 1234);
            assert_eq!(record.history[0].trigger, "watch");
            assert_eq!(record.history[0].scope.as_deref(), Some(sub_str.as_str()));
            assert_eq!(record.incremental_streak, 3);
            assert!(record.watch_pending, "扫描期间的新变化不能被收尾清掉");
            assert_eq!(record.watch_scope.as_deref(), Some(sub_str.as_str()));
            assert!(
                !auto.records.contains_key(&sub_key),
                "增量范围不能生成一条会被下一 tick 清掉的伪扫描根记录"
            );
        }

        // 整根全量完成会归零连续增量计数；取消/失败不改变计数。
        {
            let mut auto = state.auto_scan.lock().unwrap();
            let record = auto.records.get_mut(&root_key).unwrap();
            record.watch_pending = false;
            record.watch_scope = None;
            record.incremental_streak = 5;
        }
        crate::auto_scan::record_scan_finished(
            &state,
            Some(&root_str),
            Some(&sub_str),
            JobOrigin::Watch,
            true,
            10,
        );
        {
            let auto = state.auto_scan.lock().unwrap();
            let record = auto.records.get(&root_key).unwrap();
            assert_eq!(record.incremental_streak, 5, "取消不能改变增量计数");
            assert_eq!(record.last_result, "cancelled");
        }
        crate::auto_scan::record_scan_finished(
            &state,
            Some(&root_str),
            Some(&root_str),
            JobOrigin::Watch,
            false,
            10,
        );
        let auto = state.auto_scan.lock().unwrap();
        let record = auto.records.get(&root_key).unwrap();
        assert_eq!(record.incremental_streak, 0);
        assert_eq!(record.history[0].scope.as_deref(), Some(root_str.as_str()));
        drop(auto);
        drop(state);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn min_size_filter_skips_tiny_files() {
        let (state, base) = temp_state("min-size");
        let tiny = base.join("tiny.jpg");
        let normal = base.join("normal.jpg");
        fs::write(&tiny, vec![0; 256]).unwrap();
        fs::write(&normal, vec![0; 2048]).unwrap();

        let cfg = Config::default();
        let min_bytes = min_media_bytes(&cfg);
        assert_eq!(min_bytes, 1024);
        assert!(is_too_small(fs::metadata(&tiny).ok().as_ref(), min_bytes));
        assert!(!is_too_small(fs::metadata(&normal).ok().as_ref(), min_bytes));
        // 0 表示关闭过滤：256B 文件也应放行。
        assert!(!is_too_small(fs::metadata(&tiny).ok().as_ref(), 0));
        // 元数据不可读时不误杀。
        assert!(!is_too_small(None, min_bytes));

        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn clear_queue_bumps_epoch_and_empties_queue() {
        let (state, base) = temp_state("clear");
        push_job(&state, Some(r"D:\Photos".into()));
        push_job(&state, Some(r"D:\Books".into()));
        let before = state.scan_queue_epoch.load(Ordering::Acquire);

        assert!(clear_queue(&state));
        assert!(state.scan_queue.lock().unwrap().is_empty());
        assert_eq!(state.scan_queue_epoch.load(Ordering::Acquire), before + 1);

        // 空队列再清一次视为无效操作，避免前端反复弹错误。
        assert!(!clear_queue(&state));
        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn removing_single_queued_job_keeps_the_rest() {
        let (state, base) = temp_state("remove");
        let first = push_job(&state, Some(r"D:\Photos".into()));
        push_job(&state, Some(r"D:\Books".into()));

        assert!(remove_queued(&state, first));
        let queue = state.scan_queue.lock().unwrap();
        assert_eq!(queue.len(), 1);
        assert_ne!(queue.front().unwrap().id, first);
        drop(queue);

        // 删一个不存在的 id 不算错误，agent 侧只需按“已经在跑了”处理。
        assert!(!remove_queued(&state, 99_999));
        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn cancel_all_stops_running_and_clears_queue() {
        let (state, base) = temp_state("cancel-all");
        push_job(&state, Some(r"D:\Photos".into()));
        state.scan.lock().unwrap().running = true;
        state.scan.lock().unwrap().queued = 1;

        assert!(cancel_all(&state));
        assert!(state.scan_cancel_requested.load(Ordering::Acquire));
        assert!(state.scan_queue.lock().unwrap().is_empty());
        assert_eq!(state.scan.lock().unwrap().phase, "cancelling");

        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }
}