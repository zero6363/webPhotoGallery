use crate::config::{Config, APP_VERSION};
use crate::db::Db;
use serde::Serialize;
use serde_json::Value as JsonValue;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// 时间线/目录树聚合要扫全库。切换视角时短时间内会重复请求，
/// 用小型 LRU 缓存同一份统计；扫描完成后 last_scan_at 会变化，键自然失效。
pub struct TimelineCache {
    entries: Vec<(String, Instant, JsonValue)>,
    max: usize,
}

impl TimelineCache {
    pub fn new(max: usize) -> Self {
        Self {
            entries: Vec::new(),
            max: max.max(1),
        }
    }

    pub fn get(&mut self, key: &str, ttl: Duration) -> Option<JsonValue> {
        self.entries.retain(|(_, at, _)| at.elapsed() <= ttl);
        self.entries
            .iter()
            .find(|(cached, _, _)| cached == key)
            .map(|(_, _, value)| value.clone())
    }

    pub fn set(&mut self, key: String, value: JsonValue) {
        self.entries.retain(|(cached, _, _)| cached != &key);
        self.entries.push((key, Instant::now(), value));
        if self.entries.len() > self.max {
            self.entries.remove(0);
        }
    }
}


/// 扫描任务的来源：手动点击，或三类自动规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobOrigin {
    Manual,
    Interval,
    Daily,
    Watch,
}

impl JobOrigin {
    pub fn label(&self) -> &'static str {
        match self {
            JobOrigin::Manual => "手动",
            JobOrigin::Interval => "间隔",
            JobOrigin::Daily => "定时",
            JobOrigin::Watch => "变化",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            JobOrigin::Manual => "manual",
            JobOrigin::Interval => "interval",
            JobOrigin::Daily => "daily",
            JobOrigin::Watch => "watch",
        }
    }
}

/// 队列里的一项扫描任务。
///
/// `epoch` 用来作废"已被清空队列"之前入队的任务：清空队列或全部停止时
/// 递增 epoch，worker 在真正开始某个任务前比对一次，避免刚被弹出的旧任务
/// 又在清空之后跑起来。
#[derive(Clone, Debug)]
pub struct ScanJob {
    pub id: u64,
    pub path: Option<String>,
    /// 自动扫描所属的扫描根（配置里的原始根路径）；手动任务为 None。
    /// 完成回报时用它定位自动扫描记录，而 `path` 仍表示本次实际扫描范围。
    pub auto_root: Option<String>,
    pub origin: JobOrigin,
    pub requested_at: i64,
    pub epoch: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct QueueItem {
    pub id: u64,
    pub label: String,
    pub origin: &'static str,
    pub origin_label: &'static str,
    pub requested_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    pub phase: String,
    /// 本次扫描是否被用户终止。终止时保留已经写入索引的进度，
    /// 不执行后续文件处理和失效索引清理。
    pub cancelled: bool,
    pub total: usize,
    pub done: usize,
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub removed: usize,
    pub errors: usize,
    pub current: String,
    pub message: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub media_count: i64,
    pub favorite_count: i64,
    pub archive_count: i64,
    /// 当前扫描任务的范围；空字符串表示整个图库。
    pub scope: String,
    /// 本次扫描实际使用的并发线程数。
    pub scan_threads: usize,
    /// 分阶段耗时（毫秒），用于定位扫描瓶颈。
    pub collect_ms: u64,
    pub media_ms: u64,
    pub media_info_ms: u64,
    pub probe_ms: u64,
    pub image_probe_ms: u64,
    pub video_probe_ms: u64,
    pub thumb_ms: u64,
    pub image_thumb_ms: u64,
    pub video_thumb_ms: u64,
    pub archive_ms: u64,
    pub cleanup_ms: u64,
    pub total_ms: u64,
    /// 正在等待的扫描任务数量（不包含当前任务）。
    pub queued: usize,
    /// 正在等待的扫描任务范围，仅用于界面展示。
    pub queue: Vec<QueueItem>,
    /// 当前任务来源（manual/interval/daily/watch）与展示名，空表示空闲。
    pub origin: &'static str,
    pub origin_label: &'static str,
    /// 当前扫描批次收集到的文件类型统计。
    pub images: usize,
    pub videos: usize,
    pub archives: usize,
    /// 本批无法建立索引的压缩包数量。
    pub archive_errors: usize,
    /// 扫描阶段生成缩略图/视频封面的进度。
    pub thumb_total: usize,
    pub thumb_done: usize,
    pub thumb_errors: usize,
    /// 原图浏览模式下，本次扫描是否跳过了图片缩略图生成（视频封面仍生成）。
    pub thumb_skipped: bool,
    /// 历史兼容字段；缩略图始终预生成，当前恒为 false。
    pub thumb_lazy: bool,
    pub warning: String,
    /// 扫描期间的告警/失败明细，逐条保存（最新在前），供前端以列表展示。
    /// warning 字段仍保留拼接后的纯文本，兼容旧版前端与日志。
    pub warnings: Vec<String>,
}

impl Default for ScanStatus {
    fn default() -> Self {
        Self {
            running: false,
            phase: "idle".into(),
            cancelled: false,
            total: 0,
            done: 0,
            added: 0,
            updated: 0,
            skipped: 0,
            removed: 0,
            errors: 0,
            current: String::new(),
            message: String::new(),
            started_at: None,
            finished_at: None,
            media_count: 0,
            favorite_count: 0,
            archive_count: 0,
            scope: String::new(),
            scan_threads: 0,
            collect_ms: 0,
            media_ms: 0,
            media_info_ms: 0,
            probe_ms: 0,
            image_probe_ms: 0,
            video_probe_ms: 0,
            thumb_ms: 0,
            image_thumb_ms: 0,
            video_thumb_ms: 0,
            archive_ms: 0,
            cleanup_ms: 0,
            total_ms: 0,
            queued: 0,
            queue: Vec::new(),
            origin: "manual",
            origin_label: "",
            images: 0,
            videos: 0,
            archives: 0,
            archive_errors: 0,
            thumb_total: 0,
            thumb_done: 0,
            thumb_errors: 0,
            thumb_skipped: false,
            thumb_lazy: false,
            warning: String::new(),
            warnings: Vec::new(),
        }
    }
}

/// 顶部扫描按钮和设置页首屏用的轻量快照。
///
/// 完整 `ScanStatus` 包含队列、范围和分阶段耗时；这里只保留进度判断所需字段，
/// 避免弹窗未打开时反复传输和序列化无关内容。
#[derive(Clone, Debug, Default, Serialize)]
pub struct ScanSummary {
    pub revision: u64,
    pub running: bool,
    pub phase: String,
    pub cancelled: bool,
    pub total: usize,
    pub done: usize,
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub removed: usize,
    pub errors: usize,
    pub queued: usize,
    pub scope: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ArchiveProgress {
    pub running: bool,
    pub queued: bool,
    pub queue_position: usize,
    pub queue_len: usize,
    pub done: usize,
    pub total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current: String,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ServerAccess {
    pub local_url: String,
    pub lan_url: Option<String>,
    pub access_url: String,
    pub fallback_used: bool,
    pub bound_hosts: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LibraryCounts {
    pub photos: i64,
    pub videos: i64,
    pub live: i64,
    pub archives: i64,
    pub favorites: i64,
}

#[derive(Clone)]
pub struct AppState {
    pub base: Arc<PathBuf>,
    pub config: Arc<RwLock<Config>>,
    pub server_access: Arc<RwLock<ServerAccess>>,
    pub db: Arc<Db>,
    /// 首页计数缓存：扫描进度、收藏、删除会在短时间内反复刷新，
    /// 但 COUNT(*) 没有必要每次同步扫索引；短 TTL 兼顾及时性和响应速度。
    pub counts_cache: Arc<Mutex<Option<(LibraryCounts, Instant)>>>,
    /// 主图库「收藏」筛选视图的总数。它只随收藏、删除、扫描变化，
    /// 而进入/退出该视图会反复请求；缓存 30 秒并在 refresh_scan_counts
    /// 里主动失效，避免每次都做一遍收藏键 join。
    pub favorite_view_cache: Arc<Mutex<Option<(i64, Instant)>>>,
    pub scan: Arc<Mutex<ScanStatus>>,
    /// 扫描状态每次变更递增，前端可用它跳过没有变化的渲染。
    pub scan_revision: Arc<AtomicU64>,
    /// 上次递增 scan_revision 的毫秒时间戳。扫描中每文件多次更新状态，
    /// 节流 revision 递增（累加照常），避免前端轮询无意义的刷新风暴。
    pub scan_revision_at: Arc<AtomicU64>,
    pub scan_queue: Arc<Mutex<VecDeque<ScanJob>>>,
    /// 队列任务的自增 id，用于前端按 id 删除单个排队项。
    pub scan_job_seq: Arc<AtomicU64>,
    /// 队列代次：清空队列或全部停止时递增，用来作废旧任务。
    pub scan_queue_epoch: Arc<AtomicU64>,
    /// 正在执行的队列任务（含来源），空闲时为 None。
    pub scan_current_job: Arc<Mutex<Option<ScanJob>>>,
    /// 每个扫描目录的自动扫描运行状态（最近一次、下次尝试、失败计数）。
    pub auto_scan: Arc<Mutex<crate::auto_scan::AutoScanState>>,
    /// 打断调度器等待：保存配置、监听发现变化时用它立刻重排，而不是等睡满。
    pub auto_wake: Arc<crate::auto_scan::AutoWake>,
    /// 打断监听循环的等待：文件来了就按“静默到期”重算下一次醒来的时刻。
    pub watch_wake: Arc<crate::auto_scan::AutoWake>,
    /// 扫描根的文件变化监听器注册表。
    pub watchers: Arc<Mutex<crate::watch::Registry>>,
    /// 程序自身操作（移动/删除/恢复）对每个扫描根的 watch 抑制截止时间戳（unix 秒）。
    /// 回调在截止前忽略事件，避免程序自己改文件触发一次无谓的自动扫描。
    pub watch_suppress: Arc<Mutex<HashMap<String, i64>>>,
    pub scan_worker_running: Arc<AtomicBool>,
    /// 用户请求终止当前扫描后置位；扫描线程在安全边界检查并退出。
    pub scan_cancel_requested: Arc<AtomicBool>,
    pub archive_progress: Arc<Mutex<HashMap<i64, ArchiveProgress>>>,
    pub archive_cache_queue: Arc<Mutex<VecDeque<i64>>>,
    pub archive_cache_worker_running: Arc<AtomicBool>,
    /// 解压线程当前正在处理的压缩包 id。删除压缩包时要等它退出，
    /// 否则删除缓存目录与解压写入会互相踩：目录被删掉后又被重建，
    /// 留下永远没人清理的孤儿缓存。
    pub archive_cache_active: Arc<Mutex<Option<i64>>>,
    /// 请求中止解压的压缩包 id 集合；解压循环在每个条目边界检查。
    pub archive_cache_cancel: Arc<Mutex<HashSet<i64>>>,
    pub thumb_locks: Arc<Mutex<HashSet<String>>>,
    /// 同时只允许少量缩略图生成任务，避免一次滚动几十张图同时解码、
    /// 在机械盘上形成大量随机读。
    pub thumb_gate: Arc<tokio::sync::Semaphore>,
    pub ffmpeg: Arc<RwLock<Option<PathBuf>>>,
    /// ffmpeg 版本号只在启动、保存配置或手动测试时读取一次；
    /// 读取设置页只返回这里的缓存值，避免每次请求都启动子进程。
    pub ffmpeg_version: Arc<RwLock<Option<String>>>,
    /// 时间线分组统计的短缓存，避免切换时间线时重复全库聚合。
    pub timeline_cache: Arc<Mutex<TimelineCache>>,
    /// 目录树偶尔会在路由切换时重复请求；按扫描版本短缓存，避免重复全库 GROUP BY。
    pub tree_cache: Arc<Mutex<TimelineCache>>,
    pub migrate: Arc<Mutex<crate::migrate::Status>>,
    /// Desktop shell polls this flag and restarts the whole client when set.
    pub restart_requested: Arc<AtomicBool>,
    /// Only one self-update download may run at a time.
    pub update_running: Arc<AtomicBool>,
    pub update_progress: Arc<Mutex<crate::update::UpdateProgress>>,
    pub started_at: String,
    pub version: &'static str,
    pub client_token: String,
}

impl AppState {
    pub fn new(base: PathBuf, cfg: Config) -> anyhow::Result<Self> {
        cfg.ensure_dirs(&base)?;
        let db = Db::open(&base.join("gallery.db"))?;
        db.ensure_secret()?;
        let ffmpeg = detect_ffmpeg(&cfg);
        let ffmpeg_version = ffmpeg
            .as_deref()
            .and_then(|path| ffmpeg_cached_version(&db, path));
        // 缩略图生成是 CPU + 磁盘密集操作。默认单线程扫描面向低配机，
        // 这里也把并发控制在 2-4：既能利用浏览器 6 连接中的一部分，
        // 又不会让双核/机械盘同时解码太多图。
        let thumb_permits = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(2)
            .clamp(2, 4);
        let auto_scan_state = crate::auto_scan::AutoScanState::load(&base);
        let state = Self {
            base: Arc::new(base),
            config: Arc::new(RwLock::new(cfg)),
            server_access: Arc::new(RwLock::new(ServerAccess::default())),
            db: Arc::new(db),
            counts_cache: Arc::new(Mutex::new(None)),
            favorite_view_cache: Arc::new(Mutex::new(None)),
            scan: Arc::new(Mutex::new(ScanStatus::default())),
            scan_revision: Arc::new(AtomicU64::new(0)),
            scan_revision_at: Arc::new(AtomicU64::new(0)),
            scan_queue: Arc::new(Mutex::new(VecDeque::new())),
            scan_job_seq: Arc::new(AtomicU64::new(1)),
            scan_queue_epoch: Arc::new(AtomicU64::new(1)),
            scan_current_job: Arc::new(Mutex::new(None)),
            auto_scan: Arc::new(Mutex::new(auto_scan_state)),
            auto_wake: Arc::new(crate::auto_scan::AutoWake::new()),
            watch_wake: Arc::new(crate::auto_scan::AutoWake::new()),
            watchers: Arc::new(Mutex::new(crate::watch::Registry::default())),
            watch_suppress: Arc::new(Mutex::new(HashMap::new())),
            scan_worker_running: Arc::new(AtomicBool::new(false)),
            scan_cancel_requested: Arc::new(AtomicBool::new(false)),
            archive_progress: Arc::new(Mutex::new(HashMap::new())),
            archive_cache_queue: Arc::new(Mutex::new(VecDeque::new())),
            archive_cache_worker_running: Arc::new(AtomicBool::new(false)),
            archive_cache_active: Arc::new(Mutex::new(None)),
            archive_cache_cancel: Arc::new(Mutex::new(HashSet::new())),
            thumb_locks: Arc::new(Mutex::new(HashSet::new())),
            thumb_gate: Arc::new(tokio::sync::Semaphore::new(thumb_permits)),
            ffmpeg: Arc::new(RwLock::new(ffmpeg)),
            ffmpeg_version: Arc::new(RwLock::new(ffmpeg_version)),
            timeline_cache: Arc::new(Mutex::new(TimelineCache::new(8))),
            tree_cache: Arc::new(Mutex::new(TimelineCache::new(8))),
            migrate: Arc::new(Mutex::new(Default::default())),
            restart_requested: Arc::new(AtomicBool::new(false)),
            update_running: Arc::new(AtomicBool::new(false)),
            update_progress: Arc::new(Mutex::new(Default::default())),
            started_at: crate::util::now_local_string(),
            version: APP_VERSION,
            client_token: format!(
                "{:016x}{:016x}",
                rand::random::<u64>(),
                rand::random::<u64>()
            ),
        };
        state.refresh_scan_counts();
        Ok(state)
    }

    pub fn config(&self) -> Config {
        self.config.read().unwrap().clone()
    }

    pub fn set_server_access(&self, access: ServerAccess) {
        if let Ok(mut current) = self.server_access.write() {
            *current = access;
        }
    }

    pub fn server_access(&self) -> ServerAccess {
        self.server_access
            .read()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    pub fn ffmpeg_path(&self) -> Option<PathBuf> {
        self.ffmpeg.read().unwrap().clone()
    }

    pub fn ffmpeg_version(&self) -> Option<String> {
        self.ffmpeg_version.read().unwrap().clone()
    }

    pub fn set_ffmpeg(&self, path: Option<PathBuf>, version: Option<String>) {
        if let Ok(mut current) = self.ffmpeg.write() {
            *current = path;
        }
        if let Ok(mut current) = self.ffmpeg_version.write() {
            *current = version;
        }
    }

    /// 读取首页计数；`ttl` 内的重复请求直接复用，避免扫描进度每几百毫秒
    /// 就重跑一遍 COUNT(*) + 收藏分组。
    pub fn library_counts(&self, ttl: Duration) -> LibraryCounts {
        if let Ok(cache) = self.counts_cache.lock() {
            if let Some((counts, at)) = cache.as_ref() {
                if at.elapsed() <= ttl {
                    return *counts;
                }
            }
        }
        let counts = self.compute_counts();
        if let Ok(mut cache) = self.counts_cache.lock() {
            *cache = Some((counts, Instant::now()));
        }
        counts
    }

    fn compute_counts(&self) -> LibraryCounts {
        let (photos, videos, live, archives) = self.db.counts();
        let favorites = self.db.favorite_count();
        LibraryCounts {
            photos,
            videos,
            live,
            archives,
            favorites,
        }
    }

    pub fn refresh_scan_counts(&self) {
        // 收藏/删除/扫描结束后必须立即反映新计数；不能再用 TTL 读，
        // 否则缓存年龄小于 TTL 时会返回变更前的旧值。
        let counts = self.compute_counts();
        if let Ok(mut cache) = self.counts_cache.lock() {
            *cache = Some((counts, Instant::now()));
        }
        // 收藏键可能刚刚变化，同时让「收藏筛选」视图总数失效。
        if let Ok(mut cache) = self.favorite_view_cache.lock() {
            *cache = None;
        }
        if let Ok(mut s) = self.scan.lock() {
            s.media_count = counts.photos + counts.videos;
            s.favorite_count = counts.favorites;
            s.archive_count = counts.archives;
        }
        self.scan_revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// 主图库「收藏」筛选视图的总数（带 30 秒缓存，收藏变更时立即失效）。
    pub fn favorite_view_count(&self) -> i64 {
        if let Ok(cache) = self.favorite_view_cache.lock() {
            if let Some((value, at)) = cache.as_ref() {
                if at.elapsed() <= Duration::from_secs(30) {
                    return *value;
                }
            }
        }
        let value = self.db.favorite_library_count();
        if let Ok(mut cache) = self.favorite_view_cache.lock() {
            *cache = Some((value, Instant::now()));
        }
        value
    }

    pub fn set_scan_status(&self, f: impl FnOnce(&mut ScanStatus)) {
        if let Ok(mut s) = self.scan.lock() {
            f(&mut s);
        }
        // 扫描每文件会多次调用这里更新计数；计数在锁内照常累加，保证准确，
        // 但 revision 只每 80ms 递增一次，避免前端轮询看到几百次无意义的跳变。
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let last = self.scan_revision_at.load(std::sync::atomic::Ordering::Relaxed);
        if now_ms.saturating_sub(last) >= 80
            && self.scan_revision_at.compare_exchange(
                last,
                now_ms,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ).is_ok()
        {
            self.scan_revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// 强制让前端下一次轮询看到最新状态（扫描阶段切换/完成时用）。
    pub fn force_scan_revision(&self) {
        self.scan_revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.scan_revision_at.store(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// 轻量扫描快照；不克隆队列和耗时字段。
    pub fn scan_summary(&self) -> ScanSummary {
        let revision = self
            .scan_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        let Ok(status) = self.scan.lock() else {
            return ScanSummary::default();
        };
        ScanSummary {
            revision,
            running: status.running,
            phase: status.phase.clone(),
            cancelled: status.cancelled,
            total: status.total,
            done: status.done,
            added: status.added,
            updated: status.updated,
            skipped: status.skipped,
            removed: status.removed,
            errors: status.errors,
            queued: status.queued,
            scope: status.scope.clone(),
        }
    }

    pub fn archive_progress_for(&self, id: i64) -> Option<ArchiveProgress> {
        self.archive_progress.lock().ok()?.get(&id).cloned()
    }

    /// 原子地登记解压任务；已有任务运行时返回 false，避免同一压缩包重复解压。
    pub fn begin_archive_progress(&self, id: i64, total: usize, bytes_total: u64) -> bool {
        let Ok(mut map) = self.archive_progress.lock() else {
            return false;
        };
        if map.get(&id).is_some_and(|progress| progress.running) {
            return false;
        }
        map.insert(
            id,
            ArchiveProgress {
                running: true,
                queued: false,
                queue_position: 0,
                queue_len: 0,
                done: 0,
                total,
                bytes_done: 0,
                bytes_total,
                current: String::new(),
                error: None,
                started_at: Some(crate::util::now_local_string()),
                finished_at: None,
            },
        );
        true
    }

    pub fn queue_archive_progress(&self, id: i64, position: usize, queue_len: usize) {
        let Ok(mut map) = self.archive_progress.lock() else {
            return;
        };
        let progress = map.entry(id).or_default();
        if progress.running {
            return;
        }
        progress.queued = true;
        progress.queue_position = position;
        progress.queue_len = queue_len;
        progress.error = None;
    }

    /// 队列变化后刷新所有等待任务的排队序号，保证界面上的“第 N 位”准确。
    pub fn set_archive_queue_positions(&self, ids: &[i64]) {
        let Ok(mut map) = self.archive_progress.lock() else {
            return;
        };
        for (index, id) in ids.iter().enumerate() {
            if let Some(progress) = map.get_mut(id) {
                if !progress.running {
                    progress.queued = true;
                    progress.queue_position = index + 1;
                    progress.queue_len = ids.len();
                }
            }
        }
    }

    pub fn update_archive_progress(
        &self,
        id: i64,
        done: usize,
        bytes_done: u64,
        current: &str,
    ) {
        if let Ok(mut map) = self.archive_progress.lock() {
            if let Some(progress) = map.get_mut(&id) {
                if progress.running {
                    progress.done = done;
                    progress.bytes_done = bytes_done;
                    progress.current = current.to_string();
                }
            }
        }
    }

    pub fn finish_archive_progress(&self, id: i64, error: Option<String>) {
        if let Ok(mut map) = self.archive_progress.lock() {
            if let Some(progress) = map.get_mut(&id) {
                progress.running = false;
                progress.queued = false;
                progress.queue_position = 0;
                progress.queue_len = 0;
                progress.error = error.clone();
                progress.current.clear();
                progress.finished_at = Some(crate::util::now_local_string());
                if error.is_none() {
                    progress.done = progress.total;
                    progress.bytes_done = progress.bytes_total;
                }
            }
        }
    }

    /// 压缩包被删除后直接丢弃它的进度记录，避免同一个 id 复用时
    /// 设置页仍显示上一个压缩包的排队/失败状态。
    pub fn remove_archive_progress(&self, id: i64) {
        if let Ok(mut map) = self.archive_progress.lock() {
            map.remove(&id);
        }
    }

    /// 解压线程当前处理的压缩包 id；没有任务时为 None。
    pub fn archive_cache_active_id(&self) -> Option<i64> {
        self.archive_cache_active.lock().ok().and_then(|active| *active)
    }

    pub fn set_archive_cache_active(&self, id: Option<i64>) {
        if let Ok(mut active) = self.archive_cache_active.lock() {
            *active = id;
        }
    }

    pub fn request_archive_cache_cancel(&self, id: i64) {
        if let Ok(mut cancel) = self.archive_cache_cancel.lock() {
            cancel.insert(id);
        }
    }

    pub fn archive_cache_cancel_requested(&self, id: i64) -> bool {
        self.archive_cache_cancel
            .lock()
            .map(|cancel| cancel.contains(&id))
            .unwrap_or(false)
    }

    pub fn clear_archive_cache_cancel(&self, id: i64) {
        if let Ok(mut cancel) = self.archive_cache_cancel.lock() {
            cancel.remove(&id);
        }
    }
}

pub fn detect_ffmpeg(cfg: &Config) -> Option<PathBuf> {
    // 配置里保存过路径就只认这个路径：不再扫描 PATH 和常见安装位置，
    // 避免设置页读取时去触碰系统环境或失效盘符。
    if !cfg.ffmpeg_path.trim().is_empty() {
        let p = PathBuf::from(&cfg.ffmpeg_path);
        return p.is_file().then_some(p);
    }
    if let Some(p) = find_in_path("ffmpeg.exe") {
        return Some(p);
    }
    let candidates = [
        r"C:\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("ffmpeg.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 读取缓存的 ffmpeg 版本号；只有路径变化或从未记录时才执行一次 `-version`。
pub fn ffmpeg_cached_version(db: &Db, path: &Path) -> Option<String> {
    let path_text = crate::util::path_string(path);
    if db.get_meta("ffmpeg_version_path").as_deref() != Some(path_text.as_str()) {
        let version = ffmpeg_version(path)?;
        let _ = db.set_meta("ffmpeg_version_path", &path_text);
        let _ = db.set_meta("ffmpeg_version_text", &version);
        return Some(version);
    }
    db.get_meta("ffmpeg_version_text")
        .filter(|value| !value.trim().is_empty())
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn ffmpeg_version(path: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("-version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(|s| s.trim().to_string())
}
