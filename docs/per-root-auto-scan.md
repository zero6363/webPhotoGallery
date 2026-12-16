# 扫描目录级自动扫描：方案 v4

> 依据 `gallery-server 1.1.24` 现有结构（`scan.rs` / `state.rs` / `api.rs` / `config.rs`）。
> **v4 变更**：时段策略确定为**全局一份**；**手动扫描完全豁免**（既不受磁盘门控、也不受时段限制），由它承担"长期繁忙时仍能扫"的兜底角色，因此不再需要每日保底。

---

## 一、已定决策

| 项 | 结论 |
| --- | --- |
| 停止语义 | "停止扫描"只终止当前这一轮，队列保留；另有"全部停止"= 终止 + 清队列 |
| 队列管理 | 支持"清空队列"与单项移除 |
| 时段控制 | **全局唯一**白名单（允许）+ 黑名单（禁止），黑名单优先，不支持逐目录覆盖 |
| 磁盘门控 | `% Disk Time` 阈值 **70%**，繁忙时递增推迟，**不做每日保底** |
| 手动扫描 | **完全豁免**：不受磁盘门控、不受时段限制，随时可跑（仍受单 worker 串行约束） |
| 收藏 / 分组 | 不纳入自动扫描 |

---

## 二、需要改动的位置

| 文件 | 现状 | 改动 |
| --- | --- | --- |
| `scan.rs:22` `start_scan` | 入队 `Option<String>`，按 scope 去重 | 入队 `ScanJob{id, path, origin, requested_at}` |
| `scan.rs:87` `cancel_scan` | 全局取消 + 清空队列 | 拆为 `cancel_current` / `clear_queue` / `cancel_all` |
| `scan.rs:424` worker | 三处 `queue.clear()`（99 / 467 / 553） | 仅 `cancel_all` 清队列；其余 `continue` 跑下一项 |
| `state.rs:228` | `scan_queue: VecDeque<Option<String>>` | `VecDeque<ScanJob>` |
| `state.rs:85` | `ScanStatus.queue: Vec<String>` | `Vec<QueueItem{id,label,origin,requested_at}>` |
| `api.rs:4074` | 任一 root 不存在即 400 | 逐条校验、允许保存、返回 invalid 列表 |
| `config.rs:352` | `scan_path_key` 只 trim | 增加 `clean_path`（去零宽字符） |
| `Cargo.toml` | 无 `notify`、无磁盘计数器 | 加 `notify` / `notify-debouncer-full`；磁盘用 PDH |

---

## 三、队列模型与三种控制

```rust
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub enum JobOrigin { Manual, Interval, Daily, Watch }

pub struct ScanJob { pub id: u64, pub path: Option<String>, pub origin: JobOrigin, pub requested_at: i64 }
```

去重规则不变：同 scope 已在运行或排队时不再入队。

```rust
pub fn cancel_current(&AppState) -> bool   // 只停当前，队列保留
pub fn clear_queue(&AppState) -> usize     // 只清排队，返回清掉数量
pub fn cancel_all(&AppState) -> bool       // 当前 + 队列
```

worker 两处关键改动：

```rust
// ① 任务开始前发现取消标志：跳过这一个，不清队列
if state.scan_cancel_requested.swap(false, Ordering::AcqRel) {
    state.set_scan_status(|s| s.phase = "cancelled".into());
    continue;                    // 原来是 queue.clear() + break
}

// ② 本轮被取消：复位标志、保留队列、继续下一项
if outcome == ScanOutcome::Cancelled {
    state.scan_cancel_requested.store(false, Ordering::Release);
    state.set_scan_status(|s| { s.running = false; s.phase = "cancelled".into(); });
    continue;                    // 原来是 queue.clear() + break
}
```

`start_scan` 开头会拒绝"取消标志还在"的情况，所以每轮结束必须复位——这一点现有 555 行已经做了，改造时不能丢，否则停止一次之后再也起不来。

接口：

```text
GET    /api/scan/status        → queue: [{id,label,origin,requested_at}]
POST   /api/scan/cancel        → 只停当前（前端文案改为"停止当前"）
POST   /api/scan/cancel_all    → 停当前 + 清队列
POST   /api/scan/queue/clear   → 清空排队
DELETE /api/scan/queue/:id     → 移除单项（删不到就返回 ok，不报错）
```

---

## 四、调度器

30 秒一跳的 `std::thread`，只遍历 `scan_roots`（收藏、分组永不入队）。

```text
loop:
  sleep 30s
  if 有任务在跑或排队 → continue          // 不叠加，不补跑
  if 不在允许时段   → continue
  if 磁盘繁忙       → continue（按推迟计划重试）
  for root in due_roots(): start_scan(root, origin)
```

到期判定：`Interval` 看 `now - last_run_at >= 间隔`；`Daily` 看今天某个 `HH:MM` 已过且 `last_run_at` 早于该时刻；`Watch` 不参与轮询。多根同时到期按 `hash(path) % 60` 打散秒数。

运行态写 `auto_scan_state.json`：

```json
{"roots":{"s:/新建文件夹/p":{"last_run_at":1765000000,"last_result":"ok",
 "last_error":null,"last_ms":41230,"last_trigger":"interval",
 "fail_streak":0,"defer_streak":0,"next_try_at":1765003600}}}
```

不持久化会导致重启后所有根都"到期"，等于开机全盘扫。连续失败 3 次则间隔翻倍（上限 24 小时），成功一次复位。

---

## 五、时段与磁盘门控

### 5.1 时段

```rust
pub struct ScanTimePolicy { pub enabled: bool, pub allow: Vec<String>, pub deny: Vec<String> }
```

```text
allowed(t) = (allow 为空 || 落在 allow 内) && !落在 deny 内
```

- **全局唯一策略**：所有扫描根共用一份窗口，不做逐目录覆盖（设置页只出现一处，不在每个目录行里重复配置）；
- **黑名单优先**；区间左闭右开，`07:00` 不算在 `01:00-07:00` 内；
- 支持跨天：`22:00-06:00` 拆成 `[22:00,24:00)` 与 `[00:00,06:00)`；
- 各最多 4 段，UI 步进 30 分钟；默认 `enabled=false`，升级后行为不变；
- 时段按**本机时区**解释（存 `HH:MM`，不存 UTC）。

到期但不在窗口内：标记 `deferred`，`next_try = 下一个窗口起点 + 30~120s` 抖动；24 小时内没有窗口则跳过本轮并写明"无可执行时段"；窗口内只跑一次，不补跑。

### 5.2 磁盘门控（v3 重点）

**采样**：PDH `\PhysicalDisk(_Total)\% Disk Time`，30 秒一次。用 `_Total` 而非单卷，是因为"卷→物理盘"映射在存储池/动态磁盘上不可靠；代价是相邻盘忙也会被计入，属保守策略，可接受。

**判定**：`busy >= 70%` 连续 3 次（90 秒）才算忙，避免瞬时峰值误判。

**推迟节奏**（比 v2 明显放长）：

| 第 N 次推迟 | 下次重试间隔 | 累计等待 |
| --- | --- | --- |
| 1 | 15 分钟 | 15 min |
| 2 | 20 分钟 | 35 min |
| 3 | 30 分钟 | 65 min |
| 4 | 45 分钟 | 110 min |
| 5 | 60 分钟 | 170 min |
| 6~8 | 60 分钟 | 约 5 小时 |
| >8 | **跳过本轮**，等下一个到期点 | — |

- 上限 8 次（约 5 小时）。到上限不是"强制扫"，而是**放弃本轮**，回到正常的间隔/定时节奏，下一个到期点重新判定；
- 一旦采样连续 2 次低于阈值 → 立即执行待办，不必等满当前间隔；
- 推迟计数在成功执行后清零。

**三条硬约束**：

1. 门控只作用于"启动新任务"，**绝不管运行中的任务**——否则扫描自己把盘打满，会被自己判定为忙。
2. **手动扫描完全豁免**：不受磁盘门控，也不受时段窗口限制，用户点了就入队（只受"单 worker 串行 + 去重"约束）。
3. PDH 初始化失败要降级为"不门控"，状态里标"磁盘监测不可用"，不能因此完全不扫。

### 5.3 长期繁忙时的兜底：手动通道，而非定时保底

v4 的取舍是：**不做任何强制补扫**。自动任务被磁盘门控挡住就按递增节奏推迟，到 8 次上限放弃本轮，等下一个到期点。

兜底路径是**手动扫描**——它既不看时段、也不看磁盘负载，任何时刻点"立即扫描"都会直接入队。这条通道足以覆盖"今天必须扫一次"的需求，而且决定权在用户手里，不会出现"半夜没人也强行拉满磁盘"的情况。

配套只做可见性，不做自动动作：

- `defer_streak >= 4` 时，设置页该行出现黄条："磁盘持续繁忙，自动扫描已推迟 4 次（最后成功：昨天 03:00）"，旁边给一个"立即扫描一次"按钮（走手动通道）；
- 状态接口返回 `defer_streak`、`last_success_at`、`next_try_at`，前端可直接算"已经多久没扫"；
- 连续 7 天未成功扫描的根，在扫描面板顶部汇总一条提示，提示里同样带手动入口。

### 5.4 组合效果

| 配置 | 实际行为 |
| --- | --- |
| 间隔 1 小时 + 白名单 01:00–07:00 | 夜窗内每小时一次，窗口外到期顺延 |
| 间隔 30 分钟 + 黑名单 09:00–18:00 | 工作时段不扫，晚间每 30 分钟一次 |
| 间隔 1 小时 + 阈值 70% | 拷贝大文件时按 15→20→30→45→60 分钟递增推迟，空闲即补上，累计 5 小时仍未空闲则放弃本轮 |

---

## 六、文件监听

`notify` + `notify-debouncer-full`，每根一个 watcher，去抖 15 秒；事件过滤后置 dirty，若该根正在扫描只记 pending，扫描结束 30 秒补一次。排除 `cache/`、`trash/`、`收藏/`、`分组/`，并加测试锁住"缓存目录位于扫描根内部"的组合。网络盘/UNC 默认不监听；单根文件数 > 5 万自动降级为定时；watcher 溢出直接触发一次扫描；根消失则每 5 分钟尝试重建。

---

## 七、改动清单

| 文件 | 改动 | 风险 |
| --- | --- | --- |
| `config.rs` | `AutoScanRule`、`ScanTimePolicy`、`clean_path` | 低（字段带 default） |
| `state.rs` | 队列类型、`ScanStatus.queue` 类型、`auto_scan_state` | 中 |
| `scan.rs` | 三个取消函数、worker 两处 `continue`、入队带 origin | **中高**（并发敏感，必须有测试） |
| 新增 `schedule.rs` | 调度线程、到期计算、时段判定、推迟节奏、PDH 采样 | 中 |
| 新增 `watch.rs` | watcher 生命周期、去抖、降级 | 中 |
| `api.rs` | 保存允许无效路径；4 个队列接口；status 序列化 | 中 |
| `web/` | 设置页自动扫描区、扫描面板按钮与队列列表、类型定义 | 低但量大 |

---

## 八、存在的问题

### A 级（必须解决）

- **A1 保存全量校验**：`api.rs:4082` 任一目录不可用即整份失败。移动盘一拔，设置页就锁死——这是你刚踩的那次。改为逐条报告、允许保存，可用性放在扫描时判断。
- **A2 路径不可见字符**：`scan_path_key` 只 trim，不清 `U+200B/U+200E/U+FEFF/U+00A0`。地址栏复制会带入，表现为"资源管理器能进、程序说不存在"，还会让 `scan_roots` 与 `scan_root_options` 匹配不上。
- **A3 监听自触发**：缓存目录在扫描根内时，缩略图写入 → 文件事件 → 再扫，死循环。
- **A4 队列堆积**：单 worker + 多根定时，一次 40 分钟的全量扫会让 6 个根的小时间隔排不上。必须"已在队列则跳过、不补跑、连续错过则翻倍间隔"。
- **A5 离线根的数据安全**：`scan_worker` 会过滤 `!is_dir()` 的根（看起来安全），但要写测试确认 `purge_scope_changes` 按"本次扫描的根"而不是"全部配置根"计算，否则盘一离线就清空整根记录。

### B 级（取舍）

- **B1 `_Total` 的误判**：相邻盘忙、SSD 队列深度都会让 `% Disk Time` 偏高。70% + 连续 3 次是折中；用户可调到 90% 或直接关掉。
- **B2 无保底是设计选择，不是缺口**：自动任务可能整天被推迟，但手动扫描随时可用且完全豁免，所以"某个根一整天没扫"只在用户不介入时发生。要注意的是 UI 必须把"为什么没扫"说清楚（推迟次数、上次成功时间、下次尝试时间），否则用户会误判成功能失效。
- **B3 时段写错**：白名单写成已过去的窄窗口，等于关闭自动扫描。保存时校验"至少存在一段有效窗口"，并显示下一次可执行时间。
- **B4 取消语义变更的兼容**：老前端把 `cancel` 当"全停"，新语义是"只停当前"。需要版本判断或保留 `?all=1` 参数。
- **B5 队列单项移除的竞态**：删的正好是 worker 刚 `pop_front` 的项，用 `id` 判等，删不到返回成功即可。
- **B6 休眠唤醒**：窗口内且到期则立即执行；已错过窗口只补最近一次。
- **B7 时间基准**：全用 `chrono::Local`；跨时区出差会导致窗口错位，文档写明"按本机时区解释"。

### C 级

- 每个根最近 10 次执行历史（时间、触发源、耗时、结果）；
- 可选 IO 节流（每 N 个文件 sleep 几毫秒），比门控平滑但拉长总时长；
- 托盘通知"自动扫描完成/失败"；
- 收藏/分组纳入（需先解决它们不在 `scan_roots` 的模型问题，本版不做）。

---

## 九、实施顺序

| 阶段 | 内容 | 验收 |
| --- | --- | --- |
| P0 | `clean_path` + 保存改为逐条校验、允许保存 | 盘离线仍能保存；带零宽字符的路径能存能扫 |
| P1 | 队列模型 + 三种取消 + 清空/单项移除 + 接口前端 | 停止只停当前、队列保留；全部停止一次清干净；无死锁 |
| P2 | 调度器（间隔/定时）+ 状态持久化 + 失败退避 | 30 分钟间隔稳定触发；重启不立即全扫；队列不堆积 |
| P3 | 全局时段（白/黑名单）+ 磁盘门控（70%、15→60 分钟递增、8 次封顶） | 黑名单内自动任务不启动；繁忙时按节奏推迟、空闲立即补；到上限放弃本轮并标注；**手动扫描在任意时段、任意负载下都能立即入队** |
| P4 | 文件监听（本地盘、排除、降级） | 新增图片 15 秒内入库；扫描期间不自触发 |
| P5 | 设置页整合 + 状态与推迟提示 + 执行历史 | 能看出"上次/下次/为什么没扫/推迟了几次" |

P0 与 P1 可独立发版：前者修坑，后者是纯行为改造。

---

## 十、决策已闭环：动手前先确认这五条

1. **保存不再因目录离线而失败**（P0，独立可发）——先修这个，否则后面所有自动扫描的配置都会被离线盘卡住。
2. **队列改造先行**（P1）：`ScanJob` 带 origin，三种取消语义落地，否则调度器加入队时分不清手动与自动。
3. **调度器不碰收藏/分组**：只遍历 `scan_roots`，代码里用类型或断言挡住"auto 传入 None"（全量）的可能。
4. **门控与时段都只拦自动任务**：`start_scan(.., Manual)` 走一条独立的、跳过所有检查的分支。
5. **写两条回归测试**：① 不可访问的根不产生任何删除；② 扫描期间写缓存目录不会触发新扫描。

按 P0 → P1 → P2 → P3 → P4 推进，每阶段独立可测；P0/P1 完成即可发一个修坑版本，不必等自动扫描全部做完。

---

## 十一、实施记录（1.1.25）

按 P0 → P5 全部落地，代码位置与验收结果如下。

| 阶段 | 落在哪里 | 关键点 |
| --- | --- | --- |
| P0 路径清洗 | `config.rs::clean_path` / `scan_path_key` / `scan_path_key_for_compare`；`api.rs` 保存设置 | 去掉零宽字符与尾随分隔符；目录不可访问只记 `invalid_roots`，不再整份保存失败；前端逐条标“当前不可访问” |
| P1 队列语义 | `state.rs::{JobOrigin, ScanJob, QueueItem}`；`scan.rs::{enqueue_scan, cancel_current, clear_queue, cancel_all, remove_queued}` | 队列带 id、来源、代次；取出任务时校验代次，防止刚弹出的旧任务在清空后又跑；停止当前不再吞掉后面的任务 |
| P2 调度器 | `auto_scan.rs` | 30 秒 tick；有任务就跳过、不补跑；只遍历 `scan_root_options`（与 `scan_roots` 对齐，不碰收藏/分组）；每根 `next_try_at / fail_streak / defer_streak / note` 持久化到 `auto_scan_state.json` |
| P3 时段与磁盘 | `auto_scan.rs::{policy_verdict, invalid_windows}`；`disk.rs::DiskMeter`（PDH `\PhysicalDisk(_Total)\% Disk Time`） | 全局一份策略，黑名单优先、支持跨天；阈值 70%，推迟阶梯 15/20/30/45/60 分钟（后 3 次保持 60），连续 8 次推迟后第 9 次放弃本轮；PDH 不可用降级为不门控并标注 |
| P4 监听 | `watch.rs`（`notify` + 自建 15 秒静默窗口） | 每根一个 watcher；排除 cache/trash/收藏/分组；网络盘与超大目录（>5 万项或统计超 3 秒）降级为间隔/定时 |
| P5 前端 | `SettingsPanel.vue`、`ScanModal.vue`、`useScan.ts` | 每个目录独立设置间隔（分钟/天）/定时（每天/每周/每月）/变化监听；全局时段与阈值卡片；队列项可单条取消，三个按钮“停止当前 / 清空队列 / 全部停止” |

定时规则统一为 `AutoScanRule.schedules`（`kind` = daily / weekly / monthly，`day` 为星期几或几号，`time` 为 HH:MM），并新增 `interval_days`；旧版 `daily_times` 在配置读取和设置保存时迁移到 `schedules`，短月份按当月最后一天处理。

设置页提供「扫描历史」按钮查询每个目录最近 30 次自动扫描（时间、触发源、结果、耗时、原因）；允许/禁止时段改为可增删的多段时间选择器（最多 8 段，仍存为 `HH:MM-HH:MM`，支持跨天）。

实施中修正的两个语义坑：

1. **定时错过不补跑**：定时时刻只在其后 1 小时内有效，超过就等下一次，避免晚上十点补跑凌晨三点的任务。
2. **目录掉线不刷屏**：不可访问的根直接记一条 `skipped` 并推进到期基准，不会每 30 秒重试一次。

验证：`cargo test --lib` 全绿（50 passed、2 ignored；新增 15 个用例：路径清洗与根匹配 4、时段窗口 6、队列取消语义 3、监听排除 2）；真实进程冒烟覆盖“离线路径保存 + 零宽字符 + 变化触发扫描 + 禁止时段拦截”。

## 十二、阶梯调度与监听退避（2026-12-15）

### 12.1 为什么要改

固定 `TICK_SECS = 30` 意味着一天 2880 次唤醒，而绝大多数时候下一次自动任务在几小时之后。逐行核对过 `tick()` 的实际开销，结论要分两半说：

| 每 30 秒做的事 | 真实成本 |
| --- | --- |
| 克隆 config、遍历目录重算 `next_try_at` | 纯内存，微秒级 |
| `watch::reconcile`（已注册的根） | 查一次 map，零 IO |
| **`registry.errors` 里的根** | **每 30 秒 `is_dir()` + 目录项计数** |
| 磁盘采样 | 只在真启动前采一次（12.4 已改） |
| 写盘 | 不写，`refresh_next_try` 只改内存 |
| 目录存在性 | 只在有到期候选时检查 |

所以降频省的是**唤醒次数**（电池、NAS 休眠、服务真的静下来），CPU 本来就不是瓶颈；真正被浪费的是**失败目录的重试**——网络盘断线时每 30 秒敲一次远端。

### 12.2 tick 档位

按「所有已开启目录里最近一个 `next_try_at`」到当前的距离选间隔（`auto_scan::tick_interval_secs`）：

| 距离下次任务 | tick | 启动误差 |
| --- | --- | --- |
| ≤ 1 分钟 | 5 秒 | < 5 秒 |
| ≤ 10 分钟 | 30 秒 | < 30 秒 |
| ≤ 1 小时 | 2 分钟 | < 2 分钟 |
| ≤ 6 小时 | 10 分钟 | < 10 分钟 |
| ≤ 24 小时 | 15 分钟 | < 15 分钟 |
| > 24 小时 / 无到期点 | 30 分钟 | < 30 分钟 |

保留 5 秒档是因为 `interval_minutes` 最小可配 1 分钟；最慢只到 30 分钟，保证系统时间被改或长时间休眠恢复后半小时内自愈。档位由 `next_try_at` 单点决定，`defer_until` 已经被 `refresh_next_try` 折进它，不重复计算。

### 12.3 唤醒：不能只靠睡

降频后如果只 sleep，用户保存设置最坏要等 30 分钟才生效。`AutoWake`（`Mutex<u64>` + `Condvar`）替代 `sleep`：

- `refresh_after_config_change()` 末尾 `auto_wake.notify()` + `watch_wake.notify()`；
- 计数器而非 bool，连续两次 notify 不会被合并；
- 调度器醒来后重算档位，`AutoScanState` 暴露 `tick_interval_secs / next_wake_at / tick_count`，设置页直接显示「调度器每 N 醒一次，下次 HH:MM 醒来」。

### 12.4 监听与 tick 解耦

`reconcile` 与 `collect_pending` 从 `tick()` 移到 `watch::spawn_reconciler`：默认 60 秒一轮，但等待时长是算出来的——有未静默完的事件时睡到「最后一个事件 + 15 秒」，文件事件会 `notify` 打断等待（同一秒只唤醒一次，避免拷贝大目录时刷爆）。

失败退避：`Registry` 新增 `retry_at / fail_streak`，建监听失败按 30s → 2m → 5m → 15m → 30m 递增，成功或恢复后清零；网络盘从 `errors` 改记为 `skipped`（永久降级，不再重连），`snapshot()` 多返回 `retry_in`，设置页显示「N 秒后重试」。

### 12.5 实测

隔离 base（`C:\Temp\sstest`）+ 真实线程，`/api/settings` 改配置、`/api/auto-scan/state` 读结果：

| 用例 | 结果 |
| --- | --- |
| 只有每日 03:00（约 5 小时后） | `tick_interval_secs = 600`，45 秒内 `tick_count` 不变 |
| 改成 5 分钟间隔后保存 | 0.03 秒内重排到 30 秒档，并顺带跑一次 tick |
| 改成 1 分钟间隔 | 0.29 秒内落到 5 秒档 |
| 全部关闭 | 0.0 秒内回到 1800 秒档，所有 `next_try_at` 为空 |
| 不存在目录 + 文件监听 | 保存即对齐监听；首次退避 30 秒，第二次升到 120 秒 |
| 文件变化 → 扫描 | 放文件后 15 秒静默 → 收下 → 叫醒调度器 → `origin = watch` 扫描完成 |

`cargo test`：57 passed / 0 failed（新增 3 个：档位单调性与边界、notify 打断等待、超时返回）。

### 12.6 代价与边界

- 文件变化响应的下限仍是 15 秒静默窗口，空闲时监听循环 60 秒一轮；两者叠加最坏约 75 秒，实际大多在 20 秒内。
- tick 变慢不影响手动扫描、批量操作，它们直接入队，不经过调度器。
- 一天唤醒次数：只有日定时约 96 次，日定时 + 40 分钟间隔约 720 次（原 2880 次）。
