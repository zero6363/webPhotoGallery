//! 扫描根的文件变化监听。
//!
//! 只负责“有没有变化”这一件事：事件进来记一个时间戳，静默 15 秒后交给
//! 调度器置 `watch_pending`，由调度器按串行队列真正触发扫描。
//! 这样监听回调永远不做重活，扫描期间来的事件也不会丢——扫描结束后补一次。

use crate::config::{clean_path, scan_path_key_for_compare, Config};
use crate::state::AppState;
use notify::{RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 事件静默多久才算“变化停止”，避免拷贝大目录时连续触发。
const QUIET_SECS: i64 = 15;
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

struct RootWatcher {
    path: String,
    /// 最近一次相关事件的本地时间戳（0 表示还没有事件）。
    dirty_at: Arc<AtomicI64>,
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
    path: &str,
    cfg: &Config,
    wake: Arc<crate::auto_scan::AutoWake>,
) -> Result<(notify::RecommendedWatcher, Arc<AtomicI64>), String> {
    let dirty_at = Arc::new(AtomicI64::new(0));
    let flag = dirty_at.clone();
    let last_notify = Arc::new(AtomicI64::new(0));
    let excluded_cfg = cfg.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else {
            return;
        };
        if event.paths.is_empty() {
            return;
        }
        let relevant = event.paths.iter().any(|p| {
            let text = p.to_string_lossy().replace('\\', "/");
            !is_excluded(&text, &excluded_cfg)
        });
        if relevant {
            let now = crate::util::now_unix();
            flag.store(now, Ordering::Release);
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
    Ok((watcher, dirty_at))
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
        match build_watcher(&path, cfg, state.watch_wake.clone()) {
            Ok((watcher, dirty_at)) => {
                registry.errors.remove(&key);
                registry.retry_at.remove(&key);
                registry.fail_streak.remove(&key);
                registry.roots.insert(
                    key,
                    RootWatcher {
                        path: path.clone(),
                        dirty_at,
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

/// 把“静默足够久”的变化转成待扫描标记。返回 true 表示有新变化被收下，
/// 调用方应该立刻通知调度器，而不是等它睡到下一档。
pub fn collect_pending(state: &AppState) -> bool {
    let quiet = crate::util::now_unix() - QUIET_SECS;
    let Ok(registry) = state.watchers.lock() else {
        return false;
    };
    if registry.roots.is_empty() {
        return false;
    }
    let ready: Vec<(String, String)> = registry
        .roots
        .iter()
        .filter_map(|(key, watcher)| {
            let at = watcher.dirty_at.load(Ordering::Acquire);
            if at > 0 && at <= quiet {
                Some((key.clone(), watcher.path.clone()))
            } else {
                None
            }
        })
        .collect();
    drop(registry);

    if ready.is_empty() {
        return false;
    }
    let Ok(mut auto) = state.auto_scan.lock() else {
        return false;
    };
    let now = crate::util::now_unix();
    let mut changed = false;
    for (key, path) in ready {
        let record = auto.records.entry(key).or_default();
        if record.path.is_empty() {
            record.path = path;
        }
        if record.watch_last_event.map(|at| at >= now).unwrap_or(false) {
            continue;
        }
        record.watch_last_event = Some(now);
        record.watch_pending = true;
        changed = true;
    }
    auto.save(&state.base);
    changed
}

/// 监听对齐独立成一个慢循环：调度器降到 30 分钟一档时，
/// 新增或恢复的目录也不该等半小时才建上监听。
///
/// 等待时长不是固定一分钟：有目录刚收到事件时，就精确睡到「最后一个事件 + 静默时长」，
/// 这样文件变化 15 秒后就能收下并叫醒调度器，而空闲时仍然是一分钟才醒一次。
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
    for watcher in registry.roots.values() {
        let at = watcher.dirty_at.load(Ordering::Acquire);
        if at <= 0 {
            continue;
        }
        let ready_at = at + QUIET_SECS;
        if ready_at <= now {
            return Duration::from_secs(1);
        }
        earliest = Some(earliest.map(|cur| cur.min(ready_at)).unwrap_or(ready_at));
    }
    match earliest {
        Some(at) => {
            Duration::from_secs(((at - now) as u64).clamp(1, RECONCILE_SECS))
        }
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

/// 清理计时用的辅助：把监听里的 dirty 标记归零（扫描已经开始，事件算已消费）。
pub fn clear_dirty(state: &AppState, path: &str) {
    let Ok(registry) = state.watchers.lock() else {
        return;
    };
    let key = scan_path_key_for_compare(path);
    if let Some(watcher) = registry.roots.get(&key) {
        watcher.dirty_at.store(0, Ordering::Release);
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
}