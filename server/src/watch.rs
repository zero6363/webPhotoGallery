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
) -> Result<(notify::RecommendedWatcher, Arc<AtomicI64>), String> {
    let dirty_at = Arc::new(AtomicI64::new(0));
    let flag = dirty_at.clone();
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
            flag.store(crate::util::now_unix(), Ordering::Release);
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

    for (key, path) in desired {
        if registry.roots.contains_key(&key) {
            continue;
        }
        if registry.skipped.contains_key(&key) {
            continue;
        }
        if !Path::new(&path).is_dir() {
            registry
                .errors
                .insert(key.clone(), "目录当前不可访问".into());
            continue;
        }
        if is_network_path(&path) {
            registry
                .errors
                .insert(key.clone(), "网络盘不启用实时监听，已按间隔/定时扫描".into());
            continue;
        }
        if too_many_entries(Path::new(&path)) {
            registry.skipped.insert(
                key.clone(),
                format!("目录文件过多（>{MAX_WATCH_ENTRIES}），已降级为间隔/定时扫描"),
            );
            continue;
        }
        match build_watcher(&path, cfg) {
            Ok((watcher, dirty_at)) => {
                registry.errors.remove(&key);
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
                registry.errors.insert(key, err);
            }
        }
    }
}

/// 把“静默足够久”的变化转成待扫描标记。
pub fn collect_pending(state: &AppState) {
    let quiet = crate::util::now_unix() - QUIET_SECS;
    let Ok(registry) = state.watchers.lock() else {
        return;
    };
    if registry.roots.is_empty() {
        return;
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
        return;
    }
    let Ok(mut auto) = state.auto_scan.lock() else {
        return;
    };
    let now = crate::util::now_unix();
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
    }
    auto.save(&state.base);
}

/// 供设置页展示：哪些根正在监听、哪些失败、哪些降级。
pub fn snapshot(state: &AppState) -> serde_json::Value {
    let Ok(registry) = state.watchers.lock() else {
        return serde_json::json!({"watching": [], "errors": {}, "skipped": {}});
    };
    let watching: Vec<&String> = registry.roots.values().map(|w| &w.path).collect();
    serde_json::json!({
        "watching": watching,
        "errors": registry.errors,
        "skipped": registry.skipped,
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