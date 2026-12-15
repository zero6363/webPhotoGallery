# 相屿后端性能优化实施记录（第一轮）

> **最新决策（第五轮，2026-12-12 晚）**：用户确认第三轮的“浏览时按需生成缩略图”方向错误。现改为 **扫描期后台生成缩略图（默认开启）、浏览期只读缓存且缺图回退原图**；且**仅在图片加载模式为“缩略图”时生成图片缩略图，“原图”模式跳过**。第三轮第 5 节仅作历史记录，其懒生成结论已被第 9 节覆盖，勿再按“默认懒生成”理解当前代码。

- 日期：2026-12-12
- 基线：工作区 `HEAD 4339d86`（v1.1.8）+ 已有未提交改动；本轮在其上继续修改。
- 约束：按用户要求，**不修改压缩包网格加载原图的方案**（`ArchiveCard` 仍走 `/entries/{idx}/file`，`serve_archive_entry` 仍返回原图）。其余项按审计报告 r2 的 P0/P1/P2 选取低风险、可独立验证的部分实施。
- 验证：`cargo test` 33 passed / 2 ignored；debug 构建通过；用 `devdata` 副本做接口冒烟；用合成库做规模测量。

---

## 1. 已实施项

| 编号 | 优化 | 位置 | 做法 |
|---|---|---|---|
| A2 | 收藏首屏总数复用 `favorite_count()` | `api.rs` `photos_blocking` + `is_plain_favorite_query` | `source=favorite` 且无目录/搜索/时间/视图筛选时，`total` 直接取分组计数；有筛选回退原 COUNT |
| B1 | 压缩包条目排序走索引 | `db.rs` schema / `replace_archive_entries` / `archive_entries_page` / `archive_resume_position` | 新增 `sort_mtime`（mtime>0 取原值，否则 -1）；建升/降两条 `(archive_id,is_image,sort_mtime,name,idx)` 索引；删掉旧 `mtime` 索引；续读位置改用 `sort_mtime` |
| B2 | ZIP 条目查找 O(1)、解压去掉二次查找 | `zip_read.rs`、`archive_cache.rs` | `entry()` 先按位置取、失败再二分；新增 `extract_entry_meta_to_file`，解压循环传元数据，不再 `entry()` 两次 |
| B4 | 只读方法改走读连接池 | `db.rs` | `media_by_path`、`media_name_alias`、`archive_by_id`、`archive_id_by_path`、`is_favorite`、`favorite_original_key`、`favorite_paths_for_original`、`all_media_paths`/`archive_paths_query` 全部改 `self.read()`；`archive_entries_write` 保留写连接特例 |
| B6 | 缩略图并发闸门按核数 | `state.rs` | 第二轮收紧为 `cores` clamp 2–4，低配优先 |
| C2（部分） | 读池容量按核数 | `db.rs` | 第二轮收紧为 3–4 条只读连接 |
| C4 | 压缩包 upsert 返回 id | `db.rs` `upsert_archive`、`scan.rs` | `INSERT ... ON CONFLICT ... RETURNING id`，扫描循环去掉两次 `archive_id_by_path` |
| C7 | 去掉 GET 上的重复写库 | `api.rs` | `featured` 只第一页返回，缓存校准写库只第一页做；`cover_ready` 已为 0 时封面 404 不再写库。**同时保留 featured 在所有页的排除条件，避免第 2 页重复** |
| C8 | 时间线/目录树缓存改 LRU | `state.rs` `TimelineCache` | 单槽改为 8 条，按 key 命中，TTL 过期淘汰 |
| C9 | 计数显式失效 | `state.rs` | `refresh_scan_counts` 先重算再写缓存，去掉最多 900ms 的陈旧窗口 |
| C14 | 缩略图锁 RAII | `thumbs.rs` | `ThumbLockGuard` 在 Drop 时移除 key，`generate` panic 不再永久卡住；锁中毒用 `into_inner` |
| D1 | `months` 不再逐行 `datetime()` | `api.rs` | 先按 `local_day` 走覆盖索引分组，再在 Rust 合并成月，BTreeMap 倒序输出 |
| D3 | 更新检查复用 HTTP Client | `update.rs` | `OnceLock<reqwest::Client>`，避免每次点击新建连接池/TLS |
| C15 | 内嵌静态资源零拷贝 | `api.rs` | `Cow::Borrowed` 用 `Bytes::from_static`，不再整块 `into_owned()` |
| B5（部分） | 扫描默认线程 | `config.rs` | 第二轮恢复默认 1（低配/机械盘优先），设置页可调 1–16；未做“索引/缩略图解耦” |

---

## 2. 实测结果

### 2.1 压缩包条目分页（2 万条目）

| 场景 | 优化前 | 优化后 |
|---|---|---|
| 默认 `mtime desc` | 20.95 ms（临时 B-Tree） | **2.00 ms**（`idx_archive_entries_sort_desc`） |
| `mtime asc` | — | **2.03 ms**（`idx_archive_entries_sort_asc`） |
| 第 10 页（offset 600） | — | **2.37 ms** |
| `name desc` | 2.09 ms | 2.14 ms |
| `size desc` | — | 25.3 ms（合成库所有 size 相同，属最坏情况；真实包尺寸分散） |

执行计划确认：

```
SEARCH archive_entries USING INDEX idx_archive_entries_sort_desc (archive_id=? AND is_image=?)
SEARCH archive_entries USING INDEX idx_archive_entries_sort_asc  (archive_id=? AND is_image=?)
```

### 2.2 收藏首屏（3 万条、3000 组）

| 请求 | 结果 |
|---|---|
| `count=1`（首屏总数） | 17.82 ms，total=3000 |
| `count=0`（跳过总数） | 12.29 ms，total=-1 |
| 总数部分净成本 | **约 5.5 ms**（此前 SQL 层 174 ms） |

第 10 页（offset 600）仍为 86.85 ms，属于尚未实施的“收藏去重表/预计算 leader”项。

### 2.3 大库读路径（12.5 万媒体）

| 接口 | 耗时 |
|---|---|
| `/api/months` | 98.1 ms → **25.9 ms**（3.8×） |
| `/api/photos?limit=60&count=1` | 12.9 ms（其中 COUNT 约 10 ms） |
| `/api/photos?limit=60&count=0` | 3.0–3.1 ms |
| `/api/tree` | 5.2–5.8 ms（58 KB JSON） |
| `/api/timeline` | 1.2–1.4 ms（缓存命中） |
| `/api/summary` | 0.5 ms（启动时已算好计数） |

### 2.4 功能验证

- `devdata` 副本启动后：`/api/summary`、`/api/photos`、`/api/tree`、`/api/months`、`/api/archives`、`/api/archives/1/entries`、`/api/settings` 均 200。
- 收藏全链路：收藏 → `summary.favorites=1` → `source=favorite` 列表 total=1 → 取消 → 归零，计数立即生效。
- 多压缩包分页：5 个压缩包、recent=3，第 1 页 featured=3、items 1/2；第 2 页 items 2/4；第 3 页 4/5；featured 不再重复。
- `sort_mtime` 迁移：旧库补列后两行 `mtime=0` 均回填为 `-1`；旧 `idx_archive_entries_mtime` 已删除，新升/降索引创建成功。
- 缩略图：`w=320` 返回 `image/jpeg`，32 KB，`immutable` 缓存头正常。
- 设置保存：`PUT /api/settings` 仅改 page_size，`pruned=0`，未触发范围清理。

---

## 3. 改动文件

| 文件 | 改动 |
|---|---|
| `server/src/api.rs` | 收藏总数复用；featured 写库门控；封面 404 写库门控；`months` 按 `local_day` 分组；静态资源零拷贝；summary/months/entries/cache-status 搬 blocking；范围清理放 blocking |
| `server/src/db.rs` | `sort_mtime` 列/回填/两条方向索引；分页与续读排序；只读方法改读池；`upsert_archive` 返回 id；批量删除/分页路径读取；读池 3–4；新增回归测试 |
| `server/src/state.rs` | 缩略图闸门按核数；LRU 缓存；计数显式重算 |
| `server/src/scan.rs` | 压缩包循环使用 `upsert_archive` 返回的 id；范围清理批量删除；扫描清理按 id 分页读取 |
| `server/src/zip_read.rs` | `entry()` O(1)+二分；`extract_entry_meta_to_file` |
| `server/src/thumbs.rs` | `ThumbLockGuard` RAII；`drop_cache_for_keys` 按前缀批量清理缩略图 |
| `server/src/config.rs` | 扫描线程默认值 |
| `server/src/update.rs` | 复用 `reqwest::Client` |

---

## 4. 第二轮（低配优化）

| 项 | 改动 | 位置 |
|---|---|---|
| 扫描线程 | 默认恢复为 1；低配/机械盘不并行探测 | `config.rs` |
| 并发额度 | 缩略图闸门 2–4、读池 3–4，避免双核机同时解码/查询过多 | `state.rs`、`db.rs` |
| 范围清理批量化 | `delete_media_batch` / `delete_archive_batch` 每 500 条一个事务；`drop_cache_for_keys` 按 key 前两位分组，每个前缀目录只 `read_dir` 一次 | `db.rs`、`thumbs.rs`、`scan.rs` |
| 清理不占 async worker | `put_settings` 的 `purge_scope_changes` 放入 `spawn_blocking` | `api.rs` |
| 扫描清理分页 | 新增 `media_paths_page` / `media_paths_under_page`，按 id 每 1000 条读取，不再一次性装全库路径 | `db.rs`、`scan.rs` |
| 剩余同步接口搬 blocking | `summary`、`months`、`archive_entries_page`、`archive_cache_status` | `api.rs` |

验证（devdata 副本）：

- 关闭扫描根的照片后保存：`pruned_media=12`，缩略图文件 38→26，临时路径索引清空，原 `devdata` 路径记录保留（符合“旧导入数据不误删”语义）。
- 恢复后整库扫描：`added=13`、`errors=0`、`threads=1`。
- 删除一张源图再扫描：`removed=1`、`errors=0`，分页清理路径生效。
- `summary`/`months`/`archive_entries_page`/`archive_cache_status` 均 200。

---

## 5. 第三轮（扫描与缩略图解耦）

### 5.1 改动

| 项 | 改动 | 位置 |
|---|---|---|
| 扫描不再预生成缩略图 | 新增 `scan_prewarm_thumbs`（默认 `false`）：扫描只探测元数据、写索引，图片缩略图与视频封面在网格/时间线请求时按需生成 | `config.rs`、`scan.rs` |
| 扫描进度语义 | 新增 `thumb_lazy` 状态位；lazy 时 `thumb_total=0`，弹窗不再显示空的缩略图进度，改为“只建索引 · 缩略图与视频封面在浏览时按需生成” | `state.rs`、`scan.rs`、`ScanModal.vue`、`useScan.ts` |
| 设置项 | 设置 → 扫描新增“扫描时预生成缩略图”开关，默认关闭；接口 `GET/PUT /api/settings` 增加 `scan_prewarm_thumbs` 字段 | `SettingsPanel.vue`、`api.rs` |
| 收藏筛选视图总数 | 主图库 `view=favorite` 的总数改为从收藏键反向 join 媒体，替代对全库逐行 `EXISTS`；再加 30 秒缓存，并在收藏/删除/扫描后主动失效 | `db.rs`（`favorite_library_count`）、`api.rs`、`state.rs` |
| 前端产物 | `web/.output/public` 已重新构建并嵌入 debug 产物 | `web/` |

### 5.2 实测

扫描 80 张 12MP JPEG（共 496 MB，单线程、`gallery_image_mode=thumb`）：

| 场景 | 总耗时 | media 阶段 | 其中缩略图 | 落盘缩略图 |
|---|---|---|---|---|
| 预生成开启（旧行为） | **38.0 s** | 37.8 s | 36.1 s（95%） | 80 |
| 预生成关闭（新默认） | **1.3 s** | 1.08 s | 0 | 0 |

即首扫 **约 29×** 提速；缩略图原本占扫描时间的 95%。按同一比例，5000 张 12MP 的首扫从约 40 分钟降到约 1.5 分钟。

懒加载代价（同一批 12MP 图，冷缓存）：

| 场景 | 耗时 |
|---|---|
| 单张按需生成（grid 1024） | 约 0.45 s |
| 单张按需生成（`w=320`） | 约 0.29 s |
| 首屏 12 张并发（闸门 4） | 1.51 s（串行 5.45 s） |
| 已缓存读取 | 2.3–2.8 ms |

收藏筛选视图总数（12.5 万媒体 / 6000 条收藏）：

| 实现 | 耗时 |
|---|---|
| 旧：`COUNT(*)` + 逐行 `EXISTS` | 112 ms（SQL） |
| 新：收藏键反向 join | 34.6 ms（SQL） |
| 新 + 30 秒缓存（HTTP 实测） | **8.0 ms**（首次 32 ms） |

### 5.3 验证

- `cargo test`：**34 passed / 0 failed / 2 ignored**（新增 `favorite_library_count` 回归用例：只计图库记录、忽略缺失记录与收藏副本、重复收藏不翻倍）。
- `cargo build` 通过；`npm run build` 通过，`web/.output/public` 已更新。
- devdata 副本（默认 lazy）：`added=13`、`errors=0`、`thumb_total=0`、`thumb_lazy=true`，完成后消息为“缩略图未预生成，浏览时按需生成”；随后请求 `/api/media/{id}/thumb` 返回 200（108 KB），缓存文件 27→28。
- 压缩包链路：书架 2 个包、封面 200；打开详情后条目 2/2，分页正常。
- 设置回环：`scan_prewarm_thumbs` false → true → false 均正确持久化；`scan_threads` 仍为 1。

### 5.4 取舍与风险

- **首扫换首屏**：关闭预生成后，首次浏览某批新照片时逐张生成，12 张首屏约 1.5 s（4 并发、本机 CPU）；已看过的图片走缓存（2–3 ms）。按需生成的并发由 `thumb_gate`（2–4）限制，与 `scan_threads` 无关；想更快只能调闸门上限。
- **视频封面**：lazy 模式下首次滚动到视频会触发 ffmpeg（每张数百毫秒到数秒）；没有 ffmpeg 时仍按原有逻辑失败并提示。
- **压缩包封面仍在扫描期生成**：书架需要封面，`/api/archives/{id}/cover` 设计上只读缓存、按需不生成。因此 1000 个新压缩包仍会在扫描阶段花几分钟做封面；这是本轮刻意保留的边界。
- **收藏筛选总数缓存**：30 秒 TTL + 收藏/删除/扫描后主动失效，本进程内的变更都会立即生效；不存在跨进程写库的场景。
- 回滚：本轮改动集中在 6 个后端文件 + 3 个前端文件；关闭开关即可回到旧的“扫描期预生成”行为，数据库无新增列/索引。

---

## 6. 第四轮（收尾：剩余同步接口与前端产物）

### 6.1 改动

| 项 | 改动 | 位置 |
|---|---|---|
| 统一 blocking 入口 | 新增 `run_db_blocking(state, f)`：把同步 DB/FS 操作从 tokio 的 async worker 挪到 blocking 池，并统一处理 `JoinError` | `api.rs` |
| 压缩包详情 | `archive_detail` 的读库、首次 `index_zip`、进度与续读位置合并为一次 blocking；`touch_recent` 仍保持独立旁路，避免扫描写锁拖住详情响应 | `api.rs` |
| 写路径 | `set_archive_progress`、`set_media_favorite`、`set_archive_entry_favorite`、`delete_media_item`、`delete_archive_item` 的 DB 读写、`index_media_file`、缩略图/文件清理与 `refresh_scan_counts()` 整体搬入 blocking；回滚链（删除副本、还原收藏标记）语义保持不变 | `api.rs` |
| 前端产物修正 | 之前用 `npm run build`（`nuxt build`）只产 `_nuxt` 资源、不产 `index.html`，`pick_static_dir` / `rust-embed` 都找不到 SPA 壳；按 README 改用 `npm run generate`，生成 `index.html`、`200.html`、`404.html` 及 8 个路由 HTML | `web/.output/public` |
| 交付产物 | `cargo build`（debug）重新嵌入新前端，输出 `output/相屿-debug-1.1.8.exe` | `desktop/`、`output/` |

低配相关默认值未变：`scan_threads=1`（设置页回读确认）、缩略图闸门 2–4、读池 3–4、`scan_prewarm_thumbs=false`（设置页回读确认）。

### 6.2 验证

- `cargo build`（server / desktop）通过；`cargo test` **34 passed / 0 failed / 2 ignored**；`git diff --check` 通过。环境未装 rustfmt 组件，`cargo fmt --check` 不可用，格式靠编译与 diff 检查兜底。
- `npm run generate` 通过（Build complete in 29.8s，Prerendered 8 routes）；`web/.output/public/index.html` 存在（4108 B），`_nuxt` 内含「扫描时预生成缩略图」「缩略图与视频封面在浏览时按需生成」新文案。
- 独立 devdata 副本 + 实际 `gallery-server.exe` 回归（端口 55124）：`/` 200（4108 B）、`/_nuxt/CVYtttQB.js` 200（327 KB）；`summary`/`months`/`photos`/`photos?view=favorite`/`tree`/`timeline`/`archives`/`settings`/`scan/status`/`archives/{id}`/`entries`/`cache/status` 全部 200，常规接口 1–3 ms；`progress`、媒体收藏开关、压缩包条目收藏开关、媒体删除、压缩包删除均 200，计数随之正确变化（13→12→11 张、压缩包 1→0）。
- 交付 exe 二进制内确认含有 `_nuxt/CVYtttQB.js` 与两处新文案，说明嵌入的是本轮前端而非旧页面。

---

## 7. 未实施 / 建议下一轮

| 编号 | 项 | 原因 |
|---|---|---|
| A1 | 压缩包网格缩略图 | 用户明确要求不改 |
| B3 | 设置保存的范围清理后台化 | 第二轮已批量化并把清理放进 blocking 池，但请求仍会等待清理完成；真正的后台任务/进度还需清理状态机 |
| B5 | ~~索引与缩略图解耦（懒生成）~~ | 第三轮已实现（`scan_prewarm_thumbs`，默认懒生成）；压缩包封面仍留在扫描期 |
| B7 | 收藏去重 `favorite_groups` 表 | 3 万收藏实测：首屏 2.8 ms、keyset 第 10 页 3.3 ms、深 offset 25.7 ms；`COUNT` 已由 `favorite_count()` 覆盖。**暂不值得**为它加表与多写路径维护 |
| B8 | `favorite_flag` 列 | `view=favorite` 的 `COUNT` 已用反向 join + 缓存降到 8 ms（12.5 万库），列表仅 1.4 ms；加列仍需改收藏/删除/扫描/迁移四处，收益不足 |
| C1 | 同步 DB/FS 全面搬 `spawn_blocking` | 第四轮已覆盖 `archive_detail` 与收藏/删除写路径；其余 GET 上剩余的同步调用多为单次轻量读（<1 ms），收益不足，遇到慢路径再搬 |
| C3 | 扫描清理流式/临时表 | 第二轮已把媒体清理改按 id 分页（每页 1000），但 `seen_media` 仍保存本次扫描到的全部路径；彻底去掉需 DB 标记/临时表 |
| C5 | `serve_archive_entry` 并发闸门 | 与“压缩包原图”方案相邻，暂不动 |
| C6 | 详情首次索引后台化 | 需要前端处理 indexing 状态 |
| C10/C11 | 缓存统计后台化、VACUUM 保护 | 运维向，改动独立 |
| C12/C13 | `fs_list`/登录退避 | 安全向，需产品确认边界 |
| C16/C17 | 状态节流、搜索 FTS | 前者收益局部，后者引入写入成本 |

---

## 8. 风险与回滚

- **扫描默认线程 1**：低配/机械盘优先；需要更快的机器可在设置页调到 2–16。
- **`sort_mtime` 双索引**：数据库会增大，压缩包首次/重建索引的写入略慢；换来阅读页每页 10× 提升。回滚需删两条索引并恢复旧 `mtime` 索引。
- **`counts` 强制重算**：收藏/删除后多约 30 ms（12.5 万库），换取计数立即准确；如不可接受，可改回 TTL + 单独失效标记。
- **缩略图闸门 2–4**：低配机冷首屏可能比 6 并发慢一些，但 CPU/IO 峰值更可控；可按机器再调。
- **`months` 口径**：仍按本地日期；时区变化时启动回填 `local_day`，结果与旧实现一致。
- 回滚方式：改动集中在 9 个文件，可按文件回退；数据库新增列/索引为向后兼容（旧代码不认识 `sort_mtime`，但不会报错）。

---

## 9. 第五轮（纠正缩略图方向：扫描期生成、浏览期回退）

### 9.1 用户决策

第三轮把缩略图改为“浏览时按需生成”，实测首扫 29× 提速，但用户反馈**浏览加载很慢**。明确要求：**优先保障浏览**——缩略图在扫描期后台慢慢生成，浏览期不生成；浏览若没有缩略图就回退原图。补充前提：**仅当图片加载模式为“缩略图”时生成图片缩略图，“原图”模式跳过**（视频封面是视频卡片显示所必需，仍随扫描生成）。

### 9.2 改动

| 项 | 改动 | 位置 |
|---|---|---|
| 默认值反转 | `scan_prewarm_thumbs` 默认 `false` → `true`，且 `#[serde(default)]` → `#[serde(default = "default_true")]`（旧配置文件缺字段时也按开启处理） | `config.rs` |
| 扫描期生成语义 | 更新注释与进度文案；缩略图模式生成图片缩略图，原图模式跳过（`thumb_image_total=0`）；视频封面仍生成 | `scan.rs` |
| 浏览期零生成 | `serve_thumb` 只查缓存：命中走 ETag/immutable；未命中**不再** `ensure_thumb`、不占 `thumb_gate`，直接回退原图 | `api.rs` |
| 档位回退 | 前端 `srcset` 请求 `grid-320/640/1024`，而扫描期只生成基础档 `grid`；精确档缺失时先退到基础档缩略图（仍远小于原图），彻底缺失才回原图，避免浏览退化成全量原图 | `api.rs` |
| 原图兜底 | 新增 `serve_original_for_thumb`，用 `ServeFile` 支持 Range/MIME，`Cache-Control: private, max-age=3600`（不用 immutable，便于日后补齐缩略图后刷新） | `api.rs` |
| 前端 | 设置默认 `true`、开关文案改为“优先浏览、扫描期后台生成、缺图回退原图”；扫描弹窗文案同步 | `SettingsPanel.vue`、`ScanModal.vue` |

### 9.3 与第三轮的关系

- 第三轮第 5 节的实测数据（首扫 38 s → 1.3 s、按需生成 0.45 s/张）**仍是准确的对照数据**，说明两种取舍的性能边界；但默认策略已按用户决策反转回“扫描期生成”。
- `scan_prewarm_thumbs` 字段保留：设为 `false` 时回到“只建索引 + 浏览回退原图”，但浏览期**不会**再生成缩略图（与第三轮不同）。
- `thumb_lazy` 状态位保留：表示“关闭预生成”，提示改为“未命中缩略图浏览时回退原图”。

### 9.4 验证

路径隔离的 devdata 副本（DB 与 config 内路径全部改到副本，不动原始 devdata）：

- 默认配置回读：`scan_prewarm_thumbs=true`、`scan_threads=1`、`gallery_image_mode=thumb`。
- **缩略图模式扫描**：清空缩略图缓存后扫描，`thumb_total=13`、`thumb_done=13`、`thumb_skipped=false`、`thumb_lazy=false`，完成后消息“缩略图与视频封面 13/13（失败 0）”，落盘缓存 1→14。
- **浏览缓存命中**：`GET /api/media/{id}/thumb?w=640` 返回 200 `image/jpeg`、`cache-control: private, max-age=31536000, immutable`，110 KB。
- **浏览缺图回退原图**：删掉某张图的 `grid` 缓存后请求其 `/thumb?w=640`，返回 200 `image/png`（原图 14159 B）、`cache-control: private, max-age=3600`；缓存文件数保持 12 不变，**证明浏览期没有重新生成缩略图**。
- **原图模式扫描**：设为 `gallery_image_mode=original`、清空缓存后重扫，`thumb_total=0`、`thumb_skipped=true`、`thumb_lazy=false`，消息“原图模式跳过图片缩略图”，落盘缓存 0。
- `cargo build`（server + desktop）通过；`cargo test` 34 passed / 0 failed / 2 ignored；`npm run generate` 通过（8 routes）；`git diff --check` 通过。
- 交付 exe `output/相屿-debug-1.1.9.exe`，二进制内确认含新文案“扫描期后台生成，浏览只读缓存、缺图回退原图”。

### 9.5 取舍

- 浏览速度优先：常规浏览只读扫描期缓存（2–3 ms），无生成开销；缓存缺失时回退原图（可能较大），但**不会阻塞在请求上做解码**。
- 首扫成本回到“扫描期生成”：12MP 大图首扫会明显变慢（第三轮实测 80 张约 38 s），这是用户为浏览流畅接受的成本；扫描在后台进行，不占用浏览请求。
- `thumb_gate` 现在无调用方（浏览期不再生成），保留字段不影响运行；如需彻底清理可在后续版本移除。
- 档位回退：前端 `srcset` 的 320/640 在缺精确档时返回基础档（默认 1024）缩略图，仍远小于原图；彻底无缓存才回原图。

---

## 10. 修复：关闭压缩包扫描的扫描根仍出现在书架目录树

### 10.1 问题

用户反馈：有的扫描路径没有开启压缩包扫描，但压缩包目录路径里仍能看到该扫描路径。

根因：`server/src/api.rs::tree_blocking` 里 `roots` 直接用 `cfg.scan_roots`（全部扫描根），`build_tree` 会把每个根都建成节点；archives 分支又不过滤压缩包记录所属根。所以即使某根 `archives=false`，它和它下面的旧压缩包仍会出现在书架目录树。

### 10.2 改动

| 项 | 做法 | 位置 |
|---|---|---|
| 根节点过滤 | archives 树的 `roots` 只保留 `cfg.scan_options_for(root).archives == true` 的扫描根 | `api.rs` `tree_blocking` |
| 记录过滤 | archives 分支遍历压缩包记录时，用 `scan_option_for_scope(path)` 判断该路径所属根是否开启压缩包，关闭则跳过（覆盖“已关但尚未重扫、旧记录还在”的情况） | `api.rs` `tree_blocking` |
| 缓存失效 | tree 缓存 key 追加“各扫描根压缩包开关”指纹，保存设置改开关后即使未重扫（`last_scan_at` 不变）也立即刷新 | `api.rs` `tree_blocking` |

### 10.3 验证

双扫描根副本（rootA 开压缩包、rootB 关压缩包，各放一个压缩包记录）：

- 修复后 `/api/tree?library=archives`：只含 `rootA`（count=1），`rootB` 不再出现，total=1；`/api/tree?library=photos`：rootA、rootB 都正常显示。
- 通过保存设置把 rootA 也关闭压缩包（不重扫）：再请求 archive 树立即变 total=0，证明缓存指纹失效生效。
- `cargo test` 34 passed / 2 ignored；`git diff --check` 通过。
- 交付 `output/相屿-debug-1.1.10.exe`（本轮只改后端，前端产物沿用第 9 轮 `npm run generate` 结果）。
