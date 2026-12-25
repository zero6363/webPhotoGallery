//! 扫描根的文件变化监听。
//!
//! 只负责“有没有变化”这一件事：事件进来记一个时间戳，静默足够久后交给
//! 调度器置 `watch_pending`，由调度器按串行队列真正触发扫描。
//! 静默时长可配置（默认 5 分钟）且是滑动的：每来一个事件都重新计时，
//! 批量复制期间不会中途扫描。监听回调永远不做重活，扫描期间来的事件也不会丢。

use crate::config::{clean_path, scan_path_key_for_compare, Config};
use crate::state::AppState;
use notify::{RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 事件静默多久才算“变化停止”，避免拷贝大目录时连续触发。
/// 从配置读取（默认 5 分钟），每来一个新事件都会重新计时——这是滑动窗口：
/// 批量复制时只要还在持续进文件，就一直不触发，直到最后一批安静够久。
/// 只读内存里的 cfg，不碰磁盘/数据库。
fn quiet_secs(state: &AppState) -> i64 {
    crate::config::clamp_watch_quiet_secs(state.config().watch_quiet_secs) as i64
}
/// 单个根目录文件数超过它就降级为定时扫描：几十万文件的递归监听
/// 会占用大量句柄与内存，收益远小于代价。
const MAX_WATCH_ENTRIES: usize = 50_000;
const COUNT_BUDGET: Duration = Duration::from_secs(3);
/// 监听建立失败后的重试节奏（秒）：30s → 2m → 5m → 15m → 30m 封顶。
///
/// 没有退避时，断线的网络盘会每个调度周期 stat 一次远端路径 ——
/// 那是唯一真正会把 NAS 从休眠里一遍遍敲醒的动作。
const RETRY_LADDER_SECS: [i64; 5] = [30, 120, 300, 900, 1800];
/// 监听对齐本身跑多快：和调度器的 tick 解耦，调度器降到 30 分钟时它仍然每分钟一次。
const RECONCILE_SECS: u64 = 60;

/// 单个扫描根“尚未封存”的监听脏状态。
///
/// 时间戳和目录集合必须在同一把锁里：静默到期时一次性取走并清零，
/// 之后新到的事件自然进入下一批，不会被旧批次重复收集或覆盖范围。
#[derive(Default)]
struct DirtyTracker {
    /// 最近一次相关事件的本地时间戳（0 表示没有未封存事件）。
    last_event_at: i64,
    /// 该根下收到事件的目录（绝对路径，统一 `/`），用于增量扫描时只重扫这些子树。
    dirs: HashSet<String>,
}

impl DirtyTracker {
    fn record(&mut self, now: i64, dirs: impl IntoIterator<Item = String>) {
        self.last_event_at = now;
        self.dirs.extend(dirs);
    }

    /// 静默满后原子取走当前批次并清零时间戳。
    fn take_ready(&mut self, now: i64, quiet: i64) -> Option<(i64, Vec<String>)> {
        if self.last_event_at <= 0 || self.last_event_at > now - quiet {
            return None;
        }
        let at = self.last_event_at;
        self.last_event_at = 0;
        let dirs = std::mem::take(&mut self.dirs).into_iter().collect();
        Some((at, dirs))
    }

    fn seconds_until_ready(&self, now: i64, quiet: i64) -> Option<i64> {
        if self.last_event_at <= 0 {
            return None;
        }
        Some((self.last_event_at + quiet - now).max(1))
    }
}

struct RootWatcher {
    path: String,
    dirty: Arc<Mutex<DirtyTracker>>,
    _watcher: notify::RecommendedWatcher,
}

#[derive(Default)]
pub struct Registry {
    roots: HashMap<String, RootWatcher>,
    /// 监听建立失败的原因，按根路径记录，供设置页提示。
    errors: HashMap<String, String>,
    /// 因文件太多而跳过监听的根，避免每 30 秒重试一次昂贵的目录统计。
    skipped: HashMap<String, String>,
    /// 监听失败后的下次重试时间：不可访问的根不要每轮都去 stat。
    retry_at: HashMap<String, i64>,
    /// 连续失败次数，决定退避长度。
    fail_streak: HashMap<String, u32>,
}

fn is_excluded(rel: &str, cfg: &Config) -> bool {
    let normalized = rel.replace('\\', "/").to_lowercase();
    let mut names = vec![
        cfg.cache_dir.clone(),
        cfg.trash_dir.clone(),
        cfg.favorite_dir.clone(),
        cfg.groups_dir.clone(),
    ];
    names.push("cache".into());
    names.push("trash".into());
    names.push("收藏".into());
    names.push("分组".into());
    names.iter().filter(|n| !n.trim().is_empty()).any(|name| {
        let needle = name
            .replace('\\', "/")
            .to_lowercase()
            .trim_end_matches('/')
            .to_string();
        normalized == needle
            || normalized.starts_with(&format!("{needle}/"))
            || normalized.contains(&format!("/{needle}/"))
            || normalized.ends_with(&format!("/{needle}"))
    })
}

/// 网络盘（UNC 或映射的远程驱动器）默认不监听：
/// 它们的变更通知要么不可靠，要么会把整条链路拖慢。
#[cfg(windows)]
fn is_network_path(path: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    // DRIVE_REMOTE = 4：Storage 模块没有导出这个常量，直接按值比较。
    const DRIVE_REMOTE: u32 = 4;
    let Some(letter) = path.chars().next() else {
        return false;
    };
    if path.as_bytes().get(1) != Some(&b':') {
        return path.starts_with("\\\\");
    }
    let root = HSTRING::from(format!("{letter}:\\"));
    let kind = unsafe { GetDriveTypeW(&root) };
    path.starts_with("\\\\") || kind == DRIVE_REMOTE
}

#[cfg(not(windows))]
fn is_network_path(path: &str) -> bool {
    path.starts_with("\\\\")
}

/// 预算内统计条目数；超过上限或超时都视为“太大”。
fn too_many_entries(path: &Path) -> bool {
    let started = Instant::now();
    let mut count = 0usize;
    for entry in walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            !(name == "cache" || name == "trash" || name == "收藏" || name == "分组")
        })
    {
        if entry.is_err() {
            continue;
        }
        count += 1;
        if count > MAX_WATCH_ENTRIES {
            return true;
        }
        if started.elapsed() > COUNT_BUDGET {
            // 统计超时说明目录规模不小，按“太大”处理更保守。
            return true;
        }
    }
    false
}

fn build_watcher(
    key: &str,
    path: &str,
    cfg: &Config,
    wake: Arc<crate::auto_scan::AutoWake>,
    suppress: Arc<std::sync::Mutex<HashMap<String, i64>>>,
) -> Result<(notify::RecommendedWatcher, Arc<Mutex<DirtyTracker>>), String> {
    let dirty = Arc::new(Mutex::new(DirtyTracker::default()));
    let dirty_for_cb = dirty.clone();
    let last_notify = Arc::new(AtomicI64::new(0));
    let excluded_cfg = cfg.clone();
    let suppress_key = key.to_string();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else {
            return;
        };
        if event.paths.is_empty() {
            return;
        }
        let now = crate::util::now_unix();
        // 程序自己移动/删除文件时短暂抑制该根：这类事件不该触发无谓的自动扫描。
        // 抑制截止时间按根保存，只影响对应根，不吞掉其它目录的真实变化。
        let in_suppress = suppress
            .lock()
            .map(|m| is_suppressed(&m, &suppress_key, now))
            .unwrap_or(false);
        if in_suppress {
            return;
        }
        // 收集脏目录：只记录非排除路径所在目录，供增量扫描只重扫这些子树。
        // 不按扩展名或事件类型过滤，保留所有非排除路径的变化。
        let mut dirs = Vec::new();
        let mut any_relevant = false;
        for p in &event.paths {
            let text = p.to_string_lossy().replace('\\', "/");
            if is_excluded(&text, &excluded_cfg) {
                continue;
            }
            any_relevant = true;
            // 目录自身的元数据事件（Windows 会在子文件变化时发一条目录 Modify）
            // 应记录该目录本身；文件事件才记录其父目录。否则一个子目录里的变化
            // 会被目录事件的父路径拉宽成整根扫描。
            let dirty_dir = if p.is_dir() { Some(p.as_path()) } else { p.parent() };
            if let Some(dir) = dirty_dir {
                dirs.push(crate::util::path_string(dir));
            }
        }
        if any_relevant {
            if let Ok(mut tracker) = dirty_for_cb.lock() {
                tracker.record(now, dirs.into_iter());
            }
            // 拷贝一个目录会连出几千个事件：同一秒里只叫醒收集线程一次，
            // 它醒来会按“最后一个事件 + 静默时长”重新算该睡多久。
            if last_notify.swap(now, Ordering::AcqRel) != now {
                wake.notify();
            }
        }
    })
    .map_err(|err| err.to_string())?;
    watcher
        .watch(Path::new(path), RecursiveMode::Recursive)
        .map_err(|err| err.to_string())?;
    Ok((watcher, dirty))
}

/// 对齐监听器：新增开启 watch 的根、移除已关闭的根、重建失败的根。
pub fn reconcile(state: &AppState, cfg: &Config) {
    let Ok(mut registry) = state.watchers.lock() else {
        return;
    };
    let now = crate::util::now_unix();

    let desired: Vec<(String, String)> = cfg
        .scan_root_options
        .iter()
        .filter(|option| option.auto.watch)
        .map(|option| {
            let path = clean_path(&option.path);
            (scan_path_key_for_compare(&path), path)
        })
        .filter(|(_, path)| !path.is_empty())
        .collect();

    // 关掉不再需要的监听。
    let desired_keys: Vec<String> = desired.iter().map(|(key, _)| key.clone()).collect();
    registry
        .roots
        .retain(|key, _| desired_keys.contains(key));
    registry
        .errors
        .retain(|key, _| desired_keys.contains(key));
    registry
        .skipped
        .retain(|key, _| desired_keys.contains(key));
    registry
        .retry_at
        .retain(|key, _| desired_keys.contains(key));
    registry
        .fail_streak
        .retain(|key, _| desired_keys.contains(key));

    for (key, path) in desired {
        if registry.roots.contains_key(&key) {
            continue;
        }
        if registry.skipped.contains_key(&key) {
            continue;
        }
        // 失败过的根按退避等待：断线的网络盘不该每一轮都去 stat 一次远端路径。
        if registry
            .retry_at
            .get(&key)
            .map(|until| *until > now)
            .unwrap_or(false)
        {
            continue;
        }
        if !Path::new(&path).is_dir() {
            registry
                .errors
                .insert(key.clone(), "目录当前不可访问".into());
            bump_retry(&mut registry, &key, now);
            continue;
        }
        if is_network_path(&path) {
            // 网络盘的变更通知本来就不可靠：这是永久降级，不是“可恢复的失败”，
            // 所以放进 skipped 而不是 errors —— 否则会被当成失败反复重连，
            // 反过来把 NAS 一直敲醒。
            registry.errors.remove(&key);
            registry.retry_at.remove(&key);
            registry.fail_streak.remove(&key);
            registry.skipped.insert(
                key,
                "网络盘不启用实时监听，已按间隔/定时扫描".into(),
            );
            continue;
        }
        if too_many_entries(Path::new(&path)) {
            registry.skipped.insert(
                key.clone(),
                format!("目录文件过多（>{MAX_WATCH_ENTRIES}），已降级为间隔/定时扫描"),
            );
            continue;
        }
        match build_watcher(
            &key,
            &path,
            cfg,
            state.watch_wake.clone(),
            state.watch_suppress.clone(),
        ) {
            Ok((watcher, dirty)) => {
                registry.errors.remove(&key);
                registry.retry_at.remove(&key);
                registry.fail_streak.remove(&key);
                registry.roots.insert(
                    key,
                    RootWatcher {
                        path: path.clone(),
                        dirty,
                        _watcher: watcher,
                    },
                );
            }
            Err(err) => {
                registry.errors.insert(key.clone(), err);
                bump_retry(&mut registry, &key, now);
            }
        }
    }
}

/// 记一次失败，并按阶梯推迟下次重试（30s → 2m → 5m → 15m → 30m 封顶）。
fn bump_retry(registry: &mut Registry, key: &str, now: i64) {
    let streak = {
        let slot = registry.fail_streak.entry(key.to_string()).or_insert(0);
        *slot = slot.saturating_add(1);
        *slot
    };
    let index = (streak as usize - 1).min(RETRY_LADDER_SECS.len() - 1);
    registry
        .retry_at
        .insert(key.to_string(), now + RETRY_LADDER_SECS[index]);
}

/// 把“静默足够久”的变化转成待扫描批次。返回 true 表示有新变化被收下，
/// 调用方应该刷新调度并通知它，而不是等它睡到下一档。
///
/// 每个根的 `take_ready` 在同一把锁里完成“判断到期 + 取走目录 + 清零时间戳”：
/// 同一批事件只会被封存一次；封存之后到达的新事件属于下一批，不会丢失，
/// 也不会与已封存批次混在一起。
pub fn collect_pending(state: &AppState) -> bool {
    let now = crate::util::now_unix();
    let quiet = quiet_secs(state);
    let ready: Vec<(String, String, i64, Vec<String>)> = {
        let Ok(registry) = state.watchers.lock() else {
            return false;
        };
        if registry.roots.is_empty() {
            return false;
        }
        let mut ready = Vec::new();
        for (key, watcher) in registry.roots.iter() {
            let Ok(mut tracker) = watcher.dirty.lock() else {
                continue;
            };
            if let Some((event_at, dirs)) = tracker.take_ready(now, quiet) {
                ready.push((key.clone(), watcher.path.clone(), event_at, dirs));
            }
        }
        ready
    };

    if ready.is_empty() {
        return false;
    }
    let Ok(mut auto) = state.auto_scan.lock() else {
        return false;
    };
    for (key, path, event_at, dirs) in ready {
        let record = auto.records.entry(key).or_default();
        if record.path.is_empty() {
            record.path = path.clone();
        }
        record.watch_last_event = Some(
            record
                .watch_last_event
                .map(|at| at.max(event_at))
                .unwrap_or(event_at),
        );
        let incoming = scope_for_dirs(&path, &dirs);
        if record.watch_pending {
            // 尚未被调度器领取的批次可以合并：任一方向覆盖整根就是整根，
            // 两个子目录则收敛到它们的最近公共祖先。
            record.watch_scope =
                merge_watch_scope(&path, record.watch_scope.clone(), incoming);
        } else {
            record.watch_pending = true;
            record.watch_scope = incoming;
        }
    }
    // 这里不自己 save：调用方随即调用 refresh_after_config_change，
    // 由它统一刷新 next_try_at、保存一次状态并唤醒调度器。
    true
}

/// 多个脏目录收敛成的增量范围；LCA 必须严格落在扫描根之内，
/// 否则返回 None 表示扫描整个根。
fn scope_for_dirs(root: &str, dirs: &[String]) -> Option<String> {
    let scope = common_ancestor(dirs)?;
    if path_in_root(Path::new(&scope), root) && !same_path(&scope, root) {
        Some(scope)
    } else {
        None
    }
}

/// 合并两个“已封存、未领取”的 watch 范围。
/// `None` 的语义是当前扫描根全量，优先级最高。
pub fn merge_watch_scope(
    root: &str,
    current: Option<String>,
    incoming: Option<String>,
) -> Option<String> {
    let (Some(a), Some(b)) = (current, incoming) else {
        return None;
    };
    let scope = common_ancestor(&[a, b])?;
    if path_in_root(Path::new(&scope), root) && !same_path(&scope, root) {
        Some(scope)
    } else {
        None
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

/// 监听对齐独立成一个慢循环：调度器降到 30 分钟一档时，
/// 新增或恢复的目录也不该等半小时才建上监听。
///
/// 等待时长不是固定一分钟：有目录刚收到事件时，就精确睡到「最后一个事件 + 静默时长」，
/// 这样文件变化并安静够配置时长后就能收下并叫醒调度器，而空闲时仍然是一分钟才醒一次。
#[cfg(not(test))]
pub fn spawn_reconciler(state: AppState) {
    std::thread::spawn(move || {
        // 让服务先把监听器建起来，别和启动自检抢。
        std::thread::sleep(Duration::from_secs(8));
        loop {
            let cfg = state.config();
            reconcile(&state, &cfg);
            if collect_pending(&state) {
                crate::auto_scan::refresh_after_config_change(&state);
            }
            let wait = next_collect_wait(&state);
            state.watch_wake.wait(wait);
        }
    });
}

/// 有未静默完的变化时，睡到它静默到期；没有就按常规周期。
fn next_collect_wait(state: &AppState) -> Duration {
    let now = crate::util::now_unix();
    let Ok(registry) = state.watchers.lock() else {
        return Duration::from_secs(RECONCILE_SECS);
    };
    let mut earliest: Option<i64> = None;
    let quiet = quiet_secs(state);
    for watcher in registry.roots.values() {
        let Ok(tracker) = watcher.dirty.lock() else {
            continue;
        };
        if let Some(secs) = tracker.seconds_until_ready(now, quiet) {
            earliest = Some(earliest.map(|cur| cur.min(secs)).unwrap_or(secs));
        }
    }
    // 最多睡 RECONCILE_SECS 就醒一次：静默可能是 5 分钟甚至 30 分钟，
    // 但中途若有新事件会通过 watch_wake 打断睡眠；定期醒来也便于对齐配置变化。
    match earliest {
        Some(secs) => Duration::from_secs((secs as u64).clamp(1, RECONCILE_SECS)),
        None => Duration::from_secs(RECONCILE_SECS),
    }
}

/// 供设置页展示：哪些根正在监听、哪些失败、哪些降级。
pub fn snapshot(state: &AppState) -> serde_json::Value {
    let Ok(registry) = state.watchers.lock() else {
        return serde_json::json!({"watching": [], "errors": {}, "skipped": {}, "retry_in": {}});
    };
    let now = crate::util::now_unix();
    let watching: Vec<&String> = registry.roots.values().map(|w| &w.path).collect();
    let retry_in: std::collections::BTreeMap<String, i64> = registry
        .retry_at
        .iter()
        .map(|(key, until)| (key.clone(), (*until - now).max(0)))
        .collect();
    serde_json::json!({
        "watching": watching,
        "errors": registry.errors,
        "skipped": registry.skipped,
        "retry_in": retry_in,
    })
}

/// 程序自身操作（移动/删除/恢复）抑制 watch 的时长（秒）。
/// 要覆盖“copy+delete 跨盘移动”的整个写入过程以及事件传递延迟。
const SUPPRESS_SECS: i64 = 8;

/// 某根当前是否处于抑制期（now 早于其抑制截止时间）。
fn is_suppressed(map: &HashMap<String, i64>, key: &str, now: i64) -> bool {
    map.get(key).map(|&deadline| now < deadline).unwrap_or(false)
}

/// 求多条绝对路径的最近公共祖先。用于把多个脏目录收敛成一个扫描范围。
/// 输入统一用 `/` 分隔；返回规范化后的路径字符串。
fn common_ancestor(paths: &[String]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let norm = |s: &str| {
        s.replace('\\', "/")
            .trim_end_matches('/')
            .to_string()
    };
    let first = norm(&paths[0]);
    let mut common: Vec<String> = first
        .split('/')
        .filter(|c| !c.is_empty())
        .map(|c| c.to_string())
        .collect();
    for p in &paths[1..] {
        let normalized = norm(p);
        let parts: Vec<&str> = normalized.split('/').filter(|c| !c.is_empty()).collect();
        let mut i = 0;
        while i < common.len() && i < parts.len() && common[i].eq_ignore_ascii_case(parts[i]) {
            i += 1;
        }
        common.truncate(i);
        if common.is_empty() {
            return None;
        }
    }
    if common.is_empty() {
        return None;
    }
    // Windows 盘符组件形如 "D:"，直接拼回 "D:/..."，再统一成系统分隔符，
    // 避免增量扫描目标路径混入正斜杠。
    let joined = common.join("/");
    let path = if joined.contains(':') {
        joined
    } else {
        format!("/{joined}")
    };
    Some(crate::util::normalize_path_text(&path))
}

/// 路径 p 是否位于根目录 root 之下（含自身）。统一分隔符与大小写后做前缀比较。
fn path_in_root(p: &Path, root: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
    let p = norm(&p.to_string_lossy());
    let root = norm(root);
    if root.is_empty() {
        return false;
    }
    p == root || p.starts_with(&format!("{root}/"))
}

/// 抑制这些路径所属扫描根的 watch 事件，直到 now + SUPPRESS_SECS。
/// 移动/删除等程序自身改动文件后调用，避免触发一次无谓的自动扫描。
/// 传入源文件与目标路径；不在任何扫描根内的路径自动忽略。
pub fn suppress_paths(state: &AppState, paths: &[std::path::PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let cfg = state.config();
    let mut keys = Vec::new();
    for option in &cfg.scan_root_options {
        if !option.auto.watch {
            continue;
        }
        if paths.iter().any(|p| path_in_root(p, &option.path)) {
            keys.push(scan_path_key_for_compare(&option.path));
        }
    }
    if keys.is_empty() {
        return;
    }
    let deadline = crate::util::now_unix() + SUPPRESS_SECS;
    if let Ok(mut map) = state.watch_suppress.lock() {
        for key in keys {
            // 只延后、不提前：操作可能调用多次（开始前与结束后），
            // 取最晚的截止才能让收尾事件也落在抑制窗口内。
            let entry = map.entry(key).or_insert(0);
            *entry = (*entry).max(deadline);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_trash_favorite_and_group_paths_are_excluded() {
        // 扫描自己写缓存不能反过来触发新一轮扫描——这是“自激”问题的根。
        let cfg = Config::default();
        assert!(is_excluded("D:/Photos/cache/thumbs/a.jpg", &cfg));
        assert!(is_excluded("D:/Photos/trash/a.jpg", &cfg));
        assert!(is_excluded("D:/Photos/收藏/a.jpg", &cfg));
        assert!(is_excluded("D:/Photos/分组/a.jpg", &cfg));
        assert!(!is_excluded("D:/Photos/2024/旅行/a.jpg", &cfg));
    }

    #[test]
    fn unc_paths_are_treated_as_network() {
        assert!(is_network_path(r"\\NAS\Photos"));
    }

    #[test]
    fn suppress_matches_only_paths_under_the_root() {
        assert!(path_in_root(Path::new(r"D:\Photos\2024\a.jpg"), "D:/Photos"));
        assert!(path_in_root(Path::new(r"D:\Photos"), "D:/Photos/"));
        assert!(path_in_root(Path::new("d:/photos/sub/a.jpg"), "D:\\Photos"));
        // 前缀相同但不是子目录（D:\Photos2 不应匹配 D:\Photos 根）。
        assert!(!path_in_root(Path::new(r"D:\Photos2\a.jpg"), "D:/Photos"));
        assert!(!path_in_root(Path::new(r"E:\Other\a.jpg"), "D:/Photos"));
    }

    #[test]
    fn suppress_is_per_root_and_time_bounded() {
        let mut map = HashMap::new();
        map.insert("root-a".to_string(), 1008); // 1000 + 8 秒
        assert!(is_suppressed(&map, "root-a", 1000));
        assert!(is_suppressed(&map, "root-a", 1007));
        assert!(!is_suppressed(&map, "root-a", 1008), "截止时刻起不再抑制");
        assert!(!is_suppressed(&map, "root-b", 1000), "其它根不受影响");
        assert!(!is_suppressed(&map, "unknown", 1000));
    }

    #[test]
    fn quiet_window_slides_forward_on_each_event() {
        // 静默 5 分钟：t=1000 来第一张图，t=1100 又来第二张。
        // 滑动语义要求以最后一个事件为准——t=1350 时还不能收（1100+300=1400 才到期）。
        let quiet = 300;
        let mut tracker = DirtyTracker::default();
        tracker.record(1000, [String::from("D:/Photos/2024")]);
        assert!(tracker.take_ready(1100, quiet).is_none());
        tracker.record(1100, [String::from("D:/Photos/2025")]);
        assert!(tracker.take_ready(1350, quiet).is_none(), "新事件应把计时推后，不能按第一张算");
        assert_eq!(tracker.seconds_until_ready(1350, quiet), Some(50));
        assert_eq!(tracker.seconds_until_ready(1100, quiet), Some(300));
        assert!(tracker.take_ready(1399, quiet).is_none());

        // 到期后原子取走目录并清零时间戳：同一批不会被收集第二次。
        let (at, mut dirs) = tracker.take_ready(1400, quiet).expect("静默满 5 分钟才收下");
        assert_eq!(at, 1100);
        dirs.sort();
        assert_eq!(dirs, vec!["D:/Photos/2024", "D:/Photos/2025"]);
        assert!(tracker.take_ready(1400, quiet).is_none());
        assert_eq!(tracker.seconds_until_ready(1400, quiet), None);

        // 封存之后的新事件进入下一批，不会被上一批的取走动作吞掉。
        tracker.record(1401, [String::from("D:/Photos/2026")]);
        let (at, dirs) = tracker.take_ready(1701, quiet).expect("下一批独立封存");
        assert_eq!(at, 1401);
        assert_eq!(dirs, vec!["D:/Photos/2026"]);
    }

    #[test]
    fn watcher_records_non_media_events_without_extension_filter() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gallery-watch-raw-{}-{stamp}",
            std::process::id()
        ));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let root_str = root.to_string_lossy().to_string();
        let key = scan_path_key_for_compare(&root_str);
        let cfg = Config::default();
        let wake = Arc::new(crate::auto_scan::AutoWake::new());
        let suppress = Arc::new(Mutex::new(HashMap::new()));
        let (_watcher, dirty) = build_watcher(
            &key,
            &root_str,
            &cfg,
            wake,
            suppress,
        )
        .unwrap();
        // 非媒体后缀的普通文件也必须被监听并记录所属目录，不做扩展名过滤。
        let note = root.join("note.txt");
        std::fs::write(&note, b"hello").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if dirty.lock().map(|t| t.last_event_at > 0).unwrap_or(false) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("监听回调没有记录 note.txt 的变化");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let tracker = dirty.lock().unwrap();
        assert!(
            tracker.dirs.iter().any(|dir| same_path(dir, &root_str)),
            "脏目录应包含文件所在目录：{:?}",
            tracker.dirs
        );
        drop(tracker);
        drop(_watcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn watcher_tracks_nested_event_and_keeps_incremental_scope() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gallery-watch-nested-{}-{stamp}",
            std::process::id()
        ));
        let root = base.join("library");
        let sub = root.join("2024");
        std::fs::create_dir_all(&sub).unwrap();
        let root_str = root.to_string_lossy().to_string();
        let sub_str = sub.to_string_lossy().to_string();
        let key = scan_path_key_for_compare(&root_str);
        let cfg = Config::default();
        let wake = Arc::new(crate::auto_scan::AutoWake::new());
        let suppress = Arc::new(Mutex::new(HashMap::new()));
        let (_watcher, dirty) =
            build_watcher(&key, &root_str, &cfg, wake, suppress).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        // 非媒体文件 + 目录 Modify 事件同时到来，不能把范围拉宽成整根。
        std::fs::write(sub.join("note.txt"), b"hello").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if dirty.lock().map(|t| t.last_event_at > 0).unwrap_or(false) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("监听回调没有记录子目录里的变化");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        // 给同一轮目录/文件事件一点时间收齐后再检查。
        std::thread::sleep(Duration::from_millis(300));
        let tracker = dirty.lock().unwrap();
        assert!(
            tracker.dirs.iter().any(|dir| same_path(dir, &sub_str)),
            "脏目录应包含变化所在子目录：{:?}",
            tracker.dirs
        );
        assert!(
            !tracker.dirs.iter().any(|dir| same_path(dir, &root_str)),
            "目录自身的 Modify 事件不应被算成根目录变化：{:?}",
            tracker.dirs
        );
        let dirs: Vec<String> = tracker.dirs.iter().cloned().collect();
        drop(tracker);
        let scope = scope_for_dirs(&root_str, &dirs);
        assert!(
            scope.as_deref().map(|s| same_path(s, &sub_str)).unwrap_or(false),
            "增量范围应落在变化子目录：{scope:?}"
        );
        drop(_watcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn collect_pending_seals_each_batch_once_and_merges_scope() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gallery-watch-collect-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let state = AppState::new(base.clone(), Config::default()).unwrap();
        let root = r"D:\Photos";
        let key = scan_path_key_for_compare(root);
        let dirty = Arc::new(Mutex::new(DirtyTracker::default()));
        let now = crate::util::now_unix();
        dirty
            .lock()
            .unwrap()
            .record(now - 400, [format!(r"{root}\2024")]);
        state.watchers.lock().unwrap().roots.insert(
            key.clone(),
            RootWatcher {
                path: root.into(),
                dirty: dirty.clone(),
                _watcher: notify::recommended_watcher(|_| {}).unwrap(),
            },
        );

        let canonical_2024 = crate::util::normalize_path_text("D:/Photos/2024");
        assert!(collect_pending(&state));
        {
            let auto = state.auto_scan.lock().unwrap();
            let record = auto.records.get(&key).unwrap();
            assert!(record.watch_pending);
            assert_eq!(record.watch_scope.as_deref(), Some(canonical_2024.as_str()));
        }
        // 同一批已经被封存并取走，不能每轮重复收集/覆盖范围。
        assert!(!collect_pending(&state));
        assert_eq!(
            state.auto_scan.lock().unwrap().records[&key]
                .watch_scope
                .as_deref(),
            Some(canonical_2024.as_str())
        );

        // 下一批新事件与未领取批次合并：兄弟目录归并到扫描根全量。
        dirty
            .lock()
            .unwrap()
            .record(now - 400, [format!(r"{root}\2025")]);
        assert!(collect_pending(&state));
        let auto = state.auto_scan.lock().unwrap();
        let record = &auto.records[&key];
        assert!(record.watch_pending);
        assert_eq!(record.watch_scope, None);
        drop(auto);
        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn watch_scope_merges_with_lca_and_full_root_wins() {
        let root = r"D:\Photos";
        let canonical_2024 = crate::util::normalize_path_text("D:/Photos/2024");
        assert_eq!(
            merge_watch_scope(
                root,
                Some("D:/Photos/2024".into()),
                Some("D:/Photos/2024/sub".into())
            )
            .as_deref(),
            Some(canonical_2024.as_str())
        );
        assert_eq!(
            merge_watch_scope(
                root,
                Some("D:/Photos/2024".into()),
                Some("D:/Photos/2025".into())
            ),
            None
        );
        assert_eq!(merge_watch_scope(root, None, Some("D:/Photos/2024".into())), None);
        assert_eq!(merge_watch_scope(root, Some("D:/Photos/2024".into()), None), None);
        // 扫描根自身的直接变化退化为整根。
        assert_eq!(scope_for_dirs(root, &[r"D:\Photos".into()]), None);
        assert_eq!(
            scope_for_dirs(root, &[r"D:\Photos\2024".into()]).as_deref(),
            Some(canonical_2024.as_str())
        );
    }

    #[test]
    fn common_ancestor_finds_shared_directory() {
        let canonical_2024 = crate::util::normalize_path_text("D:/Photos/2024");
        let canonical_root = crate::util::normalize_path_text("D:/Photos");
        let a = common_ancestor(&[
            r"D:\Photos\2024\a.jpg".into(),
            r"D:\Photos\2024\sub\b.jpg".into(),
        ]);
        assert_eq!(a.as_deref(), Some(canonical_2024.as_str()));
        let b = common_ancestor(&[
            r"D:\Photos\2024\a.jpg".into(),
            r"D:\Photos\2025\b.jpg".into(),
        ]);
        assert_eq!(b.as_deref(), Some(canonical_root.as_str()));
        // 单个路径返回自身；空集返回 None。
        assert_eq!(
            common_ancestor(&[r"D:\Photos\x".into()]).as_deref(),
            Some(crate::util::normalize_path_text("D:/Photos/x").as_str())
        );
        assert_eq!(common_ancestor(&[]), None);
        // 不同盘符没有公共祖先。
        assert_eq!(
            common_ancestor(&[r"D:\a".into(), r"E:\b".into()]),
            None
        );
    }
}