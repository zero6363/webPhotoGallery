use crate::db::ArchiveFull;
use crate::state::AppState;
use crate::thumbs;
use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const READY_MARKER: &str = ".ready";
/// 解压被删除流程中止时返回的错误信息；外部据此判断要走"收尾"而不是报错。
const CACHE_CANCELLED: &str = "压缩包已删除，解压已中止";
/// 解压完成后记录文件数与字节数，之后轮询缓存状态只读这两个数字，
/// 不再对缓存目录做 WalkDir + 逐文件 metadata。
const STATS_MARKER: &str = ".stats";
/// 缓存内页文件名的格式版本。改动命名规则时必须改这里，否则旧缓存会被
/// 误判为完整缓存，读取时找不到新路径，只能反复回退到 ZIP 内读取。
const CACHE_FORMAT: &[u8] = b"v2-index-original-name";
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// 缓存目录名最多 64 个字符；内页名再保留 80 个字符，避免总路径过长。
const ENTRY_NAME_MAX: usize = 80;

#[derive(Debug, Clone)]
pub struct ArchiveCacheInfo {
    pub ready: bool,
    pub path: PathBuf,
    pub files: usize,
    pub bytes: u64,
}


/// 缓存目录使用「压缩包名称 + 指纹短后缀」，而不是随机层级目录。
/// 指纹后缀是稳定的 8 位标识，同一个压缩包重复打开会复用同一个目录。
pub fn cache_dir_name(name: &str, fingerprint: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let mut base: String = stem
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    base = base.trim().trim_matches('.').trim().to_string();
    if base.is_empty() {
        base = "archive".to_string();
    }
    if base.chars().count() > 64 {
        base = base.chars().take(64).collect();
    }
    format!("{}_{}", base, fingerprint_suffix(fingerprint))
}

fn fingerprint_suffix(fingerprint: &str) -> String {
    let fingerprint = fingerprint.trim();
    if fingerprint.len() >= 8
        && fingerprint
            .chars()
            .take(8)
            .all(|ch| ch.is_ascii_hexdigit())
    {
        return fingerprint[..8].to_ascii_lowercase();
    }
    crate::util::sha256_hex(fingerprint)
        .chars()
        .take(8)
        .collect()
}

pub fn cache_dir(state: &AppState, archive: &ArchiveFull) -> PathBuf {
    cache_dir_at(&state.config().zip_cache_root(&state.base), archive)
}

pub fn cache_dir_at(root: &Path, archive: &ArchiveFull) -> PathBuf {
    root.join(cache_dir_name(&archive.name, &archive.fingerprint))
}

/// 缓存文件名使用「7 位条目索引 + 下划线 + 安全后的原始文件名」。
/// 索引保证唯一和顺序，原始名只用于可读性：保留扩展名、去掉目录部分，
/// 并处理 Windows 非法字符、保留名和超长文件名。
pub fn entry_path(dir: &Path, idx: i64, name: &str) -> PathBuf {
    let readable = crate::util::safe_file_name_with_limit(name, ENTRY_NAME_MAX);
    dir.join(format!("{:07}_{}", idx, readable))
}

pub fn is_ready(dir: &Path) -> bool {
    fs::read(dir.join(READY_MARKER))
        .map(|value| value.as_slice() == CACHE_FORMAT)
        .unwrap_or(false)
}

fn read_stats(dir: &Path) -> Option<(usize, u64)> {
    let text = fs::read_to_string(dir.join(STATS_MARKER)).ok()?;
    let mut lines = text.lines();
    let files = lines.next()?.trim().parse::<usize>().ok()?;
    let bytes = lines.next()?.trim().parse::<u64>().ok()?;
    Some((files, bytes))
}

fn write_stats(dir: &Path, files: usize, bytes: u64) -> std::io::Result<()> {
    let tmp = dir.join(format!(".stats.{}.tmp", std::process::id()));
    fs::write(&tmp, format!("{files}\n{bytes}\n"))?;
    fs::rename(tmp, dir.join(STATS_MARKER))
}

fn info(path: PathBuf) -> ArchiveCacheInfo {
    let ready = is_ready(&path);
    let mut files = 0usize;
    let mut bytes = 0u64;
    if path.is_dir() {
        for entry in walkdir::WalkDir::new(&path).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.file_name() == READY_MARKER || entry.file_name() == STATS_MARKER {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    ArchiveCacheInfo {
        ready,
        path,
        files,
        bytes,
    }
}

pub fn cache_info(state: &AppState, archive: &ArchiveFull) -> ArchiveCacheInfo {
    let dir = cache_dir(state, archive);
    if is_ready(&dir) {
        if let Some((files, bytes)) = read_stats(&dir) {
            return ArchiveCacheInfo {
                ready: true,
                path: dir,
                files,
                bytes,
            };
        }
        // 旧版本缓存没有 stats 文件：只在第一次读取时补算一次，之后轮询
        // 都读数字，避免设置页/解压进度轮询反复遍历整个缓存目录。
        let calculated = info(dir);
        if calculated.ready {
            let _ = write_stats(&calculated.path, calculated.files, calculated.bytes);
        }
        return calculated;
    }
    // 解压中的缓存只返回内存进度，不碰磁盘目录。
    let progress = state.archive_progress_for(archive.id);
    ArchiveCacheInfo {
        ready: false,
        path: dir,
        files: progress.as_ref().map(|p| p.done).unwrap_or(0),
        bytes: progress.as_ref().map(|p| p.bytes_done).unwrap_or(0),
    }
}

/// 只检查 ready 标记，不扫描目录、不创建缓存。用于书架列表展示缓存状态。
pub fn is_cached(state: &AppState, archive: &ArchiveFull) -> bool {
    is_cached_at(&state.config().zip_cache_root(&state.base), archive)
}

pub fn is_cached_at(zip_root: &Path, archive: &ArchiveFull) -> bool {
    is_ready(&cache_dir_at(zip_root, archive))
}

pub fn ensure_archive_cache(state: &AppState, archive: &ArchiveFull) -> Result<ArchiveCacheInfo> {
    let dir = cache_dir(state, archive);
    if is_ready(&dir) {
        let _ = state.db.set_archive_cache_ready(archive.id, true);
        state.finish_archive_progress(archive.id, None);
        return Ok(cache_info(state, archive));
    }
    // 压缩包已被删除、解压线程只是还没来得及退出：直接放弃，不再重建目录。
    if state.archive_cache_cancel_requested(archive.id) {
        return Err(anyhow!(CACHE_CANCELLED));
    }

    let entries = state.db.archive_entries(archive.id, true);
    let bytes_total = entries
        .iter()
        .map(|entry| entry.size.max(0) as u64)
        .sum::<u64>();
    state.begin_archive_progress(archive.id, entries.len(), bytes_total);
    let result = extract_archive(state, archive, &dir);
    match &result {
        Err(err) if is_cancelled_error(err) => {
            // 删除流程在等这条任务彻底退出；半成品目录由这里收掉，
            // 否则会留下永远没人清理的孤儿缓存。
            if dir.exists() {
                let _ = thumbs::remove_dir_all_retry(&dir);
            }
            let _ = state.db.set_archive_cache_ready(archive.id, false);
            state.finish_archive_progress(archive.id, Some(CACHE_CANCELLED.into()));
        }
        Err(err) => {
            let _ = state.db.set_archive_cache_ready(archive.id, false);
            state.finish_archive_progress(archive.id, Some(err.to_string()));
        }
        Ok(_) => {
            let _ = state.db.set_archive_cache_ready(archive.id, true);
            state.finish_archive_progress(archive.id, None);
        }
    }
    result
}

fn is_cancelled_error(err: &anyhow::Error) -> bool {
    err.to_string() == CACHE_CANCELLED
}

/// 删除压缩包前的收尾：把任务从队列摘掉；若它正在解压，就请求中止并等线程
/// 释放压缩包句柄、收掉半成品目录。返回 true 表示可以安全删除缓存和源文件；
/// false 表示等超时（单个超大条目仍在写盘），调用方应提示用户稍后重试。
///
/// 成功时**保留**取消标记，调用方删除完数据库记录后再 clear：这期间详情页
/// 轮询不会把同一个压缩包重新排进解压队列，避免删完目录又被重建。
pub fn cancel_pending_job(state: &AppState, id: i64, timeout: Duration) -> bool {
    if let Ok(mut queue) = state.archive_cache_queue.lock() {
        queue.retain(|queued| *queued != id);
        let ids: Vec<i64> = queue.iter().copied().collect();
        drop(queue);
        state.set_archive_queue_positions(&ids);
    }

    let running = || {
        state.archive_cache_active_id() == Some(id)
            || state
                .archive_progress_for(id)
                .is_some_and(|progress| progress.running)
    };
    if !running() {
        state.request_archive_cache_cancel(id);
        state.remove_archive_progress(id);
        return true;
    }

    state.request_archive_cache_cancel(id);
    let deadline = Instant::now() + timeout.max(Duration::from_millis(1));
    while Instant::now() < deadline {
        if !running() {
            state.remove_archive_progress(id);
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // 超时后撤回取消请求，让解压继续正常完成（缓存仍可用），避免半途而废。
    state.clear_archive_cache_cancel(id);
    false
}

/// 把压缩包解压缓存加入全局串行队列。解压本身很重，允许多个压缩包
/// 同时解压会拖慢磁盘和预览；这里保证同一时刻只有一个任务执行。
pub fn enqueue_archive_cache(state: &AppState, archive: &ArchiveFull) -> bool {
    if is_cached(state, archive) {
        let _ = state.db.set_archive_cache_ready(archive.id, true);
        state.finish_archive_progress(archive.id, None);
        return false;
    }
    // 已被标记删除的压缩包不再排新任务，否则删除后又会重建缓存目录。
    if state.archive_cache_cancel_requested(archive.id) {
        return false;
    }
    if state
        .archive_progress_for(archive.id)
        .is_some_and(|progress| progress.running || progress.queued)
    {
        return false;
    }

    let (position, queue_len, queued_ids) = {
        let Ok(mut queue) = state.archive_cache_queue.lock() else {
            return false;
        };
        if queue.iter().any(|queued| *queued == archive.id) {
            return false;
        }
        queue.push_back(archive.id);
        let ids: Vec<i64> = queue.iter().copied().collect();
        (ids.len(), ids.len(), ids)
    };
    state.queue_archive_progress(archive.id, position, queue_len);
    state.set_archive_queue_positions(&queued_ids);

    if !state
        .archive_cache_worker_running
        .swap(true, Ordering::AcqRel)
    {
        let state = state.clone();
        std::thread::spawn(move || archive_cache_worker(state));
    }
    true
}

fn archive_cache_worker(state: AppState) {
    loop {
        let id = {
            let Ok(mut queue) = state.archive_cache_queue.lock() else {
                return;
            };
            let id = queue.pop_front();
            // 在队列锁内登记"当前任务"，删除流程拿到队列锁后不会误判成空闲。
            if let Some(id) = id {
                state.set_archive_cache_active(Some(id));
            }
            id
        };
        let Some(id) = id else {
            state
                .archive_cache_worker_running
                .store(false, Ordering::Release);
            let has_more = state
                .archive_cache_queue
                .lock()
                .map(|queue| !queue.is_empty())
                .unwrap_or(false);
            if has_more
                && state
                    .archive_cache_worker_running
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                continue;
            }
            break;
        };

        let queued_ids: Vec<i64> = state
            .archive_cache_queue
            .lock()
            .map(|queue| queue.iter().copied().collect())
            .unwrap_or_default();
        state.set_archive_queue_positions(&queued_ids);

        let archive = state.db.archive_by_id(id);
        match archive {
            Some(archive) => {
                if state.archive_cache_cancel_requested(archive.id) {
                    state.finish_archive_progress(archive.id, Some(CACHE_CANCELLED.into()));
                } else {
                    let dir = cache_dir(&state, &archive);
                    if is_ready(&dir) {
                        state.finish_archive_progress(archive.id, None);
                    } else {
                        let _ = ensure_archive_cache(&state, &archive);
                    }
                }
            }
            None => state.finish_archive_progress(id, Some("压缩包已不存在".into())),
        }
        state.set_archive_cache_active(None);

        let has_more = state
            .archive_cache_queue
            .lock()
            .map(|queue| !queue.is_empty())
            .unwrap_or(false);
        if !has_more {
            state
                .archive_cache_worker_running
                .store(false, Ordering::Release);
            let race = state
                .archive_cache_queue
                .lock()
                .map(|queue| !queue.is_empty())
                .unwrap_or(false);
            if race
                && state
                    .archive_cache_worker_running
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                continue;
            }
            break;
        }
    }
}

fn is_legacy_entry_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 9
        && bytes[..7].iter().all(|byte| byte.is_ascii_digit())
        && bytes[7] == b'.'
}

fn remove_legacy_entry_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|kind| kind.is_file()).unwrap_or(false)
            && is_legacy_entry_name(&entry.file_name().to_string_lossy())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn extract_archive(
    state: &AppState,
    archive: &ArchiveFull,
    dir: &Path,
) -> Result<ArchiveCacheInfo> {
    // 旧版本的缓存目录名不变，但内页文件名是纯索引。发现旧格式的 ready
    // 标记后直接重建，避免旧文件占空间且被误判为可复用。
    if dir.join(READY_MARKER).is_file() && !is_ready(dir) {
        fs::remove_dir_all(dir)
            .with_context(|| format!("清理旧格式解压缓存失败: {}", dir.display()))?;
    }

    fs::create_dir_all(dir)
        .with_context(|| format!("创建压缩包缓存目录失败: {}", dir.display()))?;

    // 未写完的旧缓存没有 ready 标记，保留其余文件以便断点续解，但清掉
    // 旧命名规则留下的内页文件，防止它们一直占用缓存空间。
    remove_legacy_entry_files(dir);

    // 清理上次中断留下的不完整文件，但保留已经存在的完整条目。
    for entry in walkdir::WalkDir::new(dir).into_iter().flatten() {
        if entry.file_type().is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .ends_with(".part")
        {
            let _ = fs::remove_file(entry.path());
        }
    }

    let entries = state.db.archive_entries(archive.id, true);
    let mut done = 0usize;
    let mut bytes_done = 0u64;
    if !entries.is_empty() {
        let mut zip = crate::zip_read::ZipFile::open(Path::new(&archive.path))
            .with_context(|| format!("读取压缩包失败: {}", archive.path))?;
        for entry in &entries {
            // 用户删除了压缩包：在每个条目边界退出，尽快把句柄放掉，
            // 让删除流程能立刻移走源文件。
            if state.archive_cache_cancel_requested(archive.id) {
                return Err(anyhow!(CACHE_CANCELLED));
            }
            state.update_archive_progress(archive.id, done, bytes_done, &entry.name);
            let dest = entry_path(dir, entry.index, &entry.name);
            let entry_bytes = entry.size.max(0) as u64;
            if dest.is_file() && fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
                done += 1;
                bytes_done += entry_bytes;
                state.update_archive_progress(archive.id, done, bytes_done, &entry.name);
                continue;
            }
            let meta = zip
                .entry(entry.index)
                .cloned()
                .ok_or_else(|| anyhow!("压缩包条目不存在: {}", entry.name))?;
            if meta.is_dir {
                done += 1;
                bytes_done += entry_bytes;
                state.update_archive_progress(archive.id, done, bytes_done, &entry.name);
                continue;
            }
            if meta.size > MAX_ENTRY_BYTES {
                return Err(anyhow!("压缩包条目过大: {}", entry.name));
            }
            let zipped_bytes = meta.size;
            let tmp = dest.with_extension(format!("{}.part", std::process::id()));
            let _ = fs::remove_file(&tmp);
            let result = (|| -> Result<()> {
                zip.extract_entry_meta_to_file(&meta, &tmp, MAX_ENTRY_BYTES)?;
                if dest.exists() {
                    fs::remove_file(&dest)?;
                }
                fs::rename(&tmp, &dest)?;
                Ok(())
            })();
            if let Err(err) = result {
                let _ = fs::remove_file(&tmp);
                return Err(err)
                    .with_context(|| format!("解压压缩包条目失败: {}", entry.name));
            }
            done += 1;
            bytes_done += zipped_bytes;
            state.update_archive_progress(archive.id, done, bytes_done, &entry.name);
        }
    }

    // 只有全部图片都落盘后才写入 ready 标记，避免半成品被当成完整缓存。
    let marker = dir.join(READY_MARKER);
    let tmp = dir.join(format!(".ready.{}.tmp", std::process::id()));
    fs::write(&tmp, CACHE_FORMAT)
        .with_context(|| format!("写入压缩包缓存标记失败: {}", tmp.display()))?;
    if marker.exists() {
        let _ = fs::remove_file(&marker);
    }
    fs::rename(&tmp, &marker)
        .with_context(|| format!("完成压缩包缓存标记失败: {}", marker.display()))?;
    let info = info(dir.to_path_buf());
    let _ = write_stats(dir, info.files, info.bytes);
    Ok(info)
}

/// 删除当前压缩包的解压缓存；旧的封面/内页缩略图缓存也会一起清理。
pub fn drop_archive_cache(state: &AppState, archive: &ArchiveFull) -> Result<u64> {
    let _ = state.db.set_archive_cache_ready(archive.id, false);
    let _ = state.db.set_archive_cover_ready(archive.id, false);
    let dir = cache_dir(state, archive);
    let bytes = dir_size_bytes(&dir);
    if dir.exists() {
        thumbs::remove_dir_all_retry(&dir)
            .with_context(|| format!("删除压缩包缓存失败: {}", dir.display()))?;
    }
    let entries = state.db.archive_entries(archive.id, false);
    let freed_thumbs = thumbs::drop_archive_thumb_cache(state, &archive.fingerprint, &entries);
    let freed_cover =
        thumbs::drop_archive_cover_cache(state, &archive.fingerprint, archive.cover_entry);
    Ok(bytes + freed_thumbs + freed_cover)
}

/// 只清理数据库里源压缩包已不存在的解压缓存和封面/内页缩略图。
/// 源压缩包还在的缓存全部保留；返回（释放字节数，处理过的压缩包记录数）。
pub fn drop_missing_source_caches(state: &AppState) -> (u64, usize) {
    let mut freed = 0u64;
    let mut cleaned = 0usize;
    for (id, path, _) in state.db.all_archive_paths() {
        if Path::new(&path).is_file() {
            continue;
        }
        let Some(archive) = state.db.archive_by_id(id) else {
            continue;
        };
        if let Ok(bytes) = drop_archive_cache(state, &archive) {
            freed += bytes;
            cleaned += 1;
        }
    }
    (freed, cleaned)
}

/// 只统计不删除：设置页确认清理失效缓存前展示预计释放空间。
pub fn missing_source_cache_bytes(state: &AppState) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut cleaned = 0usize;
    for (id, path, _) in state.db.all_archive_paths() {
        if Path::new(&path).is_file() {
            continue;
        }
        let Some(archive) = state.db.archive_by_id(id) else {
            continue;
        };
        bytes += dir_size_bytes(&cache_dir(state, &archive));
        cleaned += 1;
    }
    (bytes, cleaned)
}

/// 清理没有任何压缩包记录对应的解压缓存目录。
/// 目录被移出扫描范围后索引会删除、缓存故意保留，由设置页的
/// “清理失效缓存”统一回收，避免重新加回目录后还要重新解压。
pub fn drop_orphan_caches(state: &AppState) -> (u64, usize) {
    scan_orphan_dirs(state, true)
}

/// 只统计不删除：与 `drop_orphan_caches` 对应。
pub fn orphan_cache_bytes(state: &AppState) -> (u64, usize) {
    scan_orphan_dirs(state, false)
}

fn scan_orphan_dirs(state: &AppState, delete: bool) -> (u64, usize) {
    let root = state.config().zip_cache_root(&state.base);
    let valid: std::collections::HashSet<String> = state
        .db
        .all_archive_cache_refs()
        .iter()
        .map(|(name, fingerprint, _)| cache_dir_name(name, fingerprint))
        .collect();
    let Ok(entries) = fs::read_dir(&root) else {
        return (0, 0);
    };
    let mut freed = 0u64;
    let mut cleaned = 0usize;
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "covers" {
            continue;
        }
        if !looks_like_cache_dir(&name) || valid.contains(&name) {
            continue;
        }
        let bytes = dir_size_bytes(&entry.path());
        if delete {
            if fs::remove_dir_all(entry.path()).is_ok() {
                freed += bytes;
                cleaned += 1;
            }
        } else {
            freed += bytes;
            cleaned += 1;
        }
    }
    (freed, cleaned)
}

/// 解压缓存目录名固定是「名称_8 位指纹」，只按这个形状识别，
/// 避免误删用户或旧版本放在缓存根下的其它目录。
fn looks_like_cache_dir(name: &str) -> bool {
    match name.rsplit_once('_') {
        Some((base, suffix)) => {
            !base.is_empty()
                && suffix.len() == 8
                && suffix.chars().all(|ch| ch.is_ascii_hexdigit())
        }
        None => false,
    }
}

pub fn clear_all(state: &AppState) -> Result<u64> {
    let root = state.config().zip_cache_root(&state.base);
    let bytes = dir_size_bytes(&root);
    if root.exists() {
        fs::remove_dir_all(&root)
            .with_context(|| format!("清空压缩包缓存失败: {}", root.display()))?;
    }
    fs::create_dir_all(&root)
        .with_context(|| format!("重建压缩包缓存目录失败: {}", root.display()))?;
    Ok(bytes)
}

pub fn cache_size_bytes(state: &AppState) -> u64 {
    dir_size_bytes(&state.config().zip_cache_root(&state.base))
}

fn dir_size_bytes(root: &Path) -> u64 {
    if !root.exists() {
        return 0;
    }
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if entry.file_type().is_file() {
            if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_path_keeps_index_and_safe_original_name() {
        let dir = Path::new("cache");
        assert_eq!(
            entry_path(dir, 1, "photos/001.jpg"),
            dir.join("0000001_001.jpg")
        );
        assert_eq!(
            entry_path(dir, 12, "封面 图.png"),
            dir.join("0000012_封面 图.png")
        );
        assert_eq!(
            entry_path(dir, 3, "../../CON"),
            dir.join("0000003__CON")
        );
    }

    #[test]
    fn legacy_entry_names_are_detected() {
        assert!(is_legacy_entry_name("0000001.jpg"));
        assert!(is_legacy_entry_name("0000001.img"));
        assert!(!is_legacy_entry_name("0000001_001.jpg"));
        assert!(!is_legacy_entry_name("000001_001.jpg"));
    }
}
