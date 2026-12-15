# 相屿后端接口性能审计（v1.1.8 · 2026-12-12 复核版）

- 代码基线：当前工作区（HEAD `4339d86` release 1.1.8 + 未提交的性能改动，`git diff` 约 +1379/−348），`server/`（`Cargo.toml` version 1.1.8），`api.rs` 4086 行、`db.rs` 2146 行、`scan.rs` 1640 行，合计约 1.5 万行 Rust。
- 审计范围：`api.rs` 中注册的全部 53 个路由入口（3 个公开 + 50 个受保护），以及它们依赖的 `db.rs`、`state.rs`、`scan.rs`、`thumbs.rs`、`archive_cache.rs`、`auth.rs`、`update.rs`、`migrate.rs`、`zip_read.rs`。
- 方法：逐路由读代码 → 用 `EXPLAIN QUERY PLAN` 验证查询形态 → 在 12.5 万媒体 / 3000 压缩包 / 2 万条目的合成库上实测。
- 约束：本报告只做审计与方案，不含代码改动；后续实施见下方“实施进展”与 `docs/backend-performance-optimization-2026-12-12.md`。
- 说明：仓库里 `docs/backend-api-performance-audit-2026-12-12.md` 是同日更早的一版；其中多条结论已被当前代码修复（见 0.3），本报告以当前代码为准，不重复已修项。
- 实施进展：第一轮已完成 A2、B1、B2、B4、B6、C4、C7、C8、C9、C14、D1、D3、C15 及 B5 的默认线程部分；第二轮（低配）把扫描线程默认恢复为 1、范围清理批量化、扫描清理分页化，并把 summary/months/entries/cache-status 搬入 blocking 池。第三轮把 B5（扫描与缩略图解耦，默认懒生成）落地，并把主图库收藏筛选的总数改为反向 join + 缓存（12.5 万库 112 ms → 8 ms）；B7/B8 经实测收益不足，暂不引入新表/新列。记录见 `docs/backend-performance-optimization-2026-12-12.md`；A1（压缩包网格原图）按要求暂不改。

---

## 0. 结论摘要

### 0.1 五条最重要的结论

1. **压缩包书架和包内网格把“原图”当缩略图用。** `ArchiveCard.vue` 的 `<img src>` 指向 `/api/archives/{id}/entries/{idx}/file`，服务端 `serve_archive_entry` 直接返回缓存/解压后的原始字节，不做缩放（`api.rs:2090`、`2137`）。一页 40–60 张 12MP 扫描件（按每张 1–8 MB 估算）就是 40–480 MB 流量和 40–60 次全尺寸解码，这是压缩包浏览“越翻越卡、硬盘狂读”的首要原因。
2. **收藏页首屏的精确总数是当前最贵的单条 SQL。** `source=favorite` 的去重条件是一个逐行相关子查询（`api.rs:819`），`COUNT(*)` 会把它对全部收藏行执行一遍。实测 3 万条收藏、3000 个重复组：**174 ms**；同一份数据的 `favorite_count()` 只要 **4.3 ms**。列表本身首屏 3.9 ms，第 10 页 39 ms。
3. **压缩包阅读页默认排序无法走索引。** `ORDER BY CASE WHEN mtime > 0 THEN mtime END DESC, name, idx`（`db.rs:1744`）是表达式排序。2 万条目实测 **11.5 ms/页**，改成纯 `mtime DESC` 对照只要 **0.25 ms**，差 46 倍，且每翻一页都要重排一次。
4. **`ZipFile::entry()` 是线性查找，解压整体是 O(n²)。** `zip_read.rs:69` 用 `iter().find()`；`extract_archive` 对每个条目先 `zip.entry()`、再 `extract_entry_to_file()`（内部又查一次），2 万条目约 4 亿次比较，10 万条目会到分钟级。
5. **保存设置可能同步清理整个图库。** `put_settings` 直接在 async handler 里调用 `purge_scope_changes`（`api.rs:3595`、`scan.rs:182`）：全量路径入内存 → 逐条 `DELETE`（每条一个事务）→ 每条再 `read_dir` 6 次删缩略图。改一次扫描范围，万级文件就是几十秒到分钟级，并且占着一个 tokio worker。

### 0.2 优先级总表

| 级别 | 问题 | 关键位置 | 预期收益（估算） | 影响范围 | 主要风险 |
|---|---|---|---|---|---|
| **P0** | 压缩包网格加载原图 | `api.rs:2137` / `serve_archive_entry:2090`；`ArchiveCard.vue:52` | 单页字节数 ↓10–50×，解码 ↓5–20× | 压缩包书架、包内网格 | 首次生成缩略图有 CPU 成本；缓存目录增长 |
| **P0** | 收藏首屏 COUNT 带逐行去重子查询 | `api.rs:819`、`1042` | 174 ms → ~4 ms（复用 `favorite_count`） | 收藏页首屏/刷新/排序 | 仅在无筛选条件下可复用，需回退分支 |
| **P1** | 压缩包条目 mtime 排序走表达式 | `db.rs:1744` | 11.5 ms → 0.25 ms/页（约 40×） | 压缩包阅读页每一页 | 需新增排序列/表达式索引并回填 |
| **P1** | ZIP 条目线性查找、解压 O(n²) | `zip_read.rs:69`、`archive_cache.rs:369` | 大包解压 10–100× | 首次打开/预解压/单条兜底读 | 索引是否稠密需兼容处理 |
| **P1** | 保存设置同步全库清理 | `api.rs:3595`、`scan.rs:182` | 分钟级 → 亚秒级返回 | 设置页保存 | 后台清理需要进度与一致性设计 |
| **P1** | 一批只读方法走写连接 | `db.rs:1161/1301/2001/1108/...` | 扫描多线程不再自我串行 | 扫描、收藏、删除、压缩包 | 读己之写语义需逐处确认 |
| **P1** | 扫描默认单线程 + 首扫全量缩略图 | `config.rs:139`、`scan.rs:668` | SSD 上 2–4×；改成懒生成可近 10× | 全库扫描 | HDD 随机读、CPU 饱和 |
| **P1** | 缩略图并发闸门固定 2 | `state.rs:264` | 冷首屏 2–3× | 所有网格首屏 | 机械盘/低配机负载升高 |
| **P2** | 收藏 `view=favorite` 逐行 EXISTS | `api.rs:832`、`1055` | 大库首屏/计数 5–20× | 图库“收藏”筛选 | 需要维护 favorite 标志位 |
| **P2** | 同步 SQLite/文件 IO 跑在 async worker | `summary/months/archive_*` 等 | 降低尾延迟与 worker 饿死 | 全局 | 需逐个搬进 `spawn_blocking` |
| **P2** | 扫描清理全量入内存、逐条删 | `scan.rs:1248`、`db.rs:971` | 内存 ↓100 MB+，清理 5–10× | 大库扫描收尾 | 长事务/分批一致性 |
| **P2** | 读池固定 3、获取无超时、失败即 panic | `db.rs:363/47/62` | 并发吞吐与稳定性 | 所有读请求 | 连接数/内存权衡 |
| **P2** | GET 请求里写库 | `api.rs:1676/2063`、`1917` | 去掉读路径上的写锁 | 书架、封面、详情 | 标记短暂不准 |
| **P2** | 单槽缓存互相覆盖 | `state.rs:226/228` | 时间线/目录树命中率 2–5× | 切换视图/目录 | 内存与失效复杂度 |
| **P2** | 设置保存里跑 `ffmpeg -version` 子进程 | `api.rs:3585` | 去掉偶发数百 ms 卡顿 | 设置页 | 无 |
| **P3** | `months` 逐行 `datetime()` 分组 | `api.rs:1450` | 146 ms → ~15 ms | 仅外部调用（前端未用） | 无 |
| **P3** | `recent` 全表扫 + 临时排序 | `db.rs:1985` | 1.3 ms → O(1) | 书架“最近打开” | 需改查询/加序号 |
| **P3** | 静态资源每次 `into_owned()` 拷贝 | `api.rs:480` | 省一次 100–500 KB memcpy | 首屏 JS/CSS | 无 |
| **P3** | 鉴权每请求 2×SHA256 + Config 克隆 + Set-Cookie | `api.rs:537/558` | 每请求省约 10 µs（估算） | 所有请求 | 需处理密码变更失效 |

### 0.3 与旧审计文档的差异（避免重复劳动）

以下旧结论**已被当前代码修复，不应再作为问题**：

| 旧结论 | 当前实现 |
|---|---|
| “所有读请求共用一个只读连接” | 已改为 3 连接只读池 + Condvar 复用（`db.rs:15`、`363`） |
| “压缩包列表每卡 3 次查询（N+1）” | 已改为 `archive_card_extras` 三条批量 SQL（`db.rs:1600`） |
| “目录树 folder 条件 `OR LIKE` 退化为全表扫” | 已改为 `folder >= ? AND folder < ?` 范围 + 等值/LIKE 残差（`api.rs:785`）；12.5 万库实测 1.45 ms |
| “`counts()` 没有 `missing=0`” | 已加（`db.rs:2028`） |
| “`/api/cache` 10 次 `get_meta` 走写连接” | 已改为 `get_meta_many` + 读池（`db.rs:717`） |
| “时间线逐行 `datetime()`” | 已改为写入时维护 `local_day/local_hour` + 覆盖索引（`db.rs:399`） |
| “`archive_detail` 返回全部 entries” | 已改为空数组 + `/entries` 分页（`api.rs:1966`） |
| “`/entries` 每页都 COUNT” | 已支持 `count=0`，前端仅首页 `count=1` |

仍然成立的旧结论只有三条：`months` 的表达式分组、`recent` 的排序无可用索引、扫描/清理把全量路径装内存。本报告会把它们放进新的优先级体系。

---

## 1. 全局架构与请求生命周期

### 1.1 一条请求经过什么

```
TCP → axum::serve
   → CompressionLayer（JSON/CSS/JS 压缩；图片按谓词跳过）
   → /api/* 命中 protected Router
       → require_auth（api.rs:532）
           ├─ state.config()：RwLock<Config> 克隆（含约 8 个 String + 2 个 Vec）
           ├─ auth::is_authed → auth_key → sha256(secret + password) + HMAC 校验
           └─ 通过后再 with_refreshed_cookie：再算一次 auth_key、再签一次 HMAC、写 Set-Cookie
       → handler
           ├─ 直接调用：Db::read()（可能阻塞在连接池 Condvar）/ Db 写锁 / fs
           └─ 或 spawn_blocking（photos/tree/timeline/fs/zip/缓存统计）
   → 未命中 → ServeDir（磁盘前端）或 rust-embed（内嵌前端）
```

### 1.2 并发模型

| 资源 | 实现 | 容量/约束 | 备注 |
|---|---|---|---|
| async worker | tokio 默认（= CPU 核数） | 少量 | 一旦在里面做同步 IO，worker 会被占住 |
| blocking 池 | tokio 默认（最大 512 线程） | 较多 | 适合 SQL/文件/解码 |
| 写连接 | `Mutex<Connection>`（`db.rs:107`） | **1** | 所有写 + 部分“只读”方法共用 |
| 读连接池 | `ReadPool`（`db.rs:15`） | **3** | 无获取超时；打开失败直接 panic |
| VACUUM 闸门 | `RwLock<()>`（`db.rs:111`） | 读写互斥 | 优化期间所有读挂起 |
| 缩略图闸门 | `Semaphore::new(2)`（`state.rs:264`） | **2** | 图片/视频共用 |
| 扫描线程 | `std::thread::scope`，数量 = `scan_threads`（默认 1） | 1–16 | 每条线程独立 256 行批量提交 |
| 压缩包解压 | 单个专用线程 + 队列（`archive_cache.rs:237`） | **1** | 串行 |
| 迁移 | `std::thread::spawn` | 1 | 与主服务共用同一 SQLite 文件 |

### 1.3 每个请求的固定开销（含图片请求）

`require_auth` 对每个受保护请求都做：

1. `Config` 深克隆（`state.rs:285`）；
2. `auth_key`：`format!("{secret}\0{password}")` + SHA-256；
3. `verify_token`：HMAC-SHA256 + 常量时间比较；
4. 认证成功后 `with_refreshed_cookie` 再算一次 `auth_key` + 再签一次 HMAC + 生成 `Set-Cookie`。

单次约 10 µs 量级（估算），对 60 张缩略图的首屏约 0.5–1 ms，占比不高，但属于纯浪费；更重要的是 `Set-Cookie` 让每个响应都不同，无法被任何共享缓存复用。

### 1.4 已经做对的优化（不要回退）

- keyset 分页：时间线 `(mtime,id) < (?,?)`；网格按排序列 + id（`api.rs:930–963`）。
- 只有首屏 `count=1`，后续 `count=0`（前端 `useGallery.ts:201`、`useArchiveReader.ts:41`）。
- `local_day/local_hour` 写入时计算 + `idx_media_timeline_day`（`db.rs:399`、`658`）。
- 批量 upsert + `RETURNING`（`db.rs:915`），256 行一个事务。
- 压缩包卡片批量取 progress/preview/cover（`db.rs:1600`），缓存/封面状态落库（`archive_ready`）。
- 压缩包解压完成写 `.stats`，状态轮询不再遍历目录（`archive_cache.rs:95`）。
- 扫描前枚举一次缩略图目录，避免每文件 `stat`（`thumbs.rs:155`）。
- 缩略图 ETag + `immutable` 长缓存 + 渲染参数版本化（`api.rs:2561`）。
- `media_file` 用 `ServeFile`，支持 Range（视频拖动）。
- 列表/树/时间线/文件系统/迁移探测都进了 `spawn_blocking`。

---

## 2. 接口清单（53 条）

成本档说明：`O(1)` 点查/内存；`O(page)` 与页大小相关；`O(match)` 与命中集相关；`O(N)` 与全库相关；`Disk` 有目录遍历或大文件 IO。

| # | 方法 | 路径 | Handler | 主要读 | 主要写 | 成本档 |
|---|---|---|---|---|---|---|
| 1 | GET | `/api/auth/status` | `auth_status:565` | meta（首次） | — | O(1) |
| 2 | POST | `/api/auth/login` | `login:584` | meta（首次） | — | O(1)+350ms |
| 3 | POST | `/api/auth/logout` | `logout:606` | — | — | O(1) |
| 4 | GET | `/api/summary` | `summary:614` | media, archives, meta | — | O(N) 缓存 2s |
| 5 | GET | `/api/libraries/summary` | 同上 | 同上 | — | 同上 |
| 6 | GET | `/api/config` | `public_config:675` | 内存 Config | — | O(1) |
| 7 | GET | `/api/tree` | `tree:1222` | media / archives | — | O(N) 缓存 10s |
| 8 | GET | `/api/photos` | `photos:1010` | media, collection_items | — | O(page)+可选 COUNT |
| 9 | GET | `/api/timeline` | `timeline_buckets:1101` | media | — | O(N) 缓存 5s |
| 10 | GET | `/api/months` | `months:1450` | media | — | **O(N) 无缓存** |
| 11 | GET | `/api/groups` | `groups:1466` | — | — | 空实现 |
| 12 | GET | `/api/recent` | `recent:1470` | — | — | 空实现 |
| 13 | GET | `/api/archives` | `archives:1634` | archives, progress, entries | archives（校准） | O(page)+COUNT |
| 14 | GET | `/api/archives/{id}` | `archive_detail:1854` | archives, entries, progress | recent/progress | O(1)+首次索引 |
| 15 | GET | `/api/archives/{id}/entries` | `archive_entries_page:1979` | archive_entries | — | O(page)+可选 COUNT+排序 |
| 16 | GET | `/api/archives/{id}/cache/status` | `archive_cache_status:2030` | archives, progress, 文件 | — | O(1)（首次 Disk） |
| 17 | GET | `/api/archives/{id}/cover` | `archive_cover:2055` | archives, 文件 | archives（404 时） | O(1)+读文件 |
| 18 | GET | `/api/archives/{id}/entries/{idx}/thumb` | `archive_entry_thumb:2137` | archives, entries, 文件 | — | **原图** |
| 19 | GET | `/api/archives/{id}/entries/{idx}/file` | `archive_entry_file:2155` | archives, entries, 文件 | — | **原图**/ZIP 兜底 |
| 20 | POST | `/api/archives/{id}/entries/{idx}/favorite` | `set_archive_entry_favorite:2193` | archives, entries, 文件 | media, collections, aliases | O(file copy) |
| 21 | POST | `/api/archives/{id}/progress` | `set_archive_progress:2349` | archives | progress, recent | O(1) 两事务 |
| 22 | POST | `/api/archives/{id}/delete` | `delete_archive_item:2296` | archives, 文件 | archives, entries, collections | Disk |
| 23 | POST | `/api/archives/{id}/cache/drop` | `archive_cache_drop:2392` | archives, 文件 | archives | Disk |
| 24 | POST | `/api/archives/{id}/reindex` | `archive_reindex:2412` | archives | entries/archives | Disk |
| 25 | POST | `/api/cache/archives/clear` | `archive_cache_clear:2457` | 文件 | — | Disk |
| 26 | POST | `/api/cache/images/clear` | `cache_image_clear:4009` | 文件 | meta | Disk |
| 27 | POST | `/api/cache/orphans/clear` | `cache_orphan_clear:4022` | media, archives, 文件 | meta | O(N)+Disk |
| 28 | GET | `/api/server` | `server_info:3964` | 内存 | — | O(1) |
| 29 | GET | `/api/media/{id}/thumb` | `media_thumb:2468`→`serve_thumb:2539` | media, 文件 | 缩略图文件 | O(1)+读文件 |
| 30 | GET | `/api/media/{id}/preview` | `media_preview:2478` | 同上 | 同上 | 同上 |
| 31 | GET | `/api/media/{id}/file` | `media_file:2626` | media, 文件 | — | 流式 |
| 32 | POST | `/api/media/{id}/favorite` | `set_media_favorite:2735` | media, collections | media, aliases, origins | O(file copy) |
| 33 | POST | `/api/media/{id}/delete` | `delete_media_item:2836` | media, 文件 | media, collections | Disk |
| 34 | POST | `/api/scan` | `scan_start:2875` | 内存/文件 | scan 状态 | O(1) |
| 35 | GET | `/api/scan/status` | `scan_status:2897` | scan 内存 | — | O(1) |
| 36 | GET | `/api/scan/summary` | `scan_summary:2904` | scan 内存 | — | O(1) |
| 37 | POST | `/api/scan/cancel` | `scan_cancel:2910` | scan 内存 | scan 状态 | O(1) |
| 38 | POST | `/api/migrate/preview` | `migrate_preview:2958` | 外部数据库/文件 | — | Disk |
| 39 | POST | `/api/migrate/start` | `migrate_start:3002` | 外部数据库 | 当前 gallery.db | 后台线程 |
| 40 | GET | `/api/migrate/status` | `migrate_status:3136` | 内存 | — | O(1) |
| 41 | GET | `/api/settings` | `get_settings:3338` | 内存 Config | — | O(1) |
| 42 | PUT | `/api/settings` | `put_settings:3342` | media/archives, 文件 | config, media, archives, meta | **可能 O(N)+Disk** |
| 43 | GET | `/api/update/check` | `update_check:2924` | 网络 | — | 20s 超时 |
| 44 | GET | `/api/update/progress` | `update_progress_status:2931` | 内存 | — | O(1) |
| 45 | POST | `/api/update/apply` | `update_apply:2937` | 网络 | 文件系统 | 分钟级 |
| 46 | GET | `/api/fs/list` | `fs_list:3218` | 文件系统 | — | Disk |
| 47 | POST | `/api/ffmpeg/test` | `ffmpeg_test:3639` | 文件/子进程 | meta | O(1)（首次子进程） |
| 48 | GET | `/api/cache` | `cache_info:3828` | meta | — | O(1) |
| 49 | POST | `/api/cache/measure` | `cache_measure:3883` | 文件, media | meta | Disk / O(N) |
| 50 | POST | `/api/cache/clear` | `cache_clear:3996` | 文件 | meta | Disk |
| 51 | POST | `/api/db/optimize` | `db_optimize:3847` | 全库 | VACUUM/ANALYZE | **独占 + 2×磁盘** |
| 52 | POST | `/api/app/open-browser` | `open_browser:4048` | — | — | O(1) |
| 53 | POST | `/api/app/restart` | `restart_client:4060` | — | 原子标志 | O(1) |

---

## 3. 逐接口梳理

> 每条按“入口 → 参数校验 → 业务流程 → 关键读写 → 错误处理 → 响应”说明，随后给瓶颈与方案。未单独展开的路由在上表已覆盖其读写与成本，具体问题在对应分组里说明。

### 3.1 鉴权（3 条）

#### GET `/api/auth/status`

- **入口**：公开路由（`api.rs:327`），无中间件。
- **校验**：无参数。
- **流程**：读 `config.password` 是否为空 → `auth::is_authed` 校验 Cookie → 若已认证，刷新 `Set-Cookie`。
- **读写**：`meta` 只在进程内首次取 `db_secret`，之后走内存缓存（`db.rs:747`）。
- **错误**：无失败分支。
- **响应**：`{required, authed, version}`。

**问题（P3）**：`auth_key` 在一次请求里算两遍（认证 + 刷新 Cookie），`Config` 深克隆一次。**方案**：在 `AppState` 缓存 `auth_key`，密码变更时失效；仅在 token 剩余时间 < 1h 时重设 Cookie。

#### POST `/api/auth/login`

- **校验**：JSON `{password}`；服务端未设密码直接 `{ok:true}`；密码错误固定 `sleep(350ms)` 后 401。
- **流程/读写**：`constant_time_eq` 比较；成功签发 HMAC token（`v1.<exp>.<sig>`）。
- **错误**：401 `{error:"bad_password"}`。
- **响应**：`{ok:true}` + `Set-Cookie`。

**问题（P2 安全）**：只有固定 350 ms 延迟，没有按 IP/全局的失败计数与退避。并发 100 个请求时，350 ms 延迟不构成有效限制，局域网内可高速爆破。**方案**：失败计数 + 指数退避（1s/2s/4s…）+ 临时锁定；或引入轻量令牌桶。

#### POST `/api/auth/logout`

- **流程**：返回清 Cookie 头；无 DB。**响应**：`{ok:true}`。无性能问题。

---

### 3.2 汇总 / 配置 / 目录树（4 个入口）

#### GET `/api/summary`（及别名 `/api/libraries/summary`）

- **入口**：`api.rs:614`。
- **参数校验**：`folder`（可选，trim 后非空才生效）、`tree`（0/1，默认 1）。路径只做尾部斜杠归一化（`normalize_folder_path:763`），不校验目录是否存在。
- **业务流程**：
  1. `state.library_counts(2s TTL)`（`state.rs:321`）：未命中时 `db.counts()` + `db.favorite_count()`；
  2. `folder` 存在时，`folder_tree_filter`（范围 + 等值/LIKE）拼 `SUM(CASE…)` 聚合；
  3. `scan::status(&state)` 克隆完整扫描状态；
  4. `last_scan_at()` 读 meta。
- **关键读写**：`media` 覆盖索引 `idx_media_counts` / `idx_media_timeline_folder_day`；`archives` COUNT；`meta`；扫描状态互斥锁。共 3–4 次独立 `db.read()`。
- **错误处理**：folder 聚合失败时 `and_then(... .ok()?)` 直接变成 `folder_counts:null`，**静默吞错**；其余路径不会返回 500。
- **响应**：`photos/videos/live/archives/favorites/total/folder_counts/scanning/last_scan_at/version`。

**实测**：12.5 万媒体、3000 压缩包，缓存未命中时 `counts` 27 ms、`favorite_count` 4.3 ms、folder 聚合 0.37 ms；缓存命中后接近 0。前端在挂载、窗口 focus、路由切换、`generation` 变化时都会调用（`AppShell.vue:89`）。

**瓶颈/方案**：
- `counts` 在 12.5 万时 27 ms，属于可接受范围；但每次未命中要 3–4 次取连接。**方案**：把 `counts + favorite_count + last_scan_at` 合并成一次 `db.read()`，减少池交互。
- `folder_counts` 可以复用目录树缓存里的 `count/direct_count`，避免重复聚合（需保证 tree 与 summary 的筛选口径一致）。
- **计数陈旧（P2 正确性）**：`refresh_scan_counts()` 调 `library_counts(900ms)`（`state.rs:344`）。收藏/删除后若缓存年龄 < 900 ms，会直接返回旧值并写进扫描状态，UI 最多 900 ms 显示旧计数。**方案**：mutation 路径显式 `invalidate_counts()`，不要复用 TTL 读。
- 响应可加 `Cache-Control: private, max-age=2`，让 focus 触发的重复请求直接命中浏览器缓存。

#### GET `/api/config`

- **入口**：`api.rs:675`。**校验**：无。
- **流程/读写**：只读内存 `Config` + `thumbs::render_spec`（格式化 + 后续用到时 SHA-256）。
- **错误**：无。**响应**：20 余个前端配置字段 + `thumb_render_version` + `version`。
- **问题（P3）**：`render_spec` 每次请求重新拼字符串；可缓存在 `AppState`，配置保存时失效。

#### GET `/api/tree`

- **入口**：`api.rs:1222` → `spawn_blocking(tree_blocking)`。
- **校验**：`library=archives` 才走压缩包分支，其余一律 photos；`view` 交给 `photo_where` 白名单。
- **流程**：
  - photos：`SELECT folder, COUNT(*) FROM media WHERE {photo_where} GROUP BY folder`，再 `build_tree`；
  - archives：`SELECT path FROM archives WHERE missing=0` **全量拉回 Rust**，逐行 `Path::parent` 聚合，再 `build_tree`；
  - 10 秒单槽缓存，key = library|view|last_scan_at。
- **读写**：`media` 覆盖索引；`archives` 全表。
- **错误**：SQL 错误 → 500（原始信息）。**响应**：`{tree:[{name,path,count,direct_count,children}], total}`。
- **瓶颈**：
  1. archives 分支 O(N) 内存 + 逐行 `Path` 解析，10 万压缩包时明显；且 `archives.path` 无 `folder` 列可 GROUP BY。
  2. `build_tree` 的 `ensure_child` 对每个父节点做 `children.iter().any()`（`api.rs:1411`），宽目录下是 O(children²)。
  3. `TimelineCache` 只有**一个槽**（`state.rs:14`），photos/archives、不同 `view` 会互相覆盖，实际命中率低。
  4. 缓存 key 不含 `scan_roots` 版本：改扫描目录但未触发扫描时，树最多陈旧 10 s。
- **方案**：`archives` 增 `folder` 列 + `(missing, folder)` 索引，改 SQL 分组；children 用 `HashMap<parent, HashSet<child>>`；缓存改 8–16 条 LRU；key 加配置版本。

---

### 3.3 照片 / 时间线 / 年月 / 占位（5 条）

#### GET `/api/photos`（核心列表）

- **入口**：`photos:1010` → `spawn_blocking(photos_blocking:1028)`。
- **参数校验**：
  - `limit` 1–500（默认 `page_size`），`offset ≥ 0`；
  - `sort` 白名单：`name/size/created_at/taken_at→mtime/默认 mtime`（`photo_sort_column:985`）；
  - `dir` 仅 `asc` 生效，其余按 `desc`；
  - `tree` 0/1；`exclude` 最多 64 段区间（`api.rs:903`）；
  - keyset 仅在 `cursor_id` + 对应值有效时启用（`has_keyset_cursor:972`）；
  - `count=0` 跳过 COUNT。
- **业务流程**：拼 where（source/missing/view/folder/search/ym/date/from/to/exclude/cursor）→ 可选 COUNT → `LIMIT limit+1` 主查询 → 截断 → `has_more`。
- **关键读写**：`media` 走 `idx_media_source_mtime` / `_name` / `_size` / `_created`；每行一次 `EXISTS collection_items`（`api.rs:1055`）；`source=favorite` 时额外逐行去重子查询（`api.rs:819`）。
- **错误处理**：`spawn_blocking` JoinError → 500；SQL 错误 → 500（带原始 SQLite 文本）。
- **响应**：`{items:[{id,name,folder,kind,is_live,width,height,size,mtime,created_at,duration,thumb_key,is_favorite}], total, offset, limit, has_more}`；`count=0` 时 `total=-1`。

**实测（12.5 万媒体）**：

| 场景 | 耗时 |
|---|---|
| 默认列表首页 | 0.55 ms |
| 目录树 Old 目录首页（300 张老照片） | 1.45 ms |
| 目录树 + keyset 第二页 | 0.49 ms |
| 深 offset 60000 | 3.59 ms |
| 搜索无命中（全库） | **51.4 ms** |
| 搜索命中很多 | 0.32 ms |
| 收藏副本首屏列表（3 万条） | 3.9 ms |
| 收藏副本第 10 页（offset 600） | **39.3 ms** |
| 收藏副本首屏 COUNT | **174 ms** |

**瓶颈**：
1. **`source=favorite` 的首屏 COUNT 是最大头**。`photo_where` 的去重条件对每行执行一次 `SELECT … ORDER BY length(path) DESC LIMIT 1`，COUNT 会对全部收藏行做一遍；实测 174 ms（3 万条），收藏越多越慢，且每次刷新/排序都会重来。
2. **收藏副本列表的深 offset**：每跳过一个候选行都要执行一次去重子查询，第 10 页 39 ms，深页线性增长。
3. **`view=favorite`（原图的收藏筛选）** 用 `EXISTS (… item_key='media:'||path)`，大库里收藏很少时，列表要沿 mtime 索引扫很多行才能凑够 61 条；首屏 COUNT 也要对全库逐行 EXISTS。
4. **搜索 `%关键词%`** 无法用索引；无命中时必扫全库（实测 51 ms @12.5 万，50 万时约 200 ms）。
5. 每行 `EXISTS` 收藏判断是 60 次索引探测，单页可接受，但和上面的 COUNT 叠加时成本翻倍。

**方案**：
- **P0（改动最小）**：`source=favorite` 且无 folder/search/date/ym/from/to 条件时，首屏 `total` 直接复用 `state.library_counts(...).favorites`（即 `favorite_count()`），不要跑带去重的 COUNT。实测 174 ms → 4.3 ms；有筛选条件时回退原 COUNT。
- **P1**：为收藏副本建 `favorite_groups(size,width,height,mtime,leader_id,count)`，收藏增删/扫描时维护；列表改为 `JOIN favorite_groups` 取 leader，COUNT 直接 `COUNT(*)`。彻底消掉逐行子查询。
- **P2**：`media` 增 `favorite_flag`（或 `media_favorites(media_id)` 表），`view=favorite` 改为 `favorite_flag=1` + 索引 `(source,missing,favorite_flag,mtime,id)`，同时让 `is_favorite` 不再逐行 EXISTS。代价是收藏变更/删除/迁移要同步维护。
- **P2**：搜索引入 FTS5 trigram（中文 1–2 字保留 LIKE 回退），或至少把搜索限制在当前目录/时间窗内。
- 深 offset：前端已用 keyset 触底加载；跳页仍走 offset，可接受（3.6 ms @6 万）。

#### GET `/api/timeline`

- **入口**：`timeline_buckets:1101` → `spawn_blocking`。
- **校验**：`view/folder/tree/search/hour`；`hour=1` 才出小时桶。
- **流程**：先查 5 秒单槽缓存（key 含 `last_scan_at`）→ `photo_where` 复用筛选 → `GROUP BY local_day`（今天拆成 `local_day<>today` 与 `local_day=today GROUP BY local_hour` 两段）→ Rust 合并/排序 → `{items,total,oldest,newest}`。
- **读写**：`media` 覆盖索引 `idx_media_timeline_day`，无回表。**错误**：SQL 错误 → 500。
- **实测**：12.5 万媒体、193 个日桶，17.6 ms；命中缓存后接近 0。
- **瓶颈**：单槽缓存导致“日/周/月切换 + 目录切换”互相覆盖；每次请求即使命中缓存也先做一次 `last_scan_at()` 读库；`hour` 模式多一次 `SELECT date('now')`。
- **方案（P2）**：LRU 8–16；把 `last_scan_at` 缓存在内存（扫描完成时更新）；缓存 key 加 `scan_roots` 版本。

#### GET `/api/months`

- **入口**：`months:1450`。**校验**：无。
- **流程/读写**：`SELECT substr(replace(datetime(mtime,'unixepoch','localtime'),' ','T'),1,7) ym, COUNT(*) FROM media WHERE source='library' AND missing=0 AND mtime>0 GROUP BY ym ORDER BY ym DESC`。
- **错误/响应**：SQL 错误 500；`{items:[{ym,count}]}`。
- **实测**：12.5 万媒体 **146 ms**（全索引扫描 + 表达式分组 + 临时 B-Tree）。
- **问题**：前端**完全没有调用**（`web/` 内无 `/api/months`），属于死接口；一旦被外部脚本/旧客户端调用，就是全库级开销。
- **方案（P3）**：删除或在文档中标记废弃；若要保留，改 `GROUP BY substr(local_day,1,7)`（走 `local_day` 覆盖索引）并加 60 s 缓存，预计 ~15 ms。

#### GET `/api/groups`、GET `/api/recent`

- 均直接返回 `[]`（`api.rs:1466/1470`），无读写。前端未调用。
- **问题（P3 设计债）**：空实现占用路由与文档位；“recent” 与数据库里的 `recent` 表（压缩包续读）语义冲突。
- **方案**：实现或删除；若保留，明确返回 501/410，避免调用方误以为“没有数据”。

---

### 3.4 压缩包（13 条）

#### GET `/api/archives`（书架列表）

- **入口**：`archives:1634`（无 `spawn_blocking`）。
- **校验**：`limit` 1–500；`offset ≥ 0`；`sort` 白名单 `name/size/mtime`；`dir=desc` 才降序；keyset 需 `cursor_id + cursor_value` 且值可解析；`count=0` 跳过 COUNT；`folder` 去尾部斜杠；`tree=0` 追加 `NOT LIKE` 只保留直属。
- **流程**：
  1. `most_recent_archive_id()`（每次都执行）；
  2. `list_scope` 成立时计算 `featured_id`：`archive_by_id_read` + `archive_cache::is_cached`（读 `.ready`），旧库还会 **写** `set_archive_cache_ready`；
  3. COUNT（可选）→ 主查询 `LIMIT+1 OFFSET`；
  4. `archive_card_extras` 批量取 progress/预览条目/封面尺寸；
  5. `archive_card_statuses`：正常情况只读数据库；旧库 `-1` 时 `read_dir` 缓存根 + 逐卡 `.ready` + 封面 `stat`，并批量回写；
  6. 逐卡拼 JSON。
- **读写**：`archives`、`progress`、`archive_entries`；`archives` 的写（校准）发生在 GET 上。
- **错误**：SQL 错误 → 500。**响应**：`{featured, items, total, regular_total, offset, limit, has_more, recent_archive_id}`。
- **实测（3000 压缩包）**：目录筛选首页 0.69 ms；目录筛选 COUNT 0.58 ms（`SCAN archives`）。
- **瓶颈**：
  1. `most_recent_archive_id` + `featured` 的探测/写入在**每一页**都执行，即使 `offset>0`；`featured` 只在第一页展示，属于纯浪费。
  2. GET 里写库：旧库首次校准会拿写锁，和扫描批次竞争。
  3. 目录筛选 `path LIKE '…\%'` 走 `idx_archives_missing_name` 后逐行过滤；COUNT 直接 `SCAN archives`。压缩包量级通常几千，影响有限；十万级会明显。
  4. `state.config()` 在函数里克隆了两次（`1638` 与 `1795`）。
- **方案**：把 `recent/featured` 整段放进 `if requested_offset == 0 && !has_cursor`；校准时只写 `-1` 的卡，并放到 `spawn_blocking`/后台；`archives` 增 `folder` 列（扫描时写入），`tree=1` 用范围、`tree=0` 用等值；复用一次 `cfg`。

#### GET `/api/archives/{id}`（详情）

- **入口**：`archive_detail:1854`。
- **校验**：路径 `id` 由 axum 解析为 i64；不存在 → 404。
- **流程**：
  1. `archive_by_id_read`；
  2. 未建索引且是 zip/cbz → `spawn_blocking(index_zip)` **同步等待**（读中央目录 + `replace_archive_entries` 全量写入）；
  3. `progress_for` + `archive_resume_position`（按当前排序数前面有多少行）；
  4. `spawn_blocking(touch_recent)`（不 await，detached）；
  5. 未缓存且有图片 → `enqueue_archive_cache`（全局串行队列）；
  6. `cache_info`（读 `.ready`/`.stats`）+ 内存进度；
  7. 返回摘要，`entries` 恒为空数组。
- **读写**：`archives`/`archive_entries`/`progress` 读；首次索引与 `recent` 写。
- **错误**：索引失败 → 422（附 `describe_zip_error` 诊断）；任务失败 → 500。
- **响应**：`{id,name,path,folder,size,mtime,entry_count,image_count,indexed,fingerprint,cover,cache_ready,entries:[],resume_position,cache{ready,path,files,bytes},cache_progress,cache_error,progress,message}`。
- **瓶颈**：
  1. 首次打开大压缩包会卡在 `index_zip`（2 万条目约 0.1–0.3 s + 写库；10 万条目更久），用户看到白屏。
  2. 3–4 次独立 `db.read()` + 2 次文件读，全在 async worker 上。
  3. `touch_recent` 每个详情打开都发一个 blocking 任务拿写锁。
  4. `is_cached` 在条件判断和 `enqueue` 内部各读一次 `.ready`。
- **方案（P2）**：首次索引改为后台任务 + `202`/`indexing` 状态，详情先返回摘要；`cache_info` 只读内存/DB；`recent` 合并到一次写；3 次读合并到一次 `db.read()`。

#### GET `/api/archives/{id}/entries`（包内分页）

- **入口**：`archive_entries_page:1979`。
- **校验**：`limit` 1–500；`offset ≥0`；`sort` 白名单 `name/size/mtime/taken_at/默认`；`dir`；`count=0` 跳过 COUNT。
- **流程/读写**：先 `archive_by_id_read` 判存在 → `archive_entries_page`（COUNT 可选 + `ORDER BY` + `LIMIT+1 OFFSET`）→ `favorite_archive_entry_indices_subset` 只查当前页收藏。
- **错误**：压缩包不存在 404；SQL 失败在 `db.rs` 内部被吞成空列表 + `total=0`（见 5.6）。
- **响应**：`{items:[{index,name,size,is_image,width,height,mtime,is_favorite}], total, offset, limit, has_more}`。
- **实测（2 万条目）**：默认 mtime 排序 **11.5 ms/页**；纯 `mtime DESC` 对照 0.25 ms。
- **瓶颈**：
  1. 默认排序 `CASE WHEN mtime>0 THEN mtime END DESC` 是表达式，无法用 `idx_archive_entries_mtime`，每页对全包条目建临时 B-Tree。
  2. `offset` 深页线性扫描（阅读页一般顺序翻，影响小于排序）。
  3. `archive_by_id_read` 只为判存在，多一次查询。
- **方案（P1）**：写入时维护 `sort_mtime = CASE WHEN mtime>0 THEN mtime ELSE -1 END`（或 generated column），建 `(archive_id,is_image,sort_mtime,name COLLATE NOCASE,idx)`，查询改 `ORDER BY sort_mtime DESC, name, idx`；这样默认排序走索引，实测可到 0.25 ms 量级。深页可加 keyset。

#### GET `/api/archives/{id}/cache/status`

- **入口**：`archive_cache_status:2030`。前端解压中每 **550 ms** 轮询（`pages/archives/[id].vue:166`）。
- **流程**：`archive_by_id_read` → `cache_info`（`.ready` + `.stats`，两次小文件读）→ `archive_progress_for`（内存）。
- **响应**：`{ready, cache{ready,path,files,bytes}, progress, error}`。
- **瓶颈**：正常情况 O(1)，可接受；旧缓存没有 `.stats` 时，第一次会 `WalkDir` 整个缓存目录并回写（一次性）。若 `.stats` 写入失败，每次轮询都会重扫。
- **方案（P3）**：`.stats` 缺失时先返回内存进度 + `files/bytes=0`，把统计放到设置页“统计缓存”里做。

#### GET `/api/archives/{id}/cover`

- **入口**：`archive_cover:2055`。
- **流程**：`archive_by_id_read` → 只读缓存文件（缺失直接 404，不现场解压）→ `image/jpeg` + `private, max-age=86400`。
- **错误**：不存在 404；缓存缺失 404 + 写 `cover_ready=false`。
- **瓶颈（P2）**：GET 404 路径写库；缓存刚清空时，一页 40 张卡会触发 40 次写。响应无 ETag/Last-Modified，只能靠 `max-age`。
- **方案**：仅当原值为 `true` 时才写回 `false`（校正），否则跳过；加 ETag（fingerprint+idx+render_spec）。

#### GET `/api/archives/{id}/entries/{idx}/thumb` 与 `/file`

- **入口**：`archive_entry_thumb:2137`、`archive_entry_file:2155` → `serve_archive_entry:2090`。
- **流程**：`archive_by_id_read` + `archive_entry`（两次读）→ 先读解压缓存文件 → 缺失则 `spawn_blocking(read_zip_entry)` 现读 ZIP → 返回原始字节；`/file` 支持 `dl=1`（`Content-Disposition`）。
- **错误**：压缩包/条目不存在 404；非图片 404；ZIP 读取失败 404（把内部错误直接作为文本返回）。
- **响应**：原始图片字节 + `Content-Type` + `private, max-age=3600`。
- **瓶颈（P0）**：
  1. **`/thumb` 不再生成缩略图，直接返回原图**（注释明确“新版本不再生成内页缩略图”）。`ArchiveCard.vue:52` 用的是 `/file`，即包内网格每格都是 3–8 MB 的 12MP 原图，一页 40–60 格按每张 1–8 MB 估算就是 40–480 MB；浏览器还要逐张全尺寸解码。
  2. 缓存未就绪时，每个格子都会 `ZipFile::open`（解析整个中央目录）+ 线性 `entry()` + 解压；60 个格子并发，和解压线程争同一块磁盘。
  3. 无并发闸门（不像 `serve_thumb` 有 `thumb_gate`）；`read_zip_entry` 允许单条 512 MB 进内存。
- **方案**：
  - **P0**：为条目生成 512 px 缩略图（单独目录，key = fingerprint + idx + render_spec），`/thumb` 返回缩略图，`ArchiveCard` 改用 `/thumb`；原图只在灯箱 `/file` 用。预计单页字节 ↓10–50×，解码 ↓5–20×。
  - **P1**：`serve_archive_entry` 加信号量（2–4），避免 60 路 ZIP 并发；缓存未就绪时优先返回“生成中”占位（或等 `.ready`）。
  - **P2**：`read_zip_entry` 的单条上限从 512 MB 降到配置值（如 64 MB），超限走流式/拒绝。

#### POST `/api/archives/{id}/entries/{idx}/favorite`

- **入口**：`set_archive_entry_favorite:2193`。
- **校验**：压缩包/条目存在；非图片 400；`favorite` bool。
- **流程**：
  - 取消：`set_favorite(false)` → 查 `favorite_origins` 副本路径 → 逐个删文件/索引/别名 → `refresh_scan_counts`。
  - 收藏：已收藏直接返回；否则计算收藏目录 → `spawn_blocking`：优先复制解压缓存，缺失则从 ZIP 解压 → 写别名 → `index_media_file`（探测尺寸）→ `set_favorite(true)` → `set_favorite_original` → `refresh_scan_counts`。
- **读写**：`collection_items`、`media`、`media_name_aliases`、`favorite_origins`、文件复制。
- **错误**：任一步失败会回滚已复制的文件/别名/收藏位（做得比较完整）。
- **响应**：`{ok, favorite, copy}`。
- **瓶颈（P2）**：收藏同步复制整张原图并等 `index_media_file` 完成；大图/视频可达数百 ms 到数秒。`refresh_scan_counts` 还可能读到 900 ms 内的旧缓存。
- **方案**：复制 + 索引改成后台任务，接口先返回 `{pending:true}`；或对同盘文件用硬链接（Windows `CreateHardLink`）避免复制；计数显式失效。

#### POST `/api/archives/{id}/progress`

- **入口**：`set_archive_progress:2349`。
- **校验**：压缩包存在；`index` 取 `max(0)`。**流程**：`set_progress` + `touch_recent`（**两个独立写事务**）。
- **响应**：`{ok,last_index}`。**问题（P3）**：每次翻页两次写锁；可合并成一个事务/一次 `INSERT`。

#### POST `/api/archives/{id}/delete`

- **入口**：`delete_archive_item:2296`。
- **流程**：`drop_archive_cache`（`WalkDir` 算大小 + 删目录 + 删旧缩略图）→ 源文件移到 trash（同盘 rename，跨盘 copy+delete）→ `delete_archive`（entries/progress/archives 三条 DELETE）→ 删 `collection_items` 前缀 → 刷新计数。
- **错误**：缓存清理失败 500；移动失败 500（此时缓存已删，属于部分完成）。
- **响应**：`{ok,trash,cache_bytes}`。
- **瓶颈（P2）**：缓存目录遍历 + 跨盘复制都在请求内；删除大包可能数秒。**方案**：先改 DB 标记删除并返回，缓存/文件清理放后台队列。

#### POST `/api/archives/{id}/cache/drop`、`/reindex`、`/cache/archives/clear`

- **校验**：`ensure_cache_idle` 要求扫描未运行且队列为空（否则 409）；`reindex` 还要求该包不在解压中。
- **流程/读写**：删缓存目录、重置索引、清空全部 zip 缓存；均 `spawn_blocking`。
- **响应**：`{ok,freed_bytes}`。
- **瓶颈（P3）**：`drop_archive_cache` 先 `WalkDir` 统计再删，等于遍历两遍；`reindex` 会 `retain` 队列 + 删进度，属于正确性处理。

---

### 3.5 媒体文件（5 条）

#### GET `/api/media/{id}/thumb` / `/preview`

- **入口**：`media_thumb:2468` / `media_preview:2478` → `serve_thumb:2539`。
- **校验**：`w` 先 `clamp(64,2048)`，进入 `serve_thumb` 再 `clamp(64,4096)`；id 不存在 404。
- **流程**：
  1. `media_by_id`（读池，点查）；
  2. `Config` 克隆 + `render_spec`；ETag = `"{thumb_key}-{kind}-{render_spec}"`，命中 `If-None-Match` 直接 304；
  3. `cached_thumb_path`：构造 `ThumbContext`（内部再算一次 `render_tag` = SHA-256）→ `metadata` 判断可用；
  4. 未命中：拿 `thumb_gate` 许可（**2**）→ `spawn_blocking(ensure_thumb)` → 解码/缩放/编码 JPEG → 读文件返回；
  5. 响应 `image/jpeg` + `private, max-age=31536000, immutable` + ETag。
- **错误**：媒体不存在 404；生成失败 404（错误文本）；任务 panic 500；信号量关闭 503。
- **瓶颈**：
  1. **冷缓存首屏被闸门限流**：浏览器同源 6 并发，服务端只放 2 个，60 张图要 30 轮；单张 80–300 ms 时首屏 2.4–9 s。
  2. 每次请求 1 次 DB 点查 + 1–2 次 `stat` + 1–2 次 SHA-256（`render_tag`/`render_spec`）；`cached_thumb_path` 与 `ensure_thumb` 各自 new 一次 `ThumbContext`。
  3. `w` 参数可产生最多约 2000 种宽度变体，每种都是一份磁盘缓存（前端实际只用少数几档）。
- **方案**：
  - **P1**：`thumb_gate` 从 2 提到 4–6（对齐浏览器并发），或按 `available_parallelism()/2` 自适应；视频封面单独限流。
  - **P2**：把 `render_tag/render_spec` 缓存在 `AppState`；`serve_thumb` 复用同一个 `ThumbContext`；媒体元信息加小型 LRU（id → MediaFull），省掉每张图一次 DB 点查。
  - **P3**：`w` 量化到固定档位（240/320/480/640/1024），避免缓存碎片。

#### GET `/api/media/{id}/file`

- **入口**：`media_file:2626`。
- **校验**：`dl=1` 下载；`v` 仅影响缓存头。**流程**：`media_by_id` → `resolve_media_path`（相对路径会尝试 6 个候选）→ `path.is_file()` → `ServeFile::oneshot`（支持 Range/流式）。
- **错误**：媒体/文件不存在 404。**响应**：原始字节；下载 `no-store`，带 `v` 时 `immutable` 7 天，否则 1 小时。
- **瓶颈（P3）**：视频播放器会发多次 Range 请求，每次都做一次 DB 点查 + `is_file`；可加 `MediaFull` LRU。`resolve_media_path` 对相对路径最多 6 次 `is_file`。

#### POST `/api/media/{id}/favorite`

- **入口**：`set_media_favorite:2735`。
- **校验**：媒体存在；`favorite` bool。
- **流程**：
  - 对 `source=favorite` 的副本取消收藏：找原图 key → `set_favorite(false)` → 删缩略图 → 删别名/索引/文件 → 刷新计数。
  - 对原图取消：`set_favorite(false)` → 遍历 `favorite_origins` 所有副本，逐个删文件/索引/别名 → 刷新计数。
  - 收藏：已收藏直接返回；否则 `spawn_blocking(copy_to_dir)` 复制整文件 → 写别名 → `update_media_name_by_path` → `index_media_file` → `set_favorite(true)` → `set_favorite_original` → 刷新计数。
- **读写**：`media`、`collection_items`、`media_name_aliases`、`favorite_origins`、文件复制。
- **错误**：失败会回滚复制/别名/收藏位。**响应**：`{ok,favorite,copy}`。
- **瓶颈（P2）**：同压缩包收藏，复制 + 探测同步等待；`refresh_scan_counts` 可能返回 900 ms 内旧值；取消收藏时逐个 `remove_file` 同步删除。
- **方案**：后台任务 + 硬链接；计数显式失效；批量删除放 `spawn_blocking`。

#### POST `/api/media/{id}/delete`

- **入口**：`delete_media_item:2836`。
- **流程**：`media_by_id` → 文件存在校验 → `move_to_dir`（trash，同盘 rename/跨盘 copy）→ `delete_media`（含别名）→ 删收藏项 → `drop_cache_for_key`（6 次 `read_dir`）→ 刷新计数。
- **错误**：文件不存在 404；移动失败 500（DB 尚未删，状态一致）。
- **响应**：`{ok,trash}`。
- **瓶颈（P2）**：`drop_cache_for_key` 在 async worker 上同步做 6 次目录遍历；跨盘移动可能数秒。**方案**：缓存删除移入 `spawn_blocking`；跨盘复制显示进度或转后台。

---

### 3.6 扫描（4 条）

#### POST `/api/scan`

- **入口**：`scan_start:2875`。**校验**：可选 `path` 必须是已存在目录（`is_dir` 同步判断，网络盘可能阻塞）。
- **流程**：`scan::start_scan`：检查取消标志 → 归一化路径 → 同范围去重 → 入队 → 更新状态（queued/queue）→ 若 worker 未运行则 `std::thread::spawn`。
- **读写**：内存队列/状态；无 DB。**错误**：路径不存在 400；队列不可用 503。**响应**：`{started:true,status}`。
- **瓶颈（P3）**：`is_dir` 在 async worker 上；网络盘/休眠盘会卡住一个 worker。**方案**：`spawn_blocking` 或直接交给 worker 校验。

#### GET `/api/scan/status` / `/api/scan/summary`

- **流程**：`scan::status` 克隆完整 `ScanStatus`（含 `queue: Vec<String>`、`warning`、十余个耗时字段）；summary 只取轻量字段 + revision。
- **响应**：完整状态 / `{revision,running,phase,cancelled,total,done,...,queued,scope}`。
- **瓶颈（P3）**：扫描中前端每 2 s 拉一次 status、每 5 s 拉一次 summary；每次都要抢 `scan` Mutex。扫描线程**每处理一个文件**就 `set_scan_status` 一次（`scan.rs:605`），多线程时锁竞争明显。**方案**：状态更新按 100–200 ms 节流/批量合并；`current` 字段只在变化时写。

#### POST `/api/scan/cancel`

- **流程**：运行中置 `scan_cancel_requested` 并清队列，状态改 `cancelling`；未运行则清队列并置 `cancelled`。
- **响应**：`{ok,status}`；无任务 409。
- **瓶颈**：扫描循环在每个文件边界检查取消，响应及时；无需优化。

---

### 3.7 设置 / 文件系统 / ffmpeg（4 条）

#### GET `/api/settings`

- **入口**：`get_settings:3338` → `settings_view`。
- **流程/读写**：只读内存 Config + ffmpeg 内存缓存；`scan_root_options` 逐根做字符串归一化比较。
- **响应**：40+ 字段（含 `ffmpeg_version`、`has_ffmpeg`、显示开关、版本）。
- **瓶颈（P3）**：`settings_view` 里 `cfg.scan_options_for` 对每个根做 `replace/lowercase`，根多时是 O(roots²)；通常 roots < 20，可忽略。

#### PUT `/api/settings`（重点）

- **入口**：`put_settings:3342`（**没有 `spawn_blocking`**）。
- **校验**：host 非空；port > 0；`scan_roots` 每个 `is_dir`（同步）；`scan_root_options` 必须属于 roots 且至少保留 photos/archives 之一；page_size 10–500；sort/key/dir/layout/mode 白名单；thumb_size 240–2048；preview 640–4096；quality 50–95；scan_threads 1–16；update_check 四选一。
- **流程**：
  1. 逐字段覆盖到 `cfg`；
  2. `ensure_dirs` + `cfg.save`（写临时文件 + rename）；
  3. `detect_ffmpeg` + `ffmpeg_cached_version`（**可能执行 `ffmpeg -version` 子进程**）；
  4. 写 `state.config`；
  5. `scan::purge_scope_changes(old, new)`：范围变化时全量路径入内存 → 逐条删除媒体/压缩包 → 逐条删缩略图/缓存目录；
  6. 渲染参数变化时 `spawn_blocking(clear_image_cache)`（遍历缓存算大小 + 删除 + 重建）。
  7. 返回 `{ok,restart_required,password_changed,thumb_render_changed,...,settings}`。
- **错误**：校验失败 400；目录创建/保存失败 500。
- **瓶颈（P1）**：
  1. `purge_scope_changes` 在大库上是 O(N) 行 ×（1 个写事务 + 6 次 `read_dir`），且**同步**跑在 async worker 上；改一次扫描范围可能几十秒到分钟级，期间该 worker 完全不可用。
  2. `detect_ffmpeg` 的 PATH/候选目录扫描 + `ffmpeg -version` 子进程也在 async worker 上，偶发数百 ms。
  3. `clear_image_cache` 虽然进了 blocking 池，但仍 `await`，响应要等遍历+删除完成。
- **方案**：
  - **P1**：`purge_scope_changes` 改为“标记 + 后台任务”：先按目录前缀批量 `UPDATE media SET missing=1`（或写入 `pending_cleanup` 表）并立即返回；后台按批删除 DB 行与缩略图，进度复用 `ScanStatus`/新状态接口。批量 SQL 用 `path = ? OR path LIKE ? ESCAPE '\'`，每 500–1000 行一个事务。
  - **P2**：`detect_ffmpeg`/`ffmpeg_cached_version` 放进 `spawn_blocking`。
  - **P2**：`cfg.save` 与 `ensure_dirs` 也放 blocking（小文件，优先级低）。

#### GET `/api/fs/list`

- **入口**：`fs_list:3218` → `spawn_blocking`。
- **校验**：`path` 为空时用 `USERPROFILE/HOME`；相对路径按 `base` 解析；不存在 400。
- **流程/读写**：`read_dir` 只收目录，最多 1000 条；roots 固定探测 C–F 盘 + 祖先根 + home；排序后返回。
- **错误**：读目录失败 400（含系统错误文本）。**响应**：`{path,parent,roots,dirs}`。
- **瓶颈（P3）**：固定 `is_dir` 4 个盘符 + home，缺盘符时有少量系统调用；无缓存。**安全（P2）**：可浏览整机目录结构（仅需登录），建议限制在配置的扫描根/盘符列表内。

#### POST `/api/ffmpeg/test`

- **入口**：`ffmpeg_test:3639` → `spawn_blocking`。
- **流程**：候选路径（入参 → 配置 → 内存 → 自动探测）→ `is_file` → `ffmpeg_cached_version`（路径未变读 meta，变了才执行 `-version`）。
- **响应**：`{ok,message,path,version}`；找不到也返回 200 + `ok:false`。
- **瓶颈**：首次/换路径时有子进程，已放 blocking 池；无问题。

---

### 3.8 缓存 / 数据库 / 应用（9 条）

#### GET `/api/cache`

- **入口**：`cache_info:3828`。**流程**：`get_meta_many` 一次取 10 个 key（读池）→ 组装 `{thumb_bytes,thumb_mb,image_bytes,image_mb,archive_bytes,archive_mb,known,measured_at,db}`。
- **错误**：无。**瓶颈**：O(1)，已优化到位；`known=false` 时前端应显示“未统计”。

#### POST `/api/cache/measure`

- **校验**：`target ∈ {images,archives,orphans,db}`，否则 400；`db` 要求扫描空闲，其余要求缓存空闲（409）。
- **流程**：
  - images：`WalkDir` 整个缩略图目录求和；
  - archives：`WalkDir` 整个 zip 缓存；
  - orphans：遍历 `media`/`archives` 全表，逐条 `is_file` + 最多 6 次 `read_dir` 统计；
  - db：`PRAGMA page_size/page_count/freelist_count` + `COUNT(*) media` + 文件长度。
- **响应**：`{ok,target,...bytes/mb}`。
- **瓶颈（P2）**：orphans 是 O(N) 次 `stat` + 6N 次 `read_dir`；10 万媒体就是几十万次目录遍历，HTTP 请求会挂很久（虽然前端有 loading）。**方案**：改成后台任务 + 进度；先用一条 SQL 找出 `missing=1` 或文件不存在的候选，再只对候选做磁盘统计；按批返回。

#### POST `/api/cache/clear`、`/api/cache/images/clear`、`/api/cache/orphans/clear`

- **流程**：`ensure_cache_idle` → `dir_size_bytes`（遍历）→ `remove_dir_all`（带重试，最多 6 次、退避 80–400 ms）→ 重建目录 → 写 `.render-spec` → 更新 meta 统计。
- **响应**：`{ok,freed_bytes}`（orphans 额外返回 `thumb_bytes/archive_bytes/media_cleaned/archives_cleaned`）。
- **瓶颈（P2）**：先遍历统计再删除，等于两遍 IO；大缓存（几十 GB）时请求持续数十秒。orphans 清理会遍历全表媒体/压缩包并逐条判断源文件是否存在，再逐 key 扫 6 个缓存分片，10 万媒体就是几十万次目录调用。**方案**：先快速删除并异步统计，或直接返回“已开始清理”，进度走状态接口。

#### POST `/api/db/optimize`

- **流程**：`ensure_db_idle`（只看扫描）→ 统计前值 → `spawn_blocking(optimize)`：取 `read_gate` 写锁 → 关闭读池 → `VACUUM; ANALYZE; PRAGMA optimize; WAL checkpoint(TRUNCATE)` → 重开读池 → 统计后值。
- **响应**：`{ok,before_bytes,after_bytes,freed_bytes,duration_ms,db}`。
- **瓶颈（P2）**：
  1. VACUUM 期间所有 `db.read()` 阻塞在 `read_gate` 上，API 全面停顿（预期内，但没有提示/超时）。
  2. VACUUM 需要约 2× 数据库大小的临时磁盘；空间不足会失败并留下长事务。
  3. 只检查扫描，不检查压缩包解压/迁移/正在进行的写请求。
- **方案**：操作前检查磁盘余量并提示；VACUUM 改成 `VACUUM INTO` 后原子替换（减少锁持有），或放到启动时/空闲定时；前端显示“正在优化，请勿关闭”。

#### GET `/api/server`、POST `/api/app/open-browser`、POST `/api/app/restart`

- 均为内存/系统调用：`server_info` 读 Config + `ServerAccess`；`open_browser` 调 `ShellExecuteW`；`restart` 置原子标志。
- **响应**：服务器信息 / `{ok,url}` / `{ok,restarting}`。
- **瓶颈**：无。`open_browser` 在 async worker 上同步调 ShellExecute（通常 < 10 ms），可忽略。

---

### 3.9 迁移 / 更新（6 条）

#### POST `/api/migrate/preview`

- **入口**：`migrate_preview:2958` → `spawn_blocking`。
- **校验**：`source` 非空；`thumb_dir` 可选。
- **流程**：`migrate::preview` 探测旧库（`album.db/gallery.db/gally.db`）并统计；把 `target_base` 写入结果；找不到库 → 400。
- **响应**：`Preview`（数据库列表、缩略图数量、notes、scan_roots）。
- **瓶颈（P3）**：`count_files` 递归统计缩略图目录，外接盘/网络盘可能很慢；已在 blocking 池。

#### POST `/api/migrate/start`

- **校验**：`source` 非空且存在；`thumb_dir` 存在；`target` 绝对/相对均可，存在时必须为目录；`create_dir_all`；`migrate.running` 互斥（409）。
- **流程**：初始化状态 → `std::thread::spawn(migrate::run)` → 立即返回状态；后台打开目标 `gallery.db`（**第二个 Db 实例**，含 3 个只读连接）、导入、移动缩略图、更新状态。
- **响应**：`Status`。
- **瓶颈（P2）**：
  1. `migrate::run` 里 `let conn = target_db.conn();` 长期持有目标库写连接（`migrate.rs:1195`），与主服务的写请求争锁，迁移期间收藏/删除可能 `busy_timeout`。
  2. 目标库与当前库相同（默认）时，等于在同一文件上再开一套连接池，页缓存重复占用。
  3. `migrate_status` 用 `lock().unwrap()`，后台线程 panic 会毒化锁，后续请求 panic。
- **方案**：迁移期间把状态置为“只读维护模式”，或让迁移通过主 `Db` 写入；`migrate_status` 用 `unwrap_or_else(into_inner)`。

#### GET `/api/migrate/status`

- **流程**：`lock().unwrap().clone()`（含 notes/stats）。**响应**：`Status`。**瓶颈**：O(1)。

#### GET `/api/update/check`

- **流程**：`fetch_latest()`：新建 `reqwest::Client`（20 s 总超时）→ GitHub API → 解析 semver/资产 → `to_check`（当前版本比较、能否自更新、忙状态）。
- **错误**：非 2xx → 502（附状态码）。
- **响应**：`UpdateCheck`（current/latest/has_update/notes/asset/download_url/can_self_update/reason/busy_reason）。
- **瓶颈（P3）**：每次点击都新建 Client（TLS 配置 + 连接池）并直连 GitHub；无缓存、无 ETag，未认证 API 限额 60 次/小时，频繁点击会 403。**方案**：复用 `Client`（`OnceCell`）；结果缓存 10 分钟；403 时提示限流而非“网络失败”。

#### GET `/api/update/progress`、POST `/api/update/apply`

- `progress` 读内存；`apply` 置 `update_running` 原子锁，下载（8 次重试、连接 15 s/读 30 s）、校验 SHA-256、替换 exe、900 ms 后退出。
- **响应**：进度 / `{ok,restarting,version,target}`；忙 409、不支持 400、失败 502。
- **瓶颈**：下载为流式、有重试，设计合理；`apply` 期间服务仍可响应，但扫描/迁移/解压只做“忙检查”，没有强制暂停，替换 exe 时若仍有文件 IO 可能失败（已有重试/错误返回）。

---

## 4. 横向问题

### 4.1 写连接上的“只读”方法（P1）

`Db` 只有一个写连接 `Mutex<Connection>`。以下方法语义上是读，却走写连接，会和扫描批量提交、收藏、迁移互相排队：

| 方法 | 位置 | 主要调用方 |
|---|---|---|
| `media_by_path` | `db.rs:1161` | 扫描每个文件的 `prepare_media`（`scan.rs:1532`） |
| `media_name_alias` | `db.rs:1051` | 扫描每个变更文件 |
| `archive_by_id` | `db.rs:1301` | 扫描压缩包循环、`archive_cache_worker` |
| `archive_id_by_path` | `db.rs:2001` | 扫描压缩包循环（每个包 2 次） |
| `is_favorite` | `db.rs:1108` | 收藏接口 |
| `favorite_original_key` | `db.rs:1186` | 取消收藏 |
| `favorite_paths_for_original` | `db.rs:1198` | 取消收藏 |
| `all_media_paths` / `media_paths_under` | `db.rs:971/976` | 扫描清理、设置保存 |
| `archive_paths_query` | `db.rs:1256` | 扫描清理、设置保存 |
| `archive_entries_write` | `db.rs:1545` | 扫描阶段有意为之（读己之写） |

影响：默认 `scan_threads=1` 时问题被掩盖；一旦调到 2–16，N 条扫描线程会在这一把写锁上串行，探测阶段的并行度被抵消。扫描批量事务（256 行）提交期间，收藏/删除请求也会排队，最坏等 `busy_timeout=10 s`。

**方案**：除 `*_write` 特例外，全部改走 `self.read()`。需要逐处确认“读己之写”：扫描在 `upsert_media_batch` 提交后才生成缩略图（已提交，读池可见）；`archive_entries_write` 保留。改完后用 8 线程扫描 + 并发收藏做回归。

### 4.2 同步 DB / 文件 IO 跑在 async worker（P2）

以下 handler 在 async fn 里直接做 SQLite 或文件 IO，没有 `spawn_blocking`：

| Handler | 同步操作 |
|---|---|
| `summary` | `library_counts`（缓存未命中 2 条 SQL）、folder 聚合、`last_scan_at` |
| `months` | 全库聚合（146 ms @12.5 万） |
| `archive_detail` | 3–4 次读 + `is_cached` 文件读 |
| `archive_entries_page` | 存在性查询 + 分页查询 + 收藏子集 |
| `archive_cache_status` | 点查 + `.ready/.stats` 读 |
| `archive_cover` | 点查 + `tokio::fs::read`（异步，OK） |
| `set_media_favorite` / `delete_media_item` | 多次写事务 + `read_dir` 删缓存 |
| `set_archive_progress` | 两次写事务 |
| `put_settings` | `save`、`detect_ffmpeg`、`purge_scope_changes`、`set_meta` |
| `cache_measure` / `cache_clear` / `db_optimize` | `store_*` 多次 `set_meta` 写 |

`Db::read()` 内部是 `Condvar::wait`，**没有超时**。如果 3 个读连接都被慢查询占住，后续 handler 会直接阻塞 tokio worker；4 个 `/api/months` 并发就能让 4 核机器的 async 运行时停摆 ~150 ms。

**方案**：
- 把所有 SQL/文件操作搬进 `spawn_blocking`（注意 `rusqlite::Connection` 不是 `Sync`，Guard 不能跨 `.await`；在闭包内完成查询并返回 owned 数据）。
- 或者给 `Db` 提供 `async fn read_query(...)`，内部 `spawn_blocking` + 连接池信号量。
- 至少先处理 `months`、`summary`、`archive_detail`、`archive_entries_page` 这四条。

### 4.3 读池容量、超时与 panic（P2）

- `ReadPool::new(path, 3)`（`db.rs:363`）固定 3 个连接。列表 + 时间线 + 目录树 + 压缩包详情 + 缩略图元数据并发时，很容易全部占满；后续请求在 Condvar 上无限等待。
- `acquire()` 打开连接失败时直接 `panic!`（`db.rs:62`）；`inner.lock().expect("read pool poisoned")` 在任何一次 panic 后会让**所有后续读** panic。
- `db.read()` 先拿 `read_gate` 读锁，再拿池连接；VACUUM 取写锁，语义正确，但等待无超时。

**方案**：池大小可配置（4–8），或按 `min(8, cores)`；`acquire` 返回 `Result` 并把错误转成 503/500；`lock` 用 `unwrap_or_else(into_inner)`；给获取加超时（如 5 s）并返回 503，避免无限挂起。

### 4.4 缓存策略（P2）

| 缓存 | 位置 | 槽位 | TTL | 问题 |
|---|---|---|---|---|
| `counts_cache` | `state.rs:206` | 1 | 调用方传入 | `refresh_scan_counts` 用 900 ms TTL → 变更后可能返回旧值 |
| `timeline_cache` | `state.rs:226` | **1** | 5 s | 切换 view/folder 互相覆盖 |
| `tree_cache` | `state.rs:228` | **1** | 10 s | photos/archives 互相覆盖；key 无 roots 版本 |
| 缩略图 | 磁盘 | 每图每档 | immutable | 缺少按 LRU 的容量上限，只有“全清” |
| 压缩包解压 | 磁盘 | 每包 | 指纹失效 | 无容量上限/淘汰策略 |
| 更新检查 | 无 | — | — | 每次点击都打 GitHub |

**方案**：时间线/目录树改 8–16 条 LRU；计数值显式失效而不是靠 TTL；给缩略图/解压缓存加“总大小上限 + LRU 淘汰”（按 `last_access` 或扫描时按 mtime 清理），否则长期使用会无限增长。

### 4.5 扫描器（P1/P2）

1. **默认单线程**（`config.rs:139`）：5 万张照片 × 单张 30–80 ms（解码+缩放+编码+写盘）= 25–65 分钟。
2. **首扫全量生成缩略图**：`job.thumb = kind == "video" || mode != "original"`（`scan.rs:1123`），即使用户从不打开网格也要全部生成。建议“索引优先、缩略图后台补”，扫描完成即可浏览，缩略图按需/低优先级补齐。
3. **扫描前枚举整个缩略图缓存**（`ThumbCacheIndex::scan`，`scan.rs:1092`）：10 万文件要走一遍目录 + 存 `HashSet<PathBuf>`（约 10–20 MB），换取“每文件不 stat”。首次/缓存很大时这笔前置成本明显。
4. **清理阶段全量入内存**：`all_media_paths()` 返回 `(id,path,size,mtime,thumb_key,source,missing)`，50 万行约 150 MB；同时 `seen_media: HashSet<String>` 再存一份路径。两者叠加是进程峰值内存的主要来源。
5. **逐条删除**：`delete_media` 每条一个事务，`drop_cache_for_key` 每条 6 次 `read_dir`；移除 1 万条就是 1 万事务 + 6 万次目录遍历。
6. **压缩包循环每包 4–5 次写连接查询**：`archive_id_by_path` → `archive_by_id` → `upsert_archive` → `archive_id_by_path` → `archive_by_id`（`scan.rs:1179–1221`），1 万个包就是 5 万次串行查询。`upsert_archive` 可用 `RETURNING id` 一次拿到。
7. **每个文件都更新扫描状态**：`record_media_outcome` 每文件一次 Mutex + revision 自增；多线程时是热点。
8. **批量写入前克隆**：`flush_media_batch` 把 256 个 `MediaUpsert` 全量 `clone` 成 `Vec`（`scan.rs:729`），字符串重复分配。
9. **新压缩包封面在扫描阶段同步生成**：`ensure_scan_archive_cover` 会打开 ZIP、读首图、解码、缩放、编码（`scan.rs:311`），按 100–300 ms/包估算，1000 个新包就是 2–5 分钟；已有封面的包只做一次 `stat`，影响可控。

**方案（按收益）**：
- 默认线程改为 `min(4, available_parallelism)`，并在 UI 提示“机械盘建议 1–2”；
- 索引与缩略图解耦：扫描只做元数据 + 批量 upsert，缩略图进入独立低优先级队列（复用 `thumb_gate`），扫描状态分两个进度条；
- 清理改成“临时表 + 分批 DELETE”：把 `seen_media` 写入 `temp.seen(path)`，用 `DELETE FROM media WHERE ... AND path NOT IN (SELECT path FROM seen)` 分批执行；或按目录前缀分块处理；
- `upsert_archive ... RETURNING id`，删掉两次 `archive_id_by_path`；
- 状态更新按 100–200 ms 节流；
- 批量 upsert 直接消费 `Vec<PendingMedia>`，避免 clone。

### 4.6 压缩包读取（P1）

- `ZipFile::open` 读完整中央目录到 `Vec<ZipEntryMeta>`（`zip_read.rs:53`）；`entry(index)` 线性 `iter().find`（`zip_read.rs:69`）。
- `extract_archive` 对每个条目先 `zip.entry(idx)`，再 `extract_entry_to_file(idx)`（内部 `prepare_entry_read` 又 `entry(idx)`），即每条目 2 次 O(n) 查找 → 整体 O(n²)。
- `read_entry` 兜底同样每次 `ZipFile::open` + 线性查找；`serve_archive_entry` 在缓存未就绪时每张图都走这条路。
- `try_quick_archive_cover` 为了封面又开一次 ZIP、遍历全部条目计数；`index_zip` 再开一次；`ensure_archive_cover` 再开一次读条目。同一个包在扫描/索引阶段被解析 2–3 次。

**方案**：
- `entry()` 改 `self.entries.get(index as usize)`（ZIP 索引本身是 0..n-1 稠密），失败再二分；
- 新增 `extract_entry_meta(&ZipEntryMeta, ...)`，解压循环直接传引用，彻底去掉查找；
- `try_quick_archive_cover`/`index_zip`/封面生成共用一次 `ZipFile`；
- `serve_archive_entry` 加信号量，缓存未就绪时优先等待 `.ready` 而不是 60 路并发解析 ZIP；
- 单条读取上限改为可配置（默认 64 MB）。

### 4.7 静态资源（P3）

- `embedded_static` 用 `file.data.into_owned()`（`api.rs:480`），把 `Cow::Borrowed` 的静态资源复制到堆；每个未命中协商缓存的请求都复制一次（JS bundle 100–500 KB）。
- 磁盘模式用 `ServeDir`，没有为 `_nuxt/*` 设置 `immutable`；浏览器每次导航会发条件请求（304），增加往返。
- `spa_fallback` 每个 SPA 路由都 `tokio::fs::read(index.html)`，无内存缓存。

**方案**：`Cow::Borrowed` 用 `Bytes::from_static`，`Owned` 直接 `Body::from`；`ServeDir` 外套一层 `SetResponseHeader`，对 `_nuxt/` 设 1 年 immutable；`index.html` 缓存在 `OnceCell`（构建后不变）。

### 4.8 安全与健壮性（P2）

1. **`fs_list` 可浏览整机目录**：只校验目录存在，不限制在扫描根内；配合 `migrate_preview` 可以探测任意路径是否存在。
2. **`migrate_start.target` 任意路径**：会 `create_dir_all` 并可写入数据库/缩略图；建议限制在允许的根目录。
3. **登录无退避**：固定 350 ms，可并发爆破。
4. **缩略图宽度变体**：`w` 任意 64–2048，最多约 2000 份缓存/图，可被用来放大磁盘占用。
5. **panic/锁毒化**：`read_pool.acquire` 直接 panic；多处 `lock().unwrap()`（`put_settings`、`migrate_status`、`state.scan`）；`thumb_locks` 在 `generate` panic 时不会释放，后续同 key 请求会 80 ms 轮询到天荒地老。
6. **错误信息泄漏**：`ApiError` 把 SQLite/IO 原始错误直接回给客户端（含路径、SQL 片段）。
7. **无请求超时/限流**：`useApi` 没有 `AbortSignal`，后端也没有 per-request timeout；一个卡住的请求会永久占连接。
8. **无指标**：只有扫描分阶段耗时；没有 per-route 延迟直方图/慢查询日志，线上只能靠猜。建议加 `tower_http::trace` + 慢请求日志（>200 ms 记录路由、SQL 数、行数）。
9. **孤儿收藏键**：扫描清理只调 `delete_media`/`delete_archive`（`scan.rs:1274/1296`），不会删 `collection_items` 里的 `media:<path>` / `archive:<id>:<idx>`；文件消失后收藏键长期累积，`EXISTS`/收藏子集查询仍会命中这些死键。建议删除时同事务按 `item_key` 前缀清理，或加定期清理任务。

---

## 5. 优化清单（按优先级）

> 收益为基于实测/代码结构的估算；风险指改动可能引入的正确性/运维问题。所有条目都**不需要**先做 VACUUM 或调 SQLite 参数。

### P0（先做，1–2 天量级）

| ID | 方案 | 位置 | 预期收益 | 影响范围 | 风险 |
|---|---|---|---|---|---|
| A1 | 压缩包条目生成 512 px 缩略图，`/thumb` 返回缩略图，`ArchiveCard` 改用 `/thumb`；原图仅灯箱 `/file` | `api.rs:2137`、`thumbs.rs`、`ArchiveCard.vue:52` | 单页字节 ↓10–50×；解码 ↓5–20× | 压缩包书架/包内网格 | 首视 CPU；需缓存容量上限与失效（fingerprint+idx+spec） |
| A2 | `source=favorite` 首屏 `total` 复用 `favorite_count()`（无筛选时） | `api.rs:1042`、`db.rs:2039` | 174 ms → 4.3 ms（约 40×） | 收藏页首屏/刷新 | 有 folder/search/date 时必须回退 COUNT；口径需与去重一致 |

### P1（1–2 周量级）

| ID | 方案 | 位置 | 预期收益 | 影响范围 | 风险 |
|---|---|---|---|---|---|
| B1 | 压缩包条目增加 `sort_mtime`（0→-1）或表达式索引，默认排序改 `ORDER BY sort_mtime DESC, name, idx` | `db.rs:1744`、`1749` | 11.5 ms → 0.25 ms/页（约 40×） | 阅读页每页 | 需 ALTER/回填；0 值排序语义变化 |
| B2 | `ZipFile::entry` 改 O(1)/二分；解压循环传 `&ZipEntryMeta`，去掉二次查找 | `zip_read.rs:69`、`archive_cache.rs:369` | 大包解压 10–100× | 首次打开/预解压 | 索引稠密假设需兜底 |
| B3 | 设置范围清理改“标记 + 后台批量删除”，接口立即返回 | `api.rs:3595`、`scan.rs:182` | 分钟级 → 亚秒级 | 设置保存 | 后台进度/中断一致性 |
| B4 | 只读方法从写连接改读池（保留 `*_write` 特例） | `db.rs:1161/1301/2001/1108/1186/1198` | 扫描多线程不再自我串行；写锁等待下降 | 扫描/收藏/删除 | 读己之写需逐处确认 |
| B5 | 扫描默认线程 `min(4, cores)`；索引与缩略图解耦（先索引后可浏览） | `config.rs:139`、`scan.rs:1123` | SSD 2–4×；懒加载可近 10× | 全库扫描 | HDD 抖动、CPU 饱和、写锁竞争 |
| B6 | `thumb_gate` 2 → 4–6（或按核数自适应），视频单独限流 | `state.rs:264` | 冷首屏 2–3× | 所有网格 | 低配机负载升高 |
| B7 | 收藏副本去重改 `favorite_groups` 表 / 预计算 leader | `api.rs:819`、`db.rs:1600` 附近 | 列表深页 39 ms → ~1 ms | 收藏页 | 写路径复杂度、迁移 |
| B8 | `view=favorite` 改用 `favorite_flag` 列 + 复合索引 | `api.rs:832/1055` | 大库筛选/计数 5–20× | 图库收藏筛选 | 标志位同步（收藏/删除/扫描/迁移） |

### P2（按需，2–4 周量级）

| ID | 方案 | 位置 | 预期收益 | 影响范围 | 风险 |
|---|---|---|---|---|---|
| C1 | 同步 DB/FS 全部搬进 `spawn_blocking`（至少 summary/months/archive_detail/entries） | 见 4.2 | 尾延迟下降、避免 worker 饿死 | 全局 | 重构面大；Guard 不能跨 await |
| C2 | 读池 4–8 + 获取超时 + 失败返回 503；消除 `expect/panic` | `db.rs:47/62/363` | 并发吞吐、稳定性 | 所有读 | 内存/连接数 |
| C3 | 扫描清理改临时表/分批删除，流式处理路径 | `scan.rs:1248`、`db.rs:971` | 峰值内存 ↓100 MB+；清理 5–10× | 大库扫描 | 长事务、分批一致性 |
| C4 | 压缩包循环 `upsert ... RETURNING id`，去掉重复 `archive_id_by_path` | `scan.rs:1184–1201` | 每包省 2 次查询 | 压缩包扫描 | 无 |
| C5 | `serve_archive_entry` 加信号量；缓存未就绪时等待/占位 | `api.rs:2090` | 去掉 60 路 ZIP 并发 | 包内网格 | 等待策略影响首屏 |
| C6 | `archive_detail` 首次索引改后台任务 + 状态 | `api.rs:1872` | 打开大包不再白屏 | 压缩包详情 | 前端要处理 indexing |
| C7 | GET 去写：featured 仅首页计算；封面 404 只在原值为 true 时写 | `api.rs:1667/2063` | 读路径不再抢写锁 | 书架/封面 | 标记短暂不准 |
| C8 | 时间线/目录树缓存改 LRU（8–16），key 加 roots 版本 | `state.rs:226/228` | 命中率 2–5× | 视图切换 | 内存、失效 |
| C9 | 计数显式失效（收藏/删除/迁移后） | `state.rs:344` | 去掉最多 900 ms 陈旧 | 首页/收藏计数 | 无 |
| C10 | `cache/measure` orphans 改后台任务 + 先 SQL 筛候选 | `api.rs:3925` | 避免 HTTP 长挂 | 设置页 | 进度/取消 |
| C11 | `db_optimize` 检查磁盘余量、提示维护窗口；考虑 `VACUUM INTO` | `api.rs:3847`、`db.rs:801` | 降低停顿/失败风险 | 设置页 | 实现复杂度 |
| C12 | `fs_list`/`migrate target` 限制在允许根目录 | `api.rs:3229/3034` | 降低越权面 | 设置/迁移 | 兼容旧路径 |
| C13 | 登录失败退避 + 临时锁定 | `api.rs:584` | 抗爆破 | 鉴权 | 误锁正常用户 |
| C14 | `thumb_locks` 用 RAII guard；`read_pool` 去掉 panic | `thumbs.rs:249`、`db.rs:62` | 消除永久卡死/雪崩 | 缩略图/读 | 无 |
| C15 | 静态资源 `Bytes::from_static` + `_nuxt` immutable | `api.rs:480`、`router:405` | 省 memcpy、少 304 往返 | 首屏 | 无 |
| C16 | 扫描状态更新节流（100–200 ms） | `scan.rs:605` | 降低锁竞争 | 扫描 | 进度略滞后 |
| C17 | 搜索引入 FTS5 trigram（中文短词保留 LIKE 回退），或限制在当前目录/时间窗 | `api.rs:853` | 无命中 51 ms → <10 ms（12.5 万） | 全局搜索 | 写入成本、DB 增长、分词边界 |

### P3（打磨）

| ID | 方案 | 位置 | 预期收益 | 风险 |
|---|---|---|---|---|
| D1 | `months` 改 `substr(local_day,1,7)` + 缓存，或删除 | `api.rs:1450` | 146 ms → ~15 ms | 无（前端未用） |
| D2 | `recent` 改 `ORDER BY viewed_at DESC LIMIT 1` 或加自增列 | `db.rs:1985` | 1.3 ms → O(1) | 语义微调 |
| D3 | `update_check` 复用 Client + 10 分钟缓存 | `update.rs:660/695` | 少建连、抗 403 | 版本提示延迟 |
| D4 | 鉴权缓存 `auth_key`，仅临近过期时刷新 Cookie | `api.rs:537/558` | 每请求省约 10 µs | 密码变更失效 |
| D5 | `Config` 改 `Arc<Config>` 快照 | `state.rs:201` | 省每请求深克隆 | 保存时切换 |
| D6 | `w` 量化到固定档位 | `api.rs:2552` | 缓存碎片下降 | 前端取图尺寸变化 |
| D7 | 删除 `groups/recent` 空接口或返回 410 | `api.rs:1466/1470` | 减少认知负担 | 前端兼容 |
| D8 | 压缩包条目 width/height 回填（`update_archive_entry_size` 当前无调用方） | `db.rs:1938` | 卡片布局不依赖解码 | 首次读图成本 |

---

## 6. 实测数据与方法

### 6.1 方法

- 开发库 `devdata/gallery.db` 只有 13 条媒体，`EXPLAIN QUERY PLAN` 的形态会受极小统计信息影响（例如目录筛选会误选 mtime 索引）。因此另外构造了合成库：
  - 12.5 万媒体（600 个目录 + 1 个“老照片”目录 300 张）、3000 个压缩包、2 万条目的一个包、2 万条 `recent`；
  - 3 万收藏副本，3000 组、每组 10 条同 `size/width/height/mtime`、路径长度不同，用于去重复现；
  - 执行 `ANALYZE` 后测时。
- SQLite 3.53.1（Python 绑定），与应用内 rusqlite 0.43 自带版本同代；计划形态一致。
- 计时为单机、warm cache、重复 3–5 次取平均；绝对值受硬件影响，**看倍率不要看绝对值**。

### 6.2 结果

| 查询 | 规模 | 耗时 | 计划要点 |
|---|---|---|---|
| 默认照片列表首页 | 12.5 万 | 0.55 ms | `idx_media_source_mtime` |
| 目录树 Old 目录首页 | 12.5 万 | 1.45 ms | `idx_media_source_folder_mtime` + 临时排序（命中集 300） |
| 目录树 COUNT | 12.5 万 | 0.27 ms | 覆盖索引 |
| `summary` folder 聚合 | 12.5 万 | 0.37 ms | `idx_media_timeline_folder_day` 覆盖 |
| 搜索无命中 | 12.5 万 | **51.4 ms** | mtime 索引 + 逐行 `name LIKE` |
| 收藏副本首屏 COUNT | 3 万收藏 | **174 ms** | 覆盖索引 + 逐行相关子查询 + 临时排序 |
| 收藏副本第 10 页 | 3 万收藏 | 39.3 ms | 同上，offset 600 |
| `favorite_count` | 3 万收藏 | 4.3 ms | `idx_media_favorite_group` 覆盖 |
| `counts` 首页统计 | 12.5 万 | 27.2 ms | `idx_media_counts` 覆盖（仍扫 12.5 万索引项） |
| `months` | 12.5 万 | **146 ms** | 全索引扫 + 表达式分组 + 临时 B-Tree |
| 时间线 `GROUP BY local_day` | 12.5 万 | 17.6 ms | `idx_media_timeline_day` 覆盖 |
| 目录树 photos 分组 | 12.5 万 | 14.2 ms | `idx_media_source_folder_mtime` 覆盖 |
| 压缩包条目默认 mtime 排序 | 2 万条目 | **11.5 ms** | 任意索引 + 临时 B-Tree |
| 压缩包条目纯 `mtime DESC` | 2 万条目 | 0.25 ms | `idx_archive_entries_mtime`，仅最后一项排序 |
| 压缩包目录筛选首页 | 3000 包 | 0.69 ms | `idx_archives_missing_name` + 逐行 `path LIKE` |
| 压缩包目录筛选 COUNT | 3000 包 | 0.58 ms | `SCAN archives` |
| `recent` 最近压缩包 | 2 万行 | 1.28 ms | `SCAN recent` + 临时排序 |
| 深 offset 60000 | 12.5 万 | 3.59 ms | mtime 索引扫描 |

### 6.3 关键结论

- **索引不是主要矛盾**。默认列表、目录树、时间线都已经能走覆盖索引；真正贵的是“逐行相关子查询”“表达式排序”“全量路径入内存”“原图当缩略图”。
- **VACUUM 不解决问题**。它只整理页、缩小文件，不会把 174 ms 的去重 COUNT 变成 4 ms。
- **收藏页是唯一一个“数据量一上来就明显变慢”的列表**：COUNT 174 ms、深页 39 ms，且都随收藏数线性/超线性增长。

---

## 7. 建议的落地顺序

1. **第 1 步（P0，改动小、体感最强）**
   - A2：收藏首屏复用 `favorite_count()`；
   - A1：压缩包缩略图（先做 512 px + 磁盘缓存，前端切 `/thumb`）。
2. **第 2 步（P1，结构性但可控）**
   - B1 压缩包排序索引；B2 ZIP O(1) 查找 + 单次解析；
   - B4 只读方法改读池；B6 缩略图闸门；
   - B3 设置清理后台化。
3. **第 3 步（P1/P2，扫描体验）**
   - B5 索引/缩略图解耦 + 默认线程自适应；
   - C3 清理流式化；C4 压缩包循环去重查询。
4. **第 4 步（P2，稳定性与长期）**
   - C1 同步 IO 搬 blocking；C2 读池超时/错误化；C7 GET 去写；C8 LRU；
   - 缓存容量上限与 LRU 淘汰（缩略图/解压）。
5. **第 5 步（P3，打磨）**
   - 死接口清理、静态资源、鉴权缓存、`w` 量化、指标与慢请求日志。

**验收建议**（不写代码也能做）：
- 用 10 万级真实库，记录 `/api/photos`、`/api/archives/{id}/entries`、收藏首屏、`/api/months` 的 p50/p95；
- 用 `EXPLAIN QUERY PLAN` 确认 B1/B8 的新索引被命中；
- 扫描 1 万文件，记录 `collect_ms/media_ms/thumb_ms` 与峰值内存（任务管理器）；
- 冷缓存下清空 `cache/thumbs`，记录首屏 60 张图的完成时间；
- 并发 20 个 `/api/photos` + 20 个缩略图请求，观察是否出现 10 s 级等待（读池/写锁）。

---

## 附录 A：本次审计产生的临时文件

分析用的三个脚本与两个合成库只用于本次测量，已删除，不属于项目代码：

- `.audit_eqp.py`、`.audit_bench.py`、`.audit_fav.py`
- `%TEMP%/gallery_audit_bench.db`、`%TEMP%/gallery_audit_fav.db`

## 附录 B：一句话总结

**这个后端已经不缺索引，也不缺 keyset/批量/缓存这些“正确方向”；当前最贵的三件事是：把原图当缩略图、用相关子查询做收藏去重、用表达式排序压缩包条目。先把这三件改掉，再处理“写连接做读”和“扫描全量入内存”，收益会比继续加索引大得多。**
