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
const TICK_SECS: u64 = 30;
/// 磁盘连续繁忙时的推迟节奏（分钟）；8 次之后放弃本轮，等下一个正常到期点。
const DEFER_LADDER_MIN: [i64; 8] = [15, 20, 30, 45, 60, 60, 60, 60];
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
}

const HISTORY_LIMIT: usize = 30;

fn append_history(
    record: &mut AutoScanRecord,
    at: i64,
    trigger: &str,
    result: &str,
    ms: u64,
    note: &str,
) {
    record
        .history
        .insert(0, AutoScanHistoryEntry {
            at,
            trigger: trigger.to_string(),
            result: result.to_string(),
            ms,
            note: note.to_string(),
        });
    record.history.truncate(HISTORY_LIMIT);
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
    path: Option<&str>,
    origin: JobOrigin,
    cancelled: bool,
    elapsed_ms: u64,
) {
    if origin == JobOrigin::Manual {
        return;
    }
    let Some(path) = path else {
        return;
    };
    let key = scan_path_key_for_compare(path);
    let phase = state
        .scan
        .lock()
        .map(|s| s.phase.clone())
        .unwrap_or_default();
    let (result, error) = if cancelled {
        ("cancelled", String::new())
    } else if phase == "error" {
        (
            "error",
            state
                .scan
                .lock()
                .map(|s| s.message.clone())
                .unwrap_or_default(),
        )
    } else {
        ("ok", String::new())
    };

    let Ok(mut auto) = state.auto_scan.lock() else {
        return;
    };
    let entry = auto.records.entry(key).or_default();
    if entry.path.is_empty() {
        entry.path = path.to_string();
    }
    let now = crate::util::now_unix();
    entry.last_run_at = Some(now);
    entry.last_result = result.to_string();
    entry.last_error = error.clone();
    append_history(entry, now, origin.as_str(), result, elapsed_ms, &error);
    entry.last_ms = elapsed_ms;
    entry.last_trigger = origin.as_str().to_string();
    entry.defer_streak = 0;
    entry.defer_until = None;
    entry.watch_pending = false;
    entry.note.clear();
    if result == "ok" {
        entry.fail_streak = 0;
    } else if result == "error" {
        entry.fail_streak = entry.fail_streak.saturating_add(1);
    }
    if origin == JobOrigin::Daily && entry.daily_slot.is_empty() {
        entry.daily_slot = now_slot_label();
    }
    auto.save(&state.base);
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
            record.note = "未开启自动扫描".into();
            continue;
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
        "watch" => record.watch_pending = false,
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

/// 启动调度线程。测试环境不启动，避免后台线程干扰单元测试。
pub fn spawn(state: AppState) {
    std::thread::spawn(move || {
        let mut meter = crate::disk::DiskMeter::new();
        // 启动后稍等一会再第一次 tick，让服务先完成监听与自检。
        std::thread::sleep(Duration::from_secs(10));
        loop {
            tick(&state, &mut meter);
            std::thread::sleep(Duration::from_secs(TICK_SECS));
        }
    });
}

fn tick(state: &AppState, meter: &mut crate::disk::DiskMeter) {
    let cfg = match state.config.read() {
        Ok(cfg) => cfg.clone(),
        Err(_) => return,
    };
    let now = crate::util::now_unix();

    // 1. 采样磁盘占用；PDH 不可用时降级为“不门控”，并在界面标注。
    let sample = meter.sample();
    let busy = sample.percent >= f64::from(cfg.scan_disk_threshold);
    if let Ok(mut auto) = state.auto_scan.lock() {
        auto.disk_percent = sample.percent;
        auto.disk_available = sample.available;
        auto.disk_busy = busy;
        auto.disk_note = sample.note.clone();
        auto.last_tick_at = Some(now);
        // 2. 刷新每个根的“下次尝试”，保证设置页能解释为什么还没扫。
        refresh_next_try(&cfg, &mut *auto);
    }

    // 3. 监听器对齐 + 把“静默足够久”的变化转成待扫描标记。
    crate::watch::reconcile(state, &cfg);
    crate::watch::collect_pending(state);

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

    // 5. 磁盘门控：繁忙则按阶梯推迟，连续 8 次后放弃本轮。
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

    // 6. 入队。enqueue 自己会做 scope 去重、起 worker。
    let origin = match trigger.as_str() {
        "scheduled" => JobOrigin::Daily,
        "watch" => JobOrigin::Watch,
        _ => JobOrigin::Interval,
    };
    let started = scan::enqueue_scan(state, Some(option.path.clone()), origin);
    if started && origin == JobOrigin::Watch {
        // 这次扫描已经把当前变化纳入，清掉监听里的脏标记，
        // 避免扫描过程中积累的事件被误当成“又变了”。
        crate::watch::clear_dirty(state, &option.path);
    }
    if let Ok(mut auto) = state.auto_scan.lock() {
        if let Some(record) = auto.records.get_mut(&key) {
            if started {
                record.note = format!("已加入队列（{}触发）", origin.label());
                record.defer_streak = 0;
                record.defer_until = None;
                if !slot_label.is_empty() {
                    record.daily_slot = slot_label.clone();
                }
                if origin == JobOrigin::Watch {
                    record.watch_pending = false;
                }
            } else {
                record.note = "无法加入队列（上一轮还在收尾）".into();
                advance_after_skip(record, &trigger, now, &slot_label);
            }
        }
        auto.save(&state.base);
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
            append_history(&mut record, i as i64, "scheduled", "ok", 100, "完成");
        }
        assert_eq!(record.history.len(), HISTORY_LIMIT);
        assert_eq!(record.history[0].at, (HISTORY_LIMIT + 4) as i64);
        assert_eq!(record.history[0].result, "ok");
    }
}