//! 逐目录自动扫描：间隔扫描、每日定时、文件变化触发。
//!
//! 三条原则，避免自动任务把机器拖死、也避免用户觉得“它偷偷在扫”：
//! 1. 自动任务和手动任务共用同一个串行队列，任何时刻只有一个扫描在跑；
//! 2. 时段策略与磁盘繁忙门控**只管自动任务**，手动扫描永远可以立刻执行，
//!    这也是“某个根可能一整天都轮不到”的兜底手段；
//! 3. 每次推迟都写清原因（`note`），设置页能直接看到“为什么还没扫”。

use crate::config::{clean_path, scan_path_key_for_compare, Config, ScanRootOption};
use crate::scan;
use crate::state::{AppState, JobOrigin};
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const STATE_FILE: &str = "auto_scan_state.json";
/// 距下次任务越远，醒得越慢。单位：秒。最后一档 30 分钟是兜底——
/// 系统时间被改、从长时间休眠恢复，半小时内都能自己纠正过来。
/// 最细一档 5 秒是为了「间隔 1 分钟」这种配置也能准点。
const TICK_LADDER_SECS: [(i64, u64); 6] = [
    (60, 5),
    (600, 30),
    (3600, 120),
    (6 * 3600, 600),
    (24 * 3600, 900),
    (i64::MAX, 1800),
];
/// 没有任何可计算的到期点时（没开自动扫描，或只开了文件监听）用的间隔。
const IDLE_TICK_SECS: u64 = 1800;
/// 磁盘连续繁忙时的推迟节奏（分钟）；8 次之后放弃本轮，等下一个正常到期点。
const DEFER_LADDER_MIN: [i64; 8] = [15, 20, 30, 45, 60, 60, 60, 60];
/// 连续多少次 watch 增量扫描后强制做一次全量，防止监听漏事件留下陈旧索引。
/// 暂时放宽到 50，后续根据扫描日志再调整。
const INCREMENTAL_BEFORE_FULL: u32 = 50;
/// 定时扫描错过后的宽限：超过这个时间就不再补跑，
/// 直接等下一个时刻，避免“晚上十点突然补跑凌晨三点的任务”。
const DAILY_GRACE_SECS: i64 = 3600;
/// 自动任务连续失败时的退避上限。
const MAX_BACKOFF_SECS: i64 = 24 * 3600;

/// 一条执行历史；最近在前，每目录最多保留 HISTORY_LIMIT 条。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoScanHistoryEntry {
    pub at: i64,
    /// interval / interval_days / scheduled / watch / policy ...
    pub trigger: String,
    /// ok / error / cancelled / skipped
    pub result: String,
    pub ms: u64,
    pub note: String,
    /// 本次实际扫描范围（绝对路径）；旧记录没有该字段时为空。
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub updated: u32,
    #[serde(default)]
    pub removed: u32,
    #[serde(default)]
    pub errors: u32,
}

const HISTORY_LIMIT: usize = 30;

fn append_history_full(
    record: &mut AutoScanRecord,
    at: i64,
    trigger: &str,
    result: &str,
    ms: u64,
    note: &str,
    scope: Option<String>,
    added: u32,
    updated: u32,
    removed: u32,
    errors: u32,
) {
    // 只对“跳过”类重复原因限频（例如禁止时段每 5 秒都拦一次）；
    // 真正执行过的扫描（ok/error/cancelled）即使间隔很短也必须逐条保留。
    if result == "skipped" {
        if let Some(last) = record.history.first() {
            if last.trigger == trigger
                && last.result == result
                && last.note == note
                && at.saturating_sub(last.at) < 120
            {
                return;
            }
        }
    }
    record
        .history
        .insert(0, AutoScanHistoryEntry {
            at,
            trigger: trigger.to_string(),
            result: result.to_string(),
            ms,
            note: note.to_string(),
            scope,
            added,
            updated,
            removed,
            errors,
        });
    record.history.truncate(HISTORY_LIMIT);
}

fn append_history(
    record: &mut AutoScanRecord,
    at: i64,
    trigger: &str,
    result: &str,
    ms: u64,
    note: &str,
) {
    append_history_full(record, at, trigger, result, ms, note, None, 0, 0, 0, 0);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoScanRecord {
    /// 目录原始路径，仅用于界面展示（键是清洗后的小写路径）。
    pub path: String,
    pub last_run_at: Option<i64>,
    /// ok / error / cancelled / skipped
    pub last_result: String,
    pub last_error: String,
    pub last_ms: u64,
    /// interval / daily / watch
    pub last_trigger: String,
    pub fail_streak: u32,
    pub defer_streak: u32,
    /// 磁盘繁忙推迟到什么时候（秒级时间戳）。
    pub defer_until: Option<i64>,
    /// 当前规则的下一个到期时间，仅供界面展示。
    pub next_try_at: Option<i64>,
    /// 人话说明：为什么现在还没开始扫。
    pub note: String,
    /// 记录创建时间：刚开启自动扫描时用它算第一次到期。
    pub created_at: i64,
    /// 已执行过的定时时刻，格式 "YYYY-MM-DD HH:MM"，避免同一时刻重复触发。
    pub daily_slot: String,
    /// 文件变化触发的待补跑标记（扫描期间来的事件结束后补一次）。
    pub watch_pending: bool,
    /// watch 触发的增量扫描范围（多个脏目录的最近公共祖先）；None 表示扫整个根。
    pub watch_scope: Option<String>,
    /// 连续增量扫描次数，达到阈值后强制全量一次，防止 watch 漏事件留下陈旧索引。
    pub incremental_streak: u32,
    /// 自上次扫描以来收到过文件变化事件（用于界面提示）。
    pub watch_last_event: Option<i64>,
    /// 最近执行历史，供设置页查询。
    pub history: Vec<AutoScanHistoryEntry>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AutoScanState {
    /// 键是清洗后的小写路径（`scan_path_key_for_compare`），值是每个目录的自动扫描记录。
    pub records: BTreeMap<String, AutoScanRecord>,
    /// 最近一次磁盘占用采样（% Disk Time）。
    pub disk_percent: f64,
    pub disk_busy: bool,
    pub disk_available: bool,
    pub disk_note: String,
    pub last_tick_at: Option<i64>,
    /// 最近一次**为启动自动任务**做磁盘检查的时间。
    /// 磁盘占用不是常驻采样：只在某个任务真要启动前读一次，用来解释“为什么还没扫”。
    pub disk_checked_at: Option<i64>,
    /// 调度器当前采用的 tick 间隔（秒）。距离下次任务越远越大，供界面解释“它还醒着吗”。
    pub tick_interval_secs: u64,
    /// 调度器下一次醒来的时间。
    pub next_wake_at: Option<i64>,
    /// 累计 tick 次数：用来验证降频真的生效，不持久化。
    pub tick_count: u64,
    /// 正在监听的目录（仅 watch 规则生效且监听成功的根）。
    pub watching: Vec<String>,
    /// 监听失败的根及原因。
    pub watch_errors: BTreeMap<String, String>,
}

impl AutoScanState {
    pub fn load(base: &Path) -> Self {
        let path = base.join(STATE_FILE);
        let mut state = fs_read_json(&path).unwrap_or_default();
        state.disk_available = false;
        state.disk_note = String::new();
        state.watching.clear();
        state.watch_errors.clear();
        state
    }

    pub fn save(&self, base: &Path) {
        let path = base.join(STATE_FILE);
        let payload = serde_json::json!({
            "version": 1,
            "records": self.records,
        });
        let tmp = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn record(&self, key: &str) -> Option<&AutoScanRecord> {
        self.records.get(key)
    }
}

fn fs_read_json(path: &Path) -> Option<AutoScanState> {
    let raw = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let records: BTreeMap<String, AutoScanRecord> =
        serde_json::from_value(value.get("records")?.clone()).ok()?;
    Some(AutoScanState {
        records,
        ..Default::default()
    })
}

pub fn state_snapshot(state: &AppState) -> serde_json::Value {
    let guard = state.auto_scan.lock();
    match guard {
        Ok(auto) => serde_json::to_value(&*auto).unwrap_or(serde_json::json!({})),
        Err(_) => serde_json::json!({}),
    }
}

/// 扫描结束后回报结果。手动扫描不写自动记录的“最近一次”，
/// 否则会打乱间隔基准，让自动任务以为刚扫过。
pub fn record_scan_finished(
    state: &AppState,
    auto_root: Option<&str>,
    scan_scope: Option<&str>,
    origin: JobOrigin,
    cancelled: bool,
    elapsed_ms: u64,
) {
    if origin == JobOrigin::Manual {
        return;
    }
    // 自动任务的完成结果必须写回配置里的扫描根记录；
    // `scan_scope` 只是本次实际扫描的子范围，不能拿它当记录 key。
    let Some(root_path) = auto_root else {
        return;
    };
    let key = scan_path_key_for_compare(root_path);
    let (phase, message, added, updated, removed, errors) = state
        .scan
        .lock()
        .map(|s| {
            (
                s.phase.clone(),
                s.message.clone(),
                s.added as u32,
                s.updated as u32,
                s.removed as u32,
                s.errors as u32,
            )
        })
        .unwrap_or_default();
    let (result, error) = if cancelled {
        ("cancelled", String::new())
    } else if phase == "error" {
        ("error", message)
    } else {
        ("ok", String::new())
    };

    let has_pending = {
        let Ok(mut auto) = state.auto_scan.lock() else {
            return;
        };
        let entry = auto.records.entry(key.clone()).or_default();
        if entry.path.is_empty() {
            entry.path = root_path.to_string();
        }
        let now = crate::util::now_unix();
        entry.last_run_at = Some(now);
        entry.last_result = result.to_string();
        entry.last_error = error.clone();
        append_history_full(
            entry,
            now,
            origin.as_str(),
            result,
            elapsed_ms,
            &error,
            scan_scope.map(str::to_string),
            added,
            updated,
            removed,
            errors,
        );
        entry.last_ms = elapsed_ms;
        entry.last_trigger = origin.as_str().to_string();
        entry.defer_streak = 0;
        entry.defer_until = None;
        // 不碰 watch_pending / watch_scope：扫描进行期间新封存的批次
        // 属于下一轮补扫，由调度器领取，不能被收尾逻辑清掉。
        entry.note.clear();
        if entry.watch_pending {
            entry.note = "有新的文件变化，等待补扫".into();
        }
        if result == "ok" {
            entry.fail_streak = 0;
            let incremental_watch = origin == JobOrigin::Watch
                && scan_scope
                    .map(|scope| scan_path_key_for_compare(scope) != key)
                    .unwrap_or(false);
            if incremental_watch {
                entry.incremental_streak = entry.incremental_streak.saturating_add(1);
            } else {
                entry.incremental_streak = 0;
            }
        } else if result == "error" {
            entry.fail_streak = entry.fail_streak.saturating_add(1);
        }
        if origin == JobOrigin::Daily && entry.daily_slot.is_empty() {
            entry.daily_slot = now_slot_label();
        }
        let has_pending = entry.watch_pending;
        auto.save(&state.base);
        has_pending
    };
    if has_pending {
        state.auto_wake.notify();
    }
}

fn now_slot_label() -> String {
    Local::now().format("%Y-%m-%d %H:%M").to_string()
}

/// 解析 "HH:MM"，返回当天的分钟数。
pub fn parse_hhmm(value: &str) -> Option<u32> {
    let (h, m) = value.trim().split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

fn minutes_of_day(now: chrono::DateTime<Local>) -> u32 {
    now.hour() * 60 + now.minute()
}

/// 时段窗口 "HH:MM-HH:MM"，左闭右开，支持跨天（22:00-06:00）。
fn in_window(minutes: u32, window: &str) -> bool {
    let Some((start, end)) = window.split_once('-') else {
        return false;
    };
    let (Some(start), Some(end)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    if start == end {
        return false;
    }
    if start < end {
        minutes >= start && minutes < end
    } else {
        minutes >= start || minutes < end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allowed,
    DeniedByBlacklist,
    OutsideWhitelist,
}

pub fn policy_verdict(cfg: &Config, now: chrono::DateTime<Local>) -> PolicyVerdict {
    let policy = &cfg.scan_time_policy;
    if !policy.enabled {
        return PolicyVerdict::Allowed;
    }
    let minutes = minutes_of_day(now);
    let deny = policy
        .deny
        .iter()
        .filter(|w| !w.trim().is_empty())
        .any(|w| in_window(minutes, w));
    if deny {
        return PolicyVerdict::DeniedByBlacklist;
    }
    let allow: Vec<&String> = policy.allow.iter().filter(|w| !w.trim().is_empty()).collect();
    if allow.is_empty() || allow.iter().any(|w| in_window(minutes, w)) {
        PolicyVerdict::Allowed
    } else {
        PolicyVerdict::OutsideWhitelist
    }
}

/// 校验时段表达式，返回非法项；供保存设置时提示。
pub fn invalid_windows(list: &[String]) -> Vec<String> {
    list.iter()
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty())
        .filter(|w| {
            let Some((start, end)) = w.split_once('-') else {
                return true;
            };
            parse_hhmm(start).is_none() || parse_hhmm(end).is_none()
        })
        .collect()
}

/// 每天某个时刻的本地时间戳。
fn daily_instant(date: NaiveDate, minutes: u32) -> Option<i64> {
    let hour = minutes / 60;
    let minute = minutes % 60;
    Local
        .with_ymd_and_hms(date.year(), date.month(), date.day(), hour, minute, 0)
        .single()
        .map(|dt| dt.timestamp())
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => 30,
    }
}

/// 某条定时规则在指定日期的触发时刻与去重标签；不符合该周期则返回 None。
/// 每月的 29/30/31 号在短月份自动落到当月最后一天。
fn schedule_on(
    schedule: &crate::config::AutoScanSchedule,
    date: NaiveDate,
) -> Option<(i64, String)> {
    let minutes = parse_hhmm(&schedule.time)?;
    let hit = match schedule.kind.as_str() {
        "daily" => true,
        "weekly" => {
            (1..=7).contains(&schedule.day)
                && date.weekday().num_days_from_monday() + 1 == schedule.day
        }
        "monthly" => {
            let last = days_in_month(date.year(), date.month());
            date.day() == schedule.day.clamp(1, 31).min(last)
        }
        _ => false,
    };
    if !hit {
        return None;
    }
    let at = daily_instant(date, minutes)?;
    Some((at, format!("{} {}", date.format("%Y-%m-%d"), schedule.time)))
}

fn schedule_window(kind: &str) -> i64 {
    match kind {
        "weekly" => 8,
        "monthly" => 40,
        _ => 3,
    }
}

/// 最近一次已经到点的触发（在宽限窗口内由调用方再筛）。
fn schedule_past(
    schedule: &crate::config::AutoScanSchedule,
    today: NaiveDate,
    now: i64,
) -> Option<(i64, String)> {
    use chrono::Duration as ChronoDuration;
    for back in 0..schedule_window(&schedule.kind) {
        let date = today - ChronoDuration::days(back);
        if let Some(hit) = schedule_on(schedule, date) {
            if hit.0 <= now {
                return Some(hit);
            }
        }
    }
    None
}

/// 下一次（严格大于 now）的触发时间。
fn schedule_next(
    schedule: &crate::config::AutoScanSchedule,
    today: NaiveDate,
    now: i64,
) -> Option<i64> {
    use chrono::Duration as ChronoDuration;
    for ahead in 0..schedule_window(&schedule.kind) {
        let date = today + ChronoDuration::days(ahead);
        if let Some(hit) = schedule_on(schedule, date) {
            if hit.0 > now {
                return Some(hit.0);
            }
        }
    }
    None
}

/// 把一次“该不该扫”的判断收敛成候选：返回最早到期的 (key, 触发方式, 到期时间, 定时标签)。
fn due_candidates(
    cfg: &Config,
    auto: &AutoScanState,
    now: i64,
) -> Option<(String, String, ScanRootOption, i64, String)> {
    let today = Local::now().date_naive();
    let mut best: Option<(String, String, ScanRootOption, i64, String)> = None;

    for option in &cfg.scan_root_options {
        if !option.auto.is_enabled() {
            continue;
        }
        let path = clean_path(&option.path);
        if path.is_empty() {
            continue;
        }
        let key = scan_path_key_for_compare(&path);
        let record = auto.records.get(&key);
        let mut due_at: Option<i64> = None;
        let mut trigger = "";
        let mut slot_label = String::new();

        if option.auto.interval_days > 0 {
            let interval = i64::from(option.auto.interval_days) * 86400;
            let base = record
                .and_then(|r| r.last_run_at)
                .or_else(|| record.map(|r| r.created_at))
                .unwrap_or(now);
            let mut at = base + interval;
            if let Some(streak) = record.map(|r| r.fail_streak).filter(|s| *s >= 3) {
                let factor = i64::from(streak.saturating_sub(2)).min(8);
                at += interval.saturating_mul(factor - 1).min(7 * 86400);
            }
            if due_at.map(|cur| at < cur).unwrap_or(true) {
                due_at = Some(at);
                trigger = "interval_days";
            }
        }

        if option.auto.interval_minutes > 0 {
            let interval = i64::from(option.auto.interval_minutes) * 60;
            let base = record
                .and_then(|r| r.last_run_at)
                .or_else(|| record.map(|r| r.created_at))
                .unwrap_or(now);
            let mut at = base + interval;
            // 连续失败时翻倍退避，最多 24 小时。
            if let Some(streak) = record.map(|r| r.fail_streak).filter(|s| *s >= 3) {
                let factor = i64::from(streak.saturating_sub(2)).min(8);
                at += interval.saturating_mul(factor - 1).min(MAX_BACKOFF_SECS);
            }
            if due_at.map(|cur| at < cur).unwrap_or(true) {
                due_at = Some(at);
                trigger = "interval";
            }
        }

        // 每天 / 每周 / 每月统一按最近一个到期时刻判断。
        let mut earliest: Option<(i64, String)> = None;
        for schedule in &option.auto.schedules {
            let Some((at, label)) = schedule_past(schedule, today, now) else {
                continue;
            };
            if now - at > DAILY_GRACE_SECS {
                continue;
            }
            let done = record
                .map(|r| r.daily_slot == label)
                .unwrap_or(false);
            let already = record
                .and_then(|r| r.last_run_at)
                .map(|last| last >= at)
                .unwrap_or(false);
            if done || already {
                continue;
            }
            if earliest.as_ref().map(|cur| at < cur.0).unwrap_or(true) {
                earliest = Some((at, label));
            }
        }
        if let Some((at, label)) = earliest {
            if due_at.map(|cur| at < cur).unwrap_or(true) {
                due_at = Some(at);
                trigger = "scheduled";
                slot_label = label;
            }
        }

        if option.auto.watch && record.map(|r| r.watch_pending).unwrap_or(false) {
            if due_at.map(|cur| now < cur).unwrap_or(true) {
                due_at = Some(now);
                trigger = "watch";
            }
        }

        let Some(at) = due_at else { continue };
        if at > now {
            continue;
        }
        if let Some(delay) = record.and_then(|r| r.defer_until) {
            if delay > now {
                continue;
            }
        }
        if best.as_ref().map(|(_, _, _, cur, _)| at < *cur).unwrap_or(true) {
            best = Some((key, trigger.to_string(), option.clone(), at, slot_label));
        }
    }
    best
}

/// 计算“下一次尝试”的时间，写回记录用于界面展示。
fn refresh_next_try(cfg: &Config, auto: &mut AutoScanState) {
    let now = crate::util::now_unix();
    let today = Local::now().date_naive();
    let mut valid_keys: Vec<String> = Vec::new();
    for option in &cfg.scan_root_options {
        let path = clean_path(&option.path);
        if path.is_empty() {
            continue;
        }
        let key = scan_path_key_for_compare(&path);
        valid_keys.push(key.clone());
        let record = auto.records.entry(key).or_insert_with(|| AutoScanRecord {
            path: path.clone(),
            created_at: now,
            ..Default::default()
        });
        if record.path.is_empty() {
            record.path = path.clone();
        }
        if !option.auto.is_enabled() {
            record.next_try_at = None;
            record.defer_until = None;
            record.defer_streak = 0;
            record.watch_pending = false;
            record.watch_scope = None;
            record.incremental_streak = 0;
            // 不要在这里写“未开启自动扫描”：界面用开关本身表达这件事，
            // 写进 note 会和状态标签重复，也会被误读成“设置没生效”。
            record.note.clear();
            continue;
        }
        if !option.auto.watch {
            record.watch_pending = false;
            record.watch_scope = None;
            record.incremental_streak = 0;
        }
        let mut next: Option<i64> = None;
        let base = record.last_run_at.unwrap_or(record.created_at);
        if option.auto.interval_days > 0 {
            next = Some(base + i64::from(option.auto.interval_days) * 86400);
        }
        if option.auto.interval_minutes > 0 {
            let at = base + i64::from(option.auto.interval_minutes) * 60;
            next = Some(next.map(|cur| cur.min(at)).unwrap_or(at));
        }
        for schedule in &option.auto.schedules {
            let Some(at) = schedule_next(schedule, today, now) else {
                continue;
            };
            next = Some(next.map(|cur| cur.min(at)).unwrap_or(at));
        }
        if option.auto.watch && record.watch_pending {
            next = Some(now);
        }
        if let Some(delay) = record.defer_until {
            if delay > now {
                next = Some(next.map(|cur| cur.max(delay)).unwrap_or(delay));
                record.note = format!(
                    "磁盘繁忙，推迟到 {}",
                    crate::util::format_unix(delay).replace('T', " ")
                );
            }
        }
        record.next_try_at = next;
        if record.note.is_empty() && next.map(|at| at <= now).unwrap_or(false) {
            record.note = "等待扫描队列空闲".into();
        }
    }
    // 目录被移除后不再保留它的自动扫描记录，避免设置文件越积越多。
    auto.records.retain(|key, _| valid_keys.contains(key));
}

/// 保存设置后立刻重算“下次尝试”。
///
/// 不重算的话，界面会在最长一个 tick（30 秒）里沿用上一轮算出来的 `next_try_at`：
/// 用户刚关掉自动扫描，行里还挂着“下次 21:14”；反过来刚打开，也要等半分钟才有时间。
pub fn refresh_after_config_change(state: &AppState) {
    let cfg = match state.config.read() {
        Ok(cfg) => cfg.clone(),
        Err(_) => return,
    };
    if let Ok(mut auto) = state.auto_scan.lock() {
        refresh_next_try(&cfg, &mut *auto);
        auto.save(&state.base);
    }
    // 调度器可能正睡在 30 分钟那一档上；保存完必须立刻叫醒它重排，
    // 否则用户会以为“设置没生效”。
    state.auto_wake.notify();
    // 监听对齐跟着一起重排：勾上「文件变化时自动扫描」不该等一分钟才建监听。
    state.watch_wake.notify();
}

/// 跳过一轮后把到期基准往前推，避免同一轮反复重试。
fn advance_after_skip(record: &mut AutoScanRecord, trigger: &str, now: i64, slot: &str) {
    match trigger {
        "interval" | "interval_days" => record.last_run_at = Some(now),
        "scheduled" => {
            if slot.is_empty() {
                record.daily_slot = now_slot_label();
            } else {
                record.daily_slot = slot.to_string();
            }
        }
        "watch" => {
            record.watch_pending = false;
            record.watch_scope = None;
        }
        _ => {}
    }
    append_history(record, now, trigger, "skipped", 0, &record.note.clone());
    record.defer_streak = 0;
    record.defer_until = None;
}

fn scan_busy(state: &AppState) -> bool {
    let running = state.scan.lock().map(|s| s.running).unwrap_or(false);
    let queued = state
        .scan_queue
        .lock()
        .map(|q| !q.is_empty())
        .unwrap_or(false);
    running || queued
}

/// 调度器的唤醒开关：让「睡到下次任务」和「保存设置立刻生效」不冲突。
///
/// 没有它的话，tick 间隔放大到 30 分钟后，用户改完设置最坏要等半小时才生效。
/// 用计数器而不是 bool，避免连续两次 notify 被合并掉。
#[derive(Default)]
pub struct AutoWake {
    epoch: std::sync::Mutex<u64>,
    cv: std::sync::Condvar,
}

impl AutoWake {
    pub fn new() -> Self {
        Self::default()
    }

    /// 打断当前等待，让调度器立刻重新算一遍间隔并 tick。
    pub fn notify(&self) {
        if let Ok(mut epoch) = self.epoch.lock() {
            *epoch = epoch.wrapping_add(1);
        }
        self.cv.notify_all();
    }

    /// 最多等 `timeout`；返回 true 表示是被 notify 提前叫醒的。
    pub fn wait(&self, timeout: Duration) -> bool {
        let Ok(epoch) = self.epoch.lock() else {
            std::thread::sleep(timeout);
            return false;
        };
        let before = *epoch;
        match self.cv.wait_timeout(epoch, timeout) {
            Ok((guard, _)) => *guard != before,
            Err(_) => false,
        }
    }
}

/// 按「距下次任务还有多久」选 tick 间隔。距离为负（已到期）按 0 算，走最细一档。
pub fn tick_interval_secs(distance: Option<i64>) -> u64 {
    let Some(distance) = distance else {
        return IDLE_TICK_SECS;
    };
    let distance = distance.max(0);
    for (limit, secs) in TICK_LADDER_SECS {
        if distance <= limit {
            return secs;
        }
    }
    IDLE_TICK_SECS
}

/// 算出这一轮该睡多久，以及界面上要显示的「下次醒来」时间。
///
/// 取所有已开启目录里最近的一个 `next_try_at`：一个目录 40 分钟间隔、
/// 另一个每天 03:00，就按 40 分钟那个走，不会漏掉任何一边。
/// `defer_until` 已经被 `refresh_next_try` 折进 `next_try_at`，这里不重复计算。
pub fn tick_plan(state: &AppState) -> (u64, Option<i64>) {
    let now = crate::util::now_unix();
    let Ok(auto) = state.auto_scan.lock() else {
        return (IDLE_TICK_SECS, None);
    };
    let mut nearest: Option<i64> = None;
    for record in auto.records.values() {
        let Some(at) = record.next_try_at else {
            continue;
        };
        nearest = Some(nearest.map(|cur| cur.min(at)).unwrap_or(at));
    }
    let secs = tick_interval_secs(nearest.map(|at| at - now));
    (secs, Some(now + secs as i64))
}

/// 启动调度线程。测试环境不启动，避免后台线程干扰单元测试。
pub fn spawn(state: AppState) {
    std::thread::spawn(move || {
        let mut meter = crate::disk::DiskMeter::new();
        // 启动后稍等一会再第一次 tick，让服务先完成监听与自检。
        std::thread::sleep(Duration::from_secs(10));
        loop {
            tick(&state, &mut meter);
            let (secs, next_wake_at) = tick_plan(&state);
            if let Ok(mut auto) = state.auto_scan.lock() {
                auto.tick_interval_secs = secs;
                auto.next_wake_at = next_wake_at;
                auto.tick_count = auto.tick_count.saturating_add(1);
            }
            // 睡着的时候配置可能被改：notify 会立刻打断这里重排。
            state.auto_wake.wait(Duration::from_secs(secs));
        }
    });
}

fn tick(state: &AppState, meter: &mut crate::disk::DiskMeter) {
    let cfg = match state.config.read() {
        Ok(cfg) => cfg.clone(),
        Err(_) => return,
    };
    let now = crate::util::now_unix();

    // 1. 只刷新界面要解释的“下次尝试”。
    //    磁盘占用**不在这里采样** —— 它只在下面真的要启动一次自动任务之前读一次。
    if let Ok(mut auto) = state.auto_scan.lock() {
        auto.last_tick_at = Some(now);
        // 2. 刷新每个根的“下次尝试”，保证设置页能解释为什么还没扫。
        refresh_next_try(&cfg, &mut *auto);
    }

    // 3. 监听器对齐与“静默足够久”的收集已经挪到独立的慢循环（`watch::spawn_reconciler`）：
    //    调度器降到 30 分钟一次时，新增/恢复的目录不该等半小时才建监听。

    if scan_busy(state) {
        return;
    }

    let auto_snapshot = match state.auto_scan.lock() {
        Ok(auto) => auto.clone(),
        Err(_) => return,
    };
    let Some((key, trigger, option, _due, slot_label)) = due_candidates(&cfg, &auto_snapshot, now) else {
        return;
    };

    // 目录掉线（移动盘未插、网络盘断开）时不要每 30 秒重试一次：
    // 记一条“跳过”并推进到下一个到期点。
    if !Path::new(&option.path).is_dir() {
        if let Ok(mut auto) = state.auto_scan.lock() {
            if let Some(record) = auto.records.get_mut(&key) {
                record.last_result = "skipped".into();
                record.last_error = "目录不存在或不可访问".into();
                record.last_trigger = trigger.clone();
                record.note = "目录不存在或不可访问，已跳过本次自动扫描".into();
                record.watch_pending = false;
                record.watch_scope = None;
                advance_after_skip(record, &trigger, now, &slot_label);
            }
            auto.save(&state.base);
        }
        return;
    }

    // 4. 时段策略：只在自动任务上生效；被拦下时写清原因。
    let verdict = policy_verdict(&cfg, Local::now());
    if verdict != PolicyVerdict::Allowed {
        if let Ok(mut auto) = state.auto_scan.lock() {
            if let Some(record) = auto.records.get_mut(&key) {
                record.note = match verdict {
                    PolicyVerdict::DeniedByBlacklist => "当前处于禁止时段，改到允许时段再扫".into(),
                    PolicyVerdict::OutsideWhitelist => "当前不在允许时段，等白名单时段再扫".into(),
                    PolicyVerdict::Allowed => String::new(),
                };
                append_history(record, now, "policy", "skipped", 0, &record.note.clone());
            }
            auto.save(&state.base);
        }
        return;
    }

    // 5. 磁盘门控：只在这一次真的要启动前采样一次，并记下检查时间。
    //    采样失败（PDH 被禁用等）时降级为“不门控”，界面能看到原因。
    let sample = meter.sample();
    let busy = sample.percent >= f64::from(cfg.scan_disk_threshold);
    if let Ok(mut auto) = state.auto_scan.lock() {
        auto.disk_percent = sample.percent;
        auto.disk_available = sample.available;
        auto.disk_busy = busy;
        auto.disk_note = sample.note.clone();
        auto.disk_checked_at = Some(now);
    }
    if busy {
        if let Ok(mut auto) = state.auto_scan.lock() {
            if let Some(record) = auto.records.get_mut(&key) {
                record.defer_streak = record.defer_streak.saturating_add(1);
                let streak = record.defer_streak as usize;
                record.last_result = "skipped".into();
                record.last_error.clear();
                record.last_trigger = trigger.clone();
                if streak > DEFER_LADDER_MIN.len() {
                    // 放弃本轮：把基准推到下一个正常到期点，避免每 30 秒重试。
                    record.defer_streak = 0;
                    record.defer_until = None;
                    record.note = format!(
                        "磁盘持续繁忙（{:.0}%），本轮放弃，等下一个到期点",
                        sample.percent
                    );
                    if trigger == "interval" || trigger == "interval_days" {
                        record.last_run_at = Some(now);
                    }
                    if trigger == "scheduled" {
                        record.daily_slot = if slot_label.is_empty() {
                            now_slot_label()
                        } else {
                            slot_label.clone()
                        };
                    }
                    if trigger == "watch" {
                        record.watch_pending = false;
                        record.watch_scope = None;
                    }
                } else {
                    let delay = DEFER_LADDER_MIN[streak - 1] * 60;
                    let until = now + delay;
                    record.defer_until = Some(until);
                    record.note = format!(
                        "磁盘繁忙（{:.0}% ≥ 阈值），推迟到 {}（第 {} 次）",
                        sample.percent,
                        crate::util::format_unix(until).replace('T', " "),
                        streak
                    );
                }
                append_history(record, now, &trigger, "skipped", 0, &record.note.clone());
            }
            auto.save(&state.base);
        }
        return;
    }

    // 6. 在 auto_scan 锁内原子领取本轮待扫批次。
    //    - watch：取走待扫范围和标记，决定本轮增量/全量；
    //    - interval/daily：本轮本来就是全根扫描，顺带覆盖并清掉启动前积压的 watch 批次；
    //      但领取之后（扫描进行中）新封存的批次会继续保留，完成后立即补扫。
    let origin = match trigger.as_str() {
        "scheduled" => JobOrigin::Daily,
        "watch" => JobOrigin::Watch,
        _ => JobOrigin::Interval,
    };
    let claim = {
        let Ok(mut auto) = state.auto_scan.lock() else {
            return;
        };
        let Some(record) = auto.records.get_mut(&key) else {
            return;
        };
        match claim_auto_batch(record, &option.path, origin, |scope| {
            Path::new(scope).is_dir()
        }) {
            Some(claim) => claim,
            None => return,
        }
    };
    // 不持有 auto_scan 锁时入队，避免与扫描 worker 的回调形成锁顺序问题。
    let outcome = scan::enqueue_auto_scan(state, claim.scan_scope.clone(), option.path.clone(), origin);
    let mut notify_retry = false;
    if let Ok(mut auto) = state.auto_scan.lock() {
        if let Some(record) = auto.records.get_mut(&key) {
            match outcome {
                scan::EnqueueOutcome::Enqueued => {
                    record.note = if origin == JobOrigin::Watch {
                        if claim.force_full {
                            "已加入队列（文件变化·全量校准）".into()
                        } else {
                            format!("已加入队列（文件变化·增量 {}）", claim.scan_scope)
                        }
                    } else {
                        format!("已加入队列（{}触发）", origin.label())
                    };
                    record.defer_streak = 0;
                    record.defer_until = None;
                    if !slot_label.is_empty() {
                        record.daily_slot = slot_label.clone();
                    }
                }
                scan::EnqueueOutcome::AlreadyScheduled => {
                    // 没有真正新建任务就不算领取成功：把本轮取走的待扫批次还回去，
                    // 等待同范围任务结束后重试，不能提前清掉变化。
                    restore_claimed_pending(record, &option.path, &claim);
                    record.note = if origin == JobOrigin::Watch {
                        "同范围扫描正在进行，变化已保留等待补扫".into()
                    } else {
                        "同范围扫描正在进行，稍后重试".into()
                    };
                    notify_retry = record.watch_pending;
                }
                scan::EnqueueOutcome::Rejected => {
                    restore_claimed_pending(record, &option.path, &claim);
                    record.note = "无法加入队列，待扫变化已保留，稍后重试".into();
                    notify_retry = record.watch_pending;
                }
            }
        }
        auto.save(&state.base);
    }
    if notify_retry {
        state.auto_wake.notify();
    }
}

/// 本轮从自动记录里领取到的扫描批次；入队失败时按它恢复待扫状态。
#[derive(Debug, PartialEq, Eq)]
struct ClaimedBatch {
    scan_scope: String,
    force_full: bool,
    had_pending: bool,
    watch_scope: Option<String>,
}

/// 原子领取待扫批次（调用方持有 auto_scan 锁）。
fn claim_auto_batch(
    record: &mut AutoScanRecord,
    root_path: &str,
    origin: JobOrigin,
    scope_exists: impl Fn(&str) -> bool,
) -> Option<ClaimedBatch> {
    let had_pending = record.watch_pending;
    let pending_scope = record.watch_scope.take();
    match origin {
        JobOrigin::Watch => {
            if !had_pending {
                return None;
            }
            record.watch_pending = false;
            let root_key = scan_path_key_for_compare(root_path);
            let incremental = pending_scope.as_deref().is_some_and(|scope| {
                scan_path_key_for_compare(scope) != root_key && scope_exists(scope)
            });
            let force_full =
                record.incremental_streak >= INCREMENTAL_BEFORE_FULL || !incremental;
            Some(ClaimedBatch {
                scan_scope: if force_full {
                    root_path.to_string()
                } else {
                    pending_scope.clone().unwrap_or_else(|| root_path.to_string())
                },
                force_full,
                had_pending,
                watch_scope: pending_scope,
            })
        }
        _ => {
            record.watch_pending = false;
            Some(ClaimedBatch {
                scan_scope: root_path.to_string(),
                force_full: true,
                had_pending,
                watch_scope: pending_scope,
            })
        }
    }
}

/// 把本轮领取的 watch 批次恢复回记录；若入队期间又封存了新批次，则合并范围。
fn restore_claimed_pending(record: &mut AutoScanRecord, root_path: &str, claim: &ClaimedBatch) {
    if !claim.had_pending {
        return;
    }
    let scope = claim
        .watch_scope
        .as_deref()
        .map(clean_path)
        .filter(|value| !value.is_empty());
    if record.watch_pending {
        record.watch_scope =
            crate::watch::merge_watch_scope(root_path, record.watch_scope.clone(), scope);
    } else {
        record.watch_pending = true;
        record.watch_scope = scope;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ScanTimePolicy;

    fn cfg_with(allow: Vec<&str>, deny: Vec<&str>) -> Config {
        let mut cfg = Config::default();
        cfg.scan_time_policy = ScanTimePolicy {
            enabled: true,
            allow: allow.into_iter().map(str::to_string).collect(),
            deny: deny.into_iter().map(str::to_string).collect(),
        };
        cfg
    }

    fn at(hour: u32, minute: u32) -> chrono::DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 12, 15, hour, minute, 0)
            .single()
            .unwrap()
    }

    #[test]
    fn tick_ladder_tightens_as_the_next_run_gets_closer() {
        // 没有任何到期点：闲时最慢一档。
        assert_eq!(tick_interval_secs(None), IDLE_TICK_SECS);
        // 已到期或一分钟内：最细一档，保证「间隔 1 分钟」也能准点。
        assert_eq!(tick_interval_secs(Some(-5)), 5);
        assert_eq!(tick_interval_secs(Some(0)), 5);
        assert_eq!(tick_interval_secs(Some(60)), 5);
        assert_eq!(tick_interval_secs(Some(61)), 30);
        assert_eq!(tick_interval_secs(Some(600)), 30);
        assert_eq!(tick_interval_secs(Some(601)), 120);
        assert_eq!(tick_interval_secs(Some(3600)), 120);
        assert_eq!(tick_interval_secs(Some(3601)), 600);
        assert_eq!(tick_interval_secs(Some(6 * 3600)), 600);
        assert_eq!(tick_interval_secs(Some(6 * 3600 + 1)), 900);
        assert_eq!(tick_interval_secs(Some(24 * 3600)), 900);
        assert_eq!(tick_interval_secs(Some(24 * 3600 + 1)), 1800);
        // 档位必须单调不增：距离拉长只会更慢，不会忽然变密。
        let mut last = 0;
        for step in 0..(48 * 3600) {
            let secs = tick_interval_secs(Some(step));
            assert!(secs >= last, "间隔在 {step} 秒处回退了");
            last = secs;
        }
    }

    #[test]
    fn wake_notify_interrupts_wait() {
        use std::sync::Arc;
        let wake = Arc::new(AutoWake::new());
        let waiter = wake.clone();
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || waiter.wait(Duration::from_secs(5)));
        // 给等待线程一点时间真正睡下去。
        std::thread::sleep(Duration::from_millis(120));
        wake.notify();
        assert!(handle.join().unwrap(), "notify 没有打断等待");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "被唤醒得太慢：{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn wake_wait_times_out_without_notify() {
        let wake = AutoWake::new();
        let started = std::time::Instant::now();
        assert!(!wake.wait(Duration::from_millis(150)));
        assert!(started.elapsed() >= Duration::from_millis(140));
    }

    #[test]
    fn windows_are_left_closed_right_open_and_support_overnight() {
        assert!(in_window(3 * 60, "02:00-04:00"));
        assert!(!in_window(4 * 60, "02:00-04:00"));
        assert!(in_window(2 * 60, "02:00-04:00"));
        // 跨天窗口：22:00-06:00
        assert!(in_window(23 * 60, "22:00-06:00"));
        assert!(in_window(2 * 60, "22:00-06:00"));
        assert!(!in_window(12 * 60, "22:00-06:00"));
    }

    #[test]
    fn blacklist_wins_over_whitelist() {
        let cfg = cfg_with(vec!["00:00-23:59"], vec!["09:00-18:00"]);
        assert_eq!(
            policy_verdict(&cfg, at(10, 0)),
            PolicyVerdict::DeniedByBlacklist
        );
        assert_eq!(policy_verdict(&cfg, at(20, 0)), PolicyVerdict::Allowed);
    }

    #[test]
    fn empty_whitelist_means_all_day() {
        let cfg = cfg_with(vec![], vec!["01:00-02:00"]);
        assert_eq!(policy_verdict(&cfg, at(12, 0)), PolicyVerdict::Allowed);
        assert_eq!(
            policy_verdict(&cfg, at(1, 30)),
            PolicyVerdict::DeniedByBlacklist
        );
    }

    #[test]
    fn whitelist_outside_blocks_scan() {
        let cfg = cfg_with(vec!["02:00-05:00"], vec![]);
        assert_eq!(
            policy_verdict(&cfg, at(12, 0)),
            PolicyVerdict::OutsideWhitelist
        );
        assert_eq!(policy_verdict(&cfg, at(3, 0)), PolicyVerdict::Allowed);
    }

    #[test]
    fn invalid_windows_are_reported() {
        let bad = invalid_windows(&[
            "02:00-05:00".to_string(),
            "25:00-26:00".to_string(),
            "no-dash".to_string(),
            "".to_string(),
        ]);
        assert_eq!(bad.len(), 2);
    }

    #[test]
    fn disabled_policy_never_blocks() {
        let cfg = Config::default();
        assert_eq!(policy_verdict(&cfg, at(3, 0)), PolicyVerdict::Allowed);
    }

    #[test]
    fn weekly_and_monthly_schedules_hit_expected_dates() {
        use crate::config::AutoScanSchedule;
        use chrono::Duration as ChronoDuration;

        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let weekly = AutoScanSchedule {
            kind: "weekly".into(),
            day: 2, // 周二
            time: "03:30".into(),
            ..Default::default()
        };
        let mut tuesday = today;
        while tuesday.weekday() != chrono::Weekday::Tue {
            tuesday -= ChronoDuration::days(1);
        }
        assert!(schedule_on(&weekly, tuesday).is_some());
        assert!(schedule_on(&weekly, tuesday - ChronoDuration::days(1)).is_none());

        let monthly = AutoScanSchedule {
            kind: "monthly".into(),
            day: 31,
            time: "20:00".into(),
            ..Default::default()
        };
        // 短月份自动落到最后一天。
        assert!(schedule_on(&monthly, NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()).is_some());
        assert!(schedule_on(&monthly, NaiveDate::from_ymd_opt(2026, 2, 27).unwrap()).is_none());
        assert!(schedule_on(&monthly, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()).is_some());
    }

    #[test]
    fn history_keeps_latest_thirty_entries() {
        let mut record = AutoScanRecord::default();
        for i in 0..HISTORY_LIMIT + 5 {
            append_history(&mut record, i as i64 * 200, "scheduled", "ok", 100, "完成");
        }
        assert_eq!(record.history.len(), HISTORY_LIMIT);
        assert_eq!(record.history[0].at, (HISTORY_LIMIT + 4) as i64 * 200);
        assert_eq!(record.history[0].result, "ok");
    }

    #[test]
    fn append_history_full_keeps_scope_and_counts() {
        let mut record = AutoScanRecord::default();
        append_history_full(
            &mut record,
            1000,
            "watch",
            "ok",
            1500,
            "",
            Some("D:\\Photos\\2024".into()),
            3,
            2,
            1,
            0,
        );
        let entry = &record.history[0];
        assert_eq!(entry.scope.as_deref(), Some("D:\\Photos\\2024"));
        assert_eq!((entry.added, entry.updated, entry.removed, entry.errors), (3, 2, 1, 0));
    }

    #[test]
    fn claim_watch_batch_takes_scope_once_and_falls_back_to_full() {
        let root = r"D:\Photos";
        let sub = "D:/Photos/2024";
        let mut record = AutoScanRecord {
            watch_pending: true,
            watch_scope: Some(sub.into()),
            incremental_streak: 3,
            ..Default::default()
        };
        let claim = claim_auto_batch(&mut record, root, JobOrigin::Watch, |p| p == sub).unwrap();
        assert_eq!(claim.scan_scope, sub);
        assert!(!claim.force_full);
        assert!(claim.had_pending);
        assert_eq!(claim.watch_scope.as_deref(), Some(sub));
        assert!(!record.watch_pending);
        assert_eq!(record.watch_scope, None);
        // 同一批已被领取，第二次拿不到，不能反复触发。
        assert!(claim_auto_batch(&mut record, root, JobOrigin::Watch, |_| true).is_none());

        // 待扫范围是整个根（None）→ 当前根全量校准。
        let mut full = AutoScanRecord {
            watch_pending: true,
            watch_scope: None,
            ..Default::default()
        };
        let claim = claim_auto_batch(&mut full, root, JobOrigin::Watch, |_| true).unwrap();
        assert_eq!(claim.scan_scope, root);
        assert!(claim.force_full);

        // 子范围目录已被删除 → 回退当前根全量。
        let mut gone = AutoScanRecord {
            watch_pending: true,
            watch_scope: Some(sub.into()),
            ..Default::default()
        };
        let claim = claim_auto_batch(&mut gone, root, JobOrigin::Watch, |_| false).unwrap();
        assert_eq!(claim.scan_scope, root);
        assert!(claim.force_full);

        // 连续增量达到阈值 → 强制当前根全量校准。
        let mut streak = AutoScanRecord {
            watch_pending: true,
            watch_scope: Some(sub.into()),
            incremental_streak: INCREMENTAL_BEFORE_FULL,
            ..Default::default()
        };
        let claim = claim_auto_batch(&mut streak, root, JobOrigin::Watch, |_| true).unwrap();
        assert_eq!(claim.scan_scope, root);
        assert!(claim.force_full);
    }

    #[test]
    fn non_watch_full_scan_claims_and_clears_backlog_pending() {
        let root = r"D:\Photos";
        let mut record = AutoScanRecord {
            watch_pending: true,
            watch_scope: Some("D:/Photos/2024".into()),
            ..Default::default()
        };
        let claim = claim_auto_batch(&mut record, root, JobOrigin::Interval, |_| true).unwrap();
        assert_eq!(claim.scan_scope, root);
        assert!(claim.force_full);
        assert!(claim.had_pending);
        assert_eq!(claim.watch_scope.as_deref(), Some("D:/Photos/2024"));
        assert!(!record.watch_pending);
        assert_eq!(record.watch_scope, None);
    }

    #[test]
    fn restoring_failed_enqueue_merges_with_new_pending_batch() {
        let root = r"D:\Photos";
        let claim = ClaimedBatch {
            scan_scope: "D:/Photos/2024".into(),
            force_full: false,
            had_pending: true,
            watch_scope: Some("D:/Photos/2024".into()),
        };
        // 入队失败期间又封存了新变化：恢复时取最近公共祖先。
        let mut record = AutoScanRecord {
            watch_pending: true,
            watch_scope: Some("D:/Photos/2024/sub".into()),
            ..Default::default()
        };
        restore_claimed_pending(&mut record, root, &claim);
        let canonical = crate::util::normalize_path_text("D:/Photos/2024");
        assert!(record.watch_pending);
        assert_eq!(record.watch_scope.as_deref(), Some(canonical.as_str()));

        // 没有新事件时原样恢复。
        let mut record = AutoScanRecord::default();
        restore_claimed_pending(&mut record, root, &claim);
        assert!(record.watch_pending);
        assert_eq!(record.watch_scope.as_deref(), Some(canonical.as_str()));
    }

    #[test]
    fn completed_scans_are_never_deduped_as_skipped_entries() {
        let mut record = AutoScanRecord::default();
        append_history_full(
            &mut record,
            1000,
            "watch",
            "ok",
            100,
            "",
            Some("D:/Photos/2024".into()),
            1,
            0,
            0,
            0,
        );
        append_history_full(
            &mut record,
            1030,
            "watch",
            "ok",
            80,
            "",
            Some("D:/Photos/2024/sub".into()),
            2,
            0,
            0,
            0,
        );
        assert_eq!(record.history.len(), 2, "真实完成的扫描记录不能被跳过限频吞掉");
        assert_eq!(record.history[0].scope.as_deref(), Some("D:/Photos/2024/sub"));
    }

    #[test]
    fn repeated_same_reason_does_not_flood_history() {
        let mut record = AutoScanRecord::default();
        append_history(&mut record, 1000, "policy", "skipped", 0, "禁止时段");
        append_history(&mut record, 1005, "policy", "skipped", 0, "禁止时段");
        append_history(&mut record, 1010, "policy", "skipped", 0, "禁止时段");
        assert_eq!(record.history.len(), 1);
        assert_eq!(record.history[0].at, 1000);
        // 原因变化或间隔超过 2 分钟仍要记一条。
        append_history(&mut record, 1020, "policy", "skipped", 0, "允许时段外");
        append_history(&mut record, 1200, "policy", "skipped", 0, "允许时段外");
        assert_eq!(record.history.len(), 3);
    }
}