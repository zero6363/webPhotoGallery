# 相屿后端接口性能审计（v1.1.8）

- 日期：2026-12-12
- 范围：`server/src/api.rs` 全部路由，以及 `db.rs`、`state.rs`、`scan.rs`、`archive_cache.rs`、`thumbs.rs`、`auth.rs`、`update.rs`、`migrate.rs`
- 目标：逐组说明现有实现、真实成本、可优化方案和优先级
- 说明：本轮只做审计和方案，没有修改后端代码

## 0. 结论摘要

先给结论：

1. **后端不是“完全没优化”**，已经落地了 keyset 分页、首屏才精确 count、照片/时间线/目录树放入 `spawn_blocking`、时间线 5 秒缓存、目录树 10 秒缓存、按需统计数据库和缓存大小、缩略图配置缓存、扫描未变复用、批量写入、压缩包缓存命名等。问题在于**优化分布不均**，几个真正高频的路径仍然是全表扫描或 N+1。
2. **最值得先改的不是 SQLite 参数，而是查询形态**。目录树模式下的文件夹筛选 `(folder = ? OR folder LIKE ?)` 在 SQLite 里没有命中 folder 索引，会退化成扫描整段 `source/missing`；这是“打开文件夹慢、浏览一半后再往下加载很久、硬盘随机读”的最直接嫌疑。
3. **所有读请求共用一个只读连接**。照片列表、时间线、目录树、缩略图元数据、压缩包条目、设置页缓存统计，全部在 `Db::read()` 的同一个 Mutex 后面排队。一个慢聚合会阻塞所有缩略图和列表请求。这是架构级 head-of-line blocking。
4. **设置页有时慢，不一定是 `/api/settings` 慢**。`/api/settings` 读的是内存里的 Config 和缓存的 ffmpeg 信息，不读磁盘；但设置页的 `loading` 同时等待 `/api/cache`。`/api/cache` 会做 10 次 `get_meta`，而 `get_meta` 用的是**写连接**，扫描或压缩包索引写入时会排队，最坏等到 `busy_timeout=10s`。
5. **压缩包缓存状态接口在每个轮询周期遍历整个缓存目录**。`/api/archives/{id}/cache/status` 调 `archive_cache::cache_info`，内部 `WalkDir` 枚举目录并逐文件 `metadata`。缓存越多越慢，前端每 550ms 轮询一次，形成 O(轮询次数 × 文件数) 的磁盘随机读，这和你之前“浏览一半后一直听到硬盘随机读”的现象高度吻合。
6. **收藏/取消收藏/删除接口在返回前会同步重算全库 counts 和 favorite_count**。`state.refresh_scan_counts()` 会 `COUNT` 全媒体表并按 `size,width,height,mtime` 分组统计收藏。数据量大时，第一次收藏或取消收藏的等待感会很明显。
7. **压缩包列表是典型 N+1**。每张卡片分别查 `progress_for`、`archive_preview_entries`、`archive_entry_dimensions`，再做一次 ready 标记文件检查。50 张卡片就是上百次数据库/文件操作，且都排在同一个读连接上。
8. **收藏视图的去重子查询是逐行相关子查询**。`id = (SELECT ... ORDER BY length(path) DESC, id LIMIT 1)` 会对候选行逐行执行，再叠加临时排序；收藏越多越慢。

## 1. 为什么“读取设置”有时很慢

### 1.1 先排除一个误解：`/api/settings` 本身不读磁盘

`settings_view` 只做这些事：

- 从 `state.config`（`RwLock<Config>`）克隆当前配置；
- 从 `state.ffmpeg_path()`、`state.ffmpeg_version()` 读内存缓存；
- 把配置序列化成 JSON。

`Config` 在启动时加载，保存时写回；`ffmpeg` 路径和版本在启动/保存时写入 `AppState`。所以**正常读取设置不会重新解析 config.json，也不会重新执行 `ffmpeg -version`**。

`detect_ffmpeg` 也已经是“配置里保存了路径就只认这个路径”，只有路径为空时才扫描 PATH 和常见安装位置；`ffmpeg_cached_version` 只有路径变化或从未记录时才执行 `-version`。这部分之前要求的“保存过就不再读系统”已经生效。

### 1.2 真正等待的是 `/api/cache`

设置页加载逻辑在 `SettingsPanel.vue`：

```ts
await Promise.all([
  load(),          // /api/settings
  loadCache(),     // /api/cache
  loadServerInfo() // /api/server
])
```

三个请求全部完成，页面的 loading 才结束。`/api/settings` 和 `/api/server` 都很快，问题在 `/api/cache`：

`cache_info_json` 会读：

- `cache_image_bytes`
- `cache_archive_bytes`
- `cache_measured_at`
- `db_stats_measured_at`
- `db_stats_file_bytes`
- `db_stats_free_bytes`
- `db_stats_page_size`
- `db_stats_page_count`
- `db_stats_freelist_count`
- `db_stats_media_count`

共 10 个 meta key。每个 `get_meta` 都是一次独立的：

```rust
let conn = self.conn.lock().ok()?;
conn.query_row("SELECT value FROM meta WHERE key = ?1", ...)
```

`self.conn` 是**写连接**。扫描批量提交、压缩包索引、迁移导入、收藏落库都会占用这个连接。SQLite 的 `busy_timeout` 是 10 秒，所以设置页可能出现：

- 平时 20~50ms；
- 扫描/解压/索引写入时，某个 `get_meta` 等待几十毫秒到数百毫秒；
- 极端情况下连续排队，loading 看起来“卡住很久”；
- 数据越多、写事务越大，等待越明显。

这解释了为什么“有时候”慢，而不是每次都慢。

### 1.3 修复方案

按收益从高到低：

1. **增加 `get_meta_many(keys) -> HashMap`**，用只读连接一次 `SELECT key,value FROM meta WHERE key IN (...)` 取完 10 个值。`cache_info_json` 和 `cached_db_stats_json` 只调用一次。
2. **所有只读 meta 查询都走 `read()`，不要走写连接**。`get_meta`、`cached_cache_bytes`、`db_stats_measured_at` 都是读操作，没有理由抢写锁。
3. **设置页不要把缓存卡片和基础设置绑在同一个 loading 上**。`load()` 先渲染设置表单，`loadCache()` 独立 loading；缓存查询慢不应该阻塞整个页面。
4. **给 `api()` 加超时**（例如 10~15 秒）。现在 `useApi` 没有 `AbortSignal`，任何一个请求卡住，页面就会无限等。
5. 可选：把 `cache_info` 的已统计值缓存到 `AppState` 内存，保存/清理时更新，读取时零 DB。

### 1.4 保存设置慢是另一个问题

`put_settings` 里有：

```rust
let (media_removed, archives_removed) =
    scan::purge_scope_changes(&state, &old_cfg, &cfg);
```

`purge_scope_changes` 不管本次改的是不是扫描范围，都会：

- `all_media_paths()` 把全库媒体路径加载进内存；
- 逐条计算旧/新 scope；
- 需要删除时逐条 `delete_media`，每条都是一次写事务，并逐条删缩略图；
- 压缩包还要逐个 `drop_archive_cache`，内部会遍历缓存目录算大小、删目录、删缩略图。

所以“保存设置”在大库上可能比“读取设置”慢得多。修复：

- 先比较 `old_cfg.scan_roots`、`scan_root_options`、`scan_photos`、`scan_archives` 是否真的变化；没变直接跳过整个 purge。
- 需要删除时按目录前缀做批量 SQL（`DELETE FROM media WHERE path = ? OR path LIKE ?`），缩略图按 key 批量删，放在一个事务里。
- 压缩包缓存删除放到后台任务，先返回保存成功，再异步清理。

## 2. 数据库大是不是主因？

**文件大小会放大问题，但不是根因。**

SQLite 的 B-Tree 查询成本主要取决于：

- 是否命中索引；
- 扫描了多少行/页；
- 是否需要临时 B-Tree 排序或分组；
- 是否有 N+1；
- 读连接是否被长查询占住。

当前执行计划里最关键的几条（用开发库 `devdata/gallery.db` 复现，库只有十几条媒体，计划形态与数据量无关）：

| 查询 | 当前计划 | 说明 |
|---|---|---|
| `counts()` 照片/视频统计 | `SCAN media` | 没有覆盖 `source/missing/kind/is_live` 的索引，统计全表 |
| 目录树模式文件夹列表 | `SEARCH media USING INDEX idx_media_source_mtime (source=? AND missing=?)` | 只用了 source/missing，folder 条件在结果集上过滤，等于扫全库 |
| 文件夹搜索 `name LIKE '%x%'` | 同上，走 source/mtime 索引后过滤 | 前导通配符无法用普通索引，扫全库 |
| 文件夹汇总 `summary?folder=...&tree=1` | `SCAN media` | 每个文件夹统计都扫全表 |
| 收藏数量 `favorite_count` | `SEARCH media USING INDEX idx_media_source_size` + `USE TEMP B-TREE FOR GROUP BY` | 扫全部收藏并临时分组 |
| 收藏视图去重 | 相关子查询逐行执行 + 临时排序 | 收藏越多越慢 |
| 时间线聚合 | 覆盖索引 + `USE TEMP B-TREE FOR GROUP BY` | 扫全库后在临时 B-Tree 分组 |
| 压缩包内页按名称排序 | `idx_archive_entries_preview` + `USE TEMP B-TREE FOR ORDER BY` | 每页都临时排序 |
| 压缩包列表按目录筛选 | `idx_archives_missing_name` + 过滤 + 临时排序 | `path LIKE` 用不上索引，扫全部压缩包 |
| `most_recent_archive_id` | `SCAN recent` + 临时排序 | recent 表没有 `viewed_at` 索引 |

结论：

- **VACUUM 只能压缩文件、整理页，不能把全表扫描变成索引查询。**
- 你看到的“硬盘随机读”更可能来自：全表扫描 + 临时排序 + 每个卡片多次随机查库/查文件 + 缓存状态轮询遍历目录。
- WAL 文件也可能很大，`db_stats.file_bytes` 只统计主库文件；建议把 `gallery.db-wal` 的大小也展示出来，并在优化后做 `wal_checkpoint(TRUNCATE)`。

## 3. 接口逐组梳理

### 3.1 公共与鉴权

路由：

- `GET /api/auth/status`
- `POST /api/auth/login`
- `POST /api/auth/logout`
- 所有受保护路由经过 `require_auth`

现状：

- `require_auth` 每个请求 `state.config()` 克隆一次 Config；
- `auth::is_authed` 内部 `auth_key` 计算 `sha256(secret + password)`；
- 认证通过后 `with_refreshed_cookie` 再算一次 `auth_key`，生成新 token，给每个响应写 `Set-Cookie`；
- 缩略图、原图、列表、轮询都会走这条路径。

成本：

- `auth_secret` 已缓存，不查库；
- 但每个请求两次 SHA-256 + 一次 HMAC + 一次 `Set-Cookie`，对几十张缩略图的首屏是固定开销；
- Config 克隆包含字符串和 Vec，量不大，但每个媒体请求都做一次。

方案（P2）：

- 在 `AppState` 缓存 `auth_key`，密码变更时失效；`is_authed` 和 `with_refreshed_cookie` 复用。
- 解析 token 的 `exp`，只有剩余时间小于阈值（例如 1 小时）才重设 Cookie；普通图片请求不滚动续期。
- Config 改成 `Arc<Config>` 快照（`arc-swap` 或 `RwLock<Arc<Config>>`），读取只克隆 Arc。
- 登录失败已有 350ms 延迟，保留。

### 3.2 汇总与配置

路由：

- `GET /api/summary`、`GET /api/libraries/summary`
- `GET /api/config`

现状：

- `summary` 依次做：`counts()`（3 个 COUNT）、live COUNT、可选 folder 聚合、`favorite_count()`、`last_scan_at()`、`scan::status()`；
- 每次都是独立 `read()` 获取，多个查询分别加锁；
- `counts()` 的 SQL 没有 `missing=0`，和列表的 `photo_where` 口径不一致（列表只显示 `missing=0`）；
- `folder_counts` 在 tree 模式使用 `(folder = ? OR folder LIKE ?)`，计划是 `SCAN media`；
- `public_config` 只是 Config + 缩略图参数，成本很低。

成本：

- 首页路由切换、窗口 focus、可见性变化都会触发 `summary`；
- 大库上每次 focus 都可能扫全表多次；
- 多个查询分别抢同一个读连接，和缩略图互相排队。

方案（P0/P1）：

- 增加 `SummaryCache`，缓存 `photos/videos/live/archives/favorites`，key 用 `last_scan_at + favorite_revision + archive_revision`；扫描结束、收藏增删、删除、迁移后失效。
- `counts()` 和 live 合并成一条聚合 SQL，减少锁次数。
- folder 汇总改成范围条件或复用目录树已有的计数，见 3.3。
- 确认 `counts()` 是否应加 `missing=0`；如果 UI 的“照片/视频”应该等于列表可见数量，就需要统一。
- `favorite_count` 建议用 `favorite_groups` 表维护，而不是每次 GROUP BY，见 3.4。

### 3.3 文件夹图库（tree/photos）

路由：

- `GET /api/tree`
- `GET /api/photos`
- `GET /api/timeline`
- `GET /api/months`
- `GET /api/groups`（当前返回空）
- `GET /api/recent`（当前返回空）

现状：

- `photos` 已经支持 keyset：时间线用 `(mtime,id) < (?,?)`，网格按排序字段 + id；后续页用 `limit+1` 判断 `has_more`，只有首屏 count；
- `photo_where` 统一拼 where，`spawn_blocking` 执行；
- folder tree 模式的条件是 `(folder = ? OR folder LIKE ? ESCAPE '\')`；
- 搜索是 `name LIKE '%关键词%'`；
- favorite 视图有去重相关子查询；
- `view=favorite` 还有 `EXISTS` 收藏判断；
- `months` 用 `substr(datetime(mtime,...))` 分组；
- `groups` 和 `recent` 是空实现，不产生 DB 成本。

瓶颈（按影响排序）：

1. **folder tree 条件不走 folder 索引**。`OR` 让 SQLite 选择 `idx_media_source_mtime`，只固定 source/missing，然后逐行判断 folder，等于把整个图库读一遍。选中越深的目录，浪费越大。
2. `summary` 的 folder 聚合同样全表扫描。
3. 搜索 `%关键词%` 无法用普通索引，必然全表扫描；数据量大时搜索会明显慢。
4. favorite 视图的逐行相关子查询 + 临时排序，收藏多时是 O(N²) 级别。
5. 网格每行 `EXISTS` 收藏判断是 60 次索引查找，单页可接受，但可以预计算。
6. 时间线/网格计数首屏 `COUNT(*)` 仍然要扫匹配集；已有“首屏才 count”是正确方向，但 folder 条件下 count 也会全表。

方案：

**P0：folder 条件改成可命中索引的范围**

不要直接写 `(folder = ? OR folder LIKE ?)`。有两种落地方式：

- 方案 A（改动小）：对 tree 模式拆成两段 SQL：
  - 直接位于该目录：`folder = ?`
  - 子目录：`folder >= ? AND folder < ?`（前缀下界 `folder + '\'`，上界为前缀后追加最大字符）
  - 用 `UNION ALL` 合并，再统一排序/分页；count 用两段 count 相加。
- 方案 B（更稳）：增加 `folder_key` 列（统一小写/统一分隔符），索引 `(source, missing, folder_key, mtime, id)`；查询用 `folder_key = ? OR (folder_key >= ? AND folder_key < ?)` 仍可能退化，所以还是建议两段查询或 `UNION ALL`。

实测计划：单独的范围条件可以命中 `idx_media_source_folder_mtime`，`UNION ALL` 的两个分支分别命中 `idx_media_folder` 和 `idx_media_source_folder_mtime`，只是最后需要一次临时排序。相比扫全库，子目录越小收益越大。

需要同时改：

- `photo_where` 的 folder 分支；
- `summary` 的 folder_counts；
- `timeline_buckets` 复用 `photo_where`，会自动受益；
- `archives` 的 folder 筛选（见 3.6）。

**P1：搜索**

- 首选 SQLite FTS5 + trigram tokenizer，建立 `media_fts(name, content='media', content_rowid='id')`，搜索走 `MATCH`；
- 中文 1~2 字搜索 trigram 覆盖不了，保留 `LIKE` 回退；
- FTS 会增加写入成本和 DB 大小，需要跟扫描写入一起测。
- 如果不想引入 FTS，至少把 `name` 的 `LIKE` 限制在已选目录范围内，避免“搜索全库”。

**P1：收藏视图去重**

- 增加 `favorite_groups(size,width,height,mtime,leader_id,count)`，收藏增删/扫描时维护；
- 列表查询改成 `JOIN favorite_groups` 取 leader，去掉逐行相关子查询；
- `favorite_count` 直接 `SELECT COUNT(*) FROM favorite_groups`。

**P2：`is_favorite` 预计算**

- 在 media 增加 `favorite_flag` 或单独 `media_favorite` 表，列表页不再逐行 EXISTS；
- 代价是收藏变更时要同步，适合作为后续优化。

### 3.4 时间线与年月

路由：

- `GET /api/timeline`（bucket 聚合）
- `GET /api/months`

现状：

- `timeline_buckets` 有 5 秒进程内缓存，key 包含 view/folder/tree/search/hour/last_scan_at；
- 缓存是**单条缓存**（`TimelineCache` 只有一个 key/value），切换日/周/月或切换目录会互相覆盖，命中率低；
- SQL 对每行做 `datetime(mtime,'unixepoch','localtime')` 再 `substr` 分组，计划是覆盖索引 + `TEMP B-TREE FOR GROUP BY`；
- `months` 没有缓存，同样表达式分组。

方案（P1）：

- 扫描时预计算 `local_day`（`YYYY-MM-DD`）和 `local_hour`（`YYYY-MM-DDTHH`）列，建 `(source,missing,local_day)` / `(source,missing,local_hour)` 索引；
- 时间线按 `local_day` 分组，小时视图按 `local_hour` 分组，彻底去掉 `datetime()` 逐行计算；
- 旧数据在下次全量扫描或迁移时回填；
- `TimelineCache` 改成小型 LRU（8~16 条），不要单条覆盖；
- `months` 复用同一套 `local_day`，并加短 TTL 缓存。

收益：时间线首次进入和切换跨度会明显变快，缓存命中率也会提高。

### 3.5 目录树

路由：

- `GET /api/tree?library=photos|archives`

现状：

- photos 分支：`SELECT folder, COUNT(*) ... GROUP BY folder`，能利用 folder 覆盖索引，成本主要是分组和构建树；
- archives 分支：`SELECT path FROM archives WHERE missing=0` 把全部路径拉到 Rust，再用 `HashMap` 聚合；
- `build_tree` 对每个 folder 做 roots 匹配和逐级 `ensure_child`；
- 缓存 10 秒，key 只含 library/view/last_scan_at，切 photos/archives 会互相覆盖（单条缓存）。

方案：

- archives 表增加 `folder` 列（扫描时从 path 计算），用 SQL `GROUP BY folder`，不要把所有路径拉进 Rust；
- 如果目录树很大，`build_tree` 可以改成一次性排序后构建，避免每个 folder 重复 `ensure_child`；
- 目录树缓存改成 LRU（至少 photos/archives 各一条）；
- 缓存 key 加 `scan_revision` 或 `last_scan_at` 已有，保持。

### 3.6 压缩包

路由：

- `GET /api/archives`
- `GET /api/archives/{id}`
- `GET /api/archives/{id}/entries`
- `GET /api/archives/{id}/cache/status`
- `GET /api/archives/{id}/cover`
- `GET /api/archives/{id}/entries/{idx}/thumb`
- `GET /api/archives/{id}/entries/{idx}/file`
- `POST /api/archives/{id}/entries/{idx}/favorite`
- `POST /api/archives/{id}/progress`
- `POST /api/archives/{id}/delete`
- `POST /api/archives/{id}/cache/drop`
- `POST /api/archives/{id}/reindex`

#### 列表 `/api/archives`

现状：

- 主查询支持 keyset、首屏 count、`limit+1` 判断 has_more；
- 但 `archive_item_json` 对每张卡片做：
  - `archive_cache::is_cached`：读 ready 标记文件；
  - `progress_for`：一次 DB 查询；
  - `archive_preview_entries`：一次 DB 查询；
  - `archive_entry_dimensions`：一次 DB 查询；
  - `cached_archive_cover`：一次文件检查。
- 50 张卡片约 150 次 DB + 100 次文件检查，全部串行在一个读连接上；
- folder 筛选 `path LIKE` 走 `idx_archives_missing_name` 后过滤，扫全部压缩包，再临时排序；
- `most_recent_archive_id` 每次 `SCAN recent` + 临时排序，即使不是第一页也会算。

方案：

- 主查询 `LEFT JOIN progress`，一次取回 `last_index/updated_at`，消掉每卡一次 `progress_for`；
- 预览条目用一条窗口函数查询批量取多个 archive 的前 8 条：
  `ROW_NUMBER() OVER (PARTITION BY archive_id ORDER BY idx) <= 8`，然后在 Rust 分组；
- cover 尺寸直接在预览条目里取，消掉 `archive_entry_dimensions`；
- ready 状态增加 DB 字段（如 `cache_ready`）或内存 `HashSet`，列表不要每卡读标记文件；
- 把 `recent_archive_id` / `featured` 的计算放进 `if requested_offset == 0 && !has_cursor` 分支；
- archives 增加 `folder` 列和索引，tree=0 用 `folder = ?`，tree=1 用范围/UNION，替代 `path LIKE` + `NOT LIKE`。

#### 详情 `/api/archives/{id}`

现状：

- 如果未建索引，`index_zip` 在 `spawn_blocking` 里读中央目录并 `replace_archive_entries`，首次打开等索引；
- 一次性返回**全部 entries**（`archive_entries(id, true)`），大压缩包会生成很大的 JSON；
- `cache_info` 同步 `WalkDir` 整个缓存目录；
- `favorite_archive_entry_indices` 一次加载该压缩包全部收藏；
- `touch_recent` 已放 `spawn_blocking`，但仍是写事务；
- 前端还会同时请求 `/entries` 第一页，详情里的 entries 与分页数据重复。

方案：

- 详情只返回 `image_count`、`entry_count`、`cover`、`progress`、`cache` 等摘要，不再返回全部 entries；阅读页统一走 `/entries` 分页；
- 如果必须兼容旧前端，增加 `?entries=0` 或新版本字段，逐步切换；
- `cache_info` 改成读 DB/内存里的 `cache_files/cache_bytes`，不要遍历目录；
- 收藏索引只查当前页的 key（`WHERE item_key IN (...)`）或 `LEFT JOIN`；
- 首次索引可以返回“正在建立索引”的 202 + 进度，而不是让详情请求等完整索引；至少要把索引状态放进 `archive_progress`。

#### 内页分页 `/entries`

现状：

- 每页都 `SELECT COUNT(*)`，即使第 10 页；
- 每页都 `favorite_archive_entry_indices` 加载整个压缩包收藏；
- offset 分页，深页扫描 + 排序；
- 默认按 `CASE WHEN mtime > 0 THEN mtime END` 排序，无法用 mtime 索引，每页临时 B-Tree；
- 名称/大小排序也没有对应索引。

方案：

- 增加 `count=0` 参数，只有第一页返回 total；后续页用 `limit+1` 判断 has_more；
- 收藏改成 `LEFT JOIN collection_items` 只匹配当前页的 item_key；
- 增加索引：
  - `(archive_id, is_image, name COLLATE NOCASE, idx)`
  - `(archive_id, is_image, size, idx)`
  - `(archive_id, is_image, mtime, idx)`
- 默认 mtime 排序把 0 值规范成固定值（或增加 `sort_mtime` 列），让索引可用；
- 顺序翻页用 keyset（`(sort_value, idx)`），跳页保留 offset。

#### 缓存状态 `/cache/status`

现状：

- 每 550ms 调一次；
- `archive_cache::cache_info` 同步 `WalkDir` + 每个文件 `metadata`；
- 缓存目录越大，单次越慢，轮询本身又把磁盘打满；
- 这是 O(轮询次数 × 文件数) 的行为，解压过程中文件数还在增长。

方案（优先级很高）：

- 状态接口只返回 `ready` 标记 + `archive_progress` 内存进度，不再遍历目录；
- 解压完成后，把 `files`、`bytes` 写入 `archive_progress` 或 `archives` 表；
- 前端轮询间隔在解压中可保持 500ms，但接口必须是 O(1)；
- 需要精确缓存大小时，走设置页的“统计缓存”按钮，按需 `WalkDir`，不要放在状态轮询里。

#### 收藏 `/entries/{idx}/favorite`

现状：

- 首次收藏：复制缓存文件（没有缓存则从 ZIP 解压单条）→ 写 alias → `index_media_file` 重新探测图片尺寸/生成缩略图 → `set_favorite` → `set_favorite_original` → `refresh_scan_counts`；
- 多个步骤是多次独立写事务；
- `index_media_file` 会重新读文件、探测尺寸，甚至生成缩略图；
- 取消收藏：删物理文件 + 多条 DB 删除 + 全量 counts。

方案：

- 用 `archive_entries` 已知的 width/height/mtime 直接插入 media 行，跳过 `index_media_file` 的重新探测；缩略图按需生成；
- 复制优先 `hard_link`（同卷）或 Windows reflink，失败再 `copy`；注意硬链接的语义（收藏不是独立副本），可作为可选策略；
- 把 alias、media、favorite、favorite_original 合并到一个事务；
- `refresh_scan_counts` 改成后台异步或缓存增量，不要阻塞收藏响应。

#### 进度 `/progress`

现状：

- 每次图片切换都 POST；
- handler 先 `archive_by_id_read`，再 `set_progress`（写事务），再 `touch_recent`（第二个写事务）。

方案：

- 前端 debounce 300~500ms，关闭灯箱/pagehide 时 flush；
- 后端把 `set_progress` 和 `touch_recent` 合并为一个事务；
- 服务端可按 archive_id 在内存合并短时间内的多次进度，定时落库；
- 只在 index 变化时写，重复 index 直接返回。

#### 删除/清缓存/重新识别

现状：

- 删除：`drop_archive_cache` 先 `dir_size_bytes` 遍历、删目录、删缩略图，再移走源文件、删 DB、删收藏、`refresh_scan_counts`；
- 清缓存：同样遍历 + 删除；
- 重新识别：删缓存 + 重置索引。

方案：

- `dir_size_bytes` 和删除合并为一次遍历；
- 删除源文件后先返回，缓存清理放后台任务；
- 这些是用户主动操作，可以在 UI 显示进度，但不要阻塞 HTTP 几十秒。

### 3.7 媒体文件与缩略图

路由：

- `GET /api/media/{id}/thumb`
- `GET /api/media/{id}/preview`
- `GET /api/media/{id}/file`
- `POST /api/media/{id}/favorite`
- `POST /api/media/{id}/delete`

现状：

- `serve_thumb`：
  - `media_by_id` 查一次 DB；
  - `thumbs::render_spec(&state.config())` 克隆 Config；
  - ETag 命中直接 304；
  - 未命中时**先拿 `thumb_gate`（2 个许可）**，再 `spawn_blocking(ensure_thumb)`；
  - `ensure_thumb` 内部再 `state.config()` 克隆一次，检查缓存文件，存在就直接返回；
  - 最后 `tokio::fs::read` 整个 JPEG。
- 也就是说：**即使缩略图已经在磁盘上，也要排队拿许可**。首屏 60 张图会以 2 个并发串行通过。
- `media_file` 用 `ServeFile`，支持 Range/流式，是好的。
- `resolve_media_path` 对相对路径会在多个配置目录里查找并 `is_file`，老数据才走。

方案：

- 增加 `thumbs::cached_thumb_path(ctx, item, kind, width)`，在拿 `thumb_gate` 之前先检查目标文件；命中就直接 `ServeFile`/读取，不占生成许可；
- `serve_thumb` 只克隆一次 Config，传给 `ensure_thumb_with_context`，不要内部再克隆；
- 扫描生成缩略图与 API 生成缩略图共享一个 IO 优先级：扫描线程在用户最近有图片请求时主动让出（例如 100~200ms），避免机械盘同时随机读；
- `thumb_gate` 可以按磁盘类型配置（HDD 1~2，SSD 2~4），不要只写死 2；
- 缩略图仍保持“扫描时生成”，网格预览不改成实时生成；这里只优化已有缓存的读取路径和 IO 调度。

### 3.8 收藏、删除、计数

现状：

- `set_media_favorite` / `set_archive_entry_favorite` 在成功后都调用 `state.refresh_scan_counts()`；
- `refresh_scan_counts` 做 `counts()`（3 个 COUNT）+ `favorite_count()`（GROUP BY 全收藏）+ 更新扫描状态；
- 这些都是同步的，在 async handler 里直接执行；
- 收藏/取消收藏还涉及复制/删除物理文件、多个 DB 事务。

方案：

- `refresh_scan_counts` 改成“标记 dirty + 后台刷新”，收藏响应先返回；
- 或者维护增量计数：收藏 +1、取消 -1，定期校正；
- `counts` 加覆盖索引，减少全表扫描；
- `favorite_count` 用 `favorite_groups` 表；
- 收藏/取消收藏的 DB 操作合并事务；
- 删除媒体/压缩包同样不要同步全量 counts。

### 3.9 扫描

路由：

- `POST /api/scan`
- `GET /api/scan/status`
- `GET /api/scan/summary`
- `POST /api/scan/cancel`

现状：

- 扫描任务进入全局串行队列；
- `status` / `summary` 都是内存状态克隆，接口本身很轻；
- `scan/status` 包含 queue、耗时、当前文件等完整字段，`scan/summary` 是轻量字段；
- 扫描线程按文件调用 `set_scan_status` 更新进度，每个文件至少一次锁；
- 扫描结束/取消/失败会 `refresh_scan_counts`。

方案：

- 接口层不需要大改，继续保持 summary/detail 拆分；
- `set_scan_status` 可以按时间节流（例如 100ms 一次）更新 UI 字段，计数用原子变量累加，减少每文件锁；
- `refresh_scan_counts` 改成后台/缓存；
- 扫描缩略图生成与用户浏览共享 IO 优先级（见 3.7）。

### 3.10 设置、文件系统、ffmpeg

路由：

- `GET /api/settings`
- `PUT /api/settings`
- `GET /api/fs/list`
- `POST /api/ffmpeg/test`

现状：

- `GET /api/settings` 只读内存，快；
- `PUT /api/settings` 可能做 `purge_scope_changes`、`detect_ffmpeg`、`ffmpeg_cached_version`、清缩略图缓存；
- `GET /api/fs/list` 在 async handler 里同步 `std::fs::read_dir`，并且会 `is_dir()` 检查 C/D/E/F、用户目录、路径祖先；网络盘/休眠盘可能阻塞 tokio worker；
- `POST /api/ffmpeg/test` 可能在 async handler 里同步执行 `ffmpeg -version`。

方案：

- `fs/list` 整体放进 `spawn_blocking`，加超时和“取消/返回上级”能力；目录项限制 1000 条已有，保留；
- `ffmpeg/test` 放进 `spawn_blocking`，并缓存结果；
- `put_settings` 的 purge 先判断 scope 是否变化，批量删除，缓存清理后台化；
- `detect_ffmpeg` 已满足“保存路径后不再扫描系统”，保留；只有路径为空时才自动探测，建议把探测结果缓存到 Config 或 meta，避免每次保存都扫 PATH。

### 3.11 缓存与数据库

路由：

- `GET /api/cache`
- `POST /api/cache/measure`
- `POST /api/cache/clear`
- `POST /api/db/optimize`
- `POST /api/cache/archives/clear`
- `POST /api/cache/images/clear`
- `POST /api/cache/orphans/clear`

现状：

- `cache` 只读 meta（但 10 次写连接，见第 1 节）；
- `measure` 的 images/archives/orphans 都在 `spawn_blocking`，但会遍历目录；
- `db/optimize` 先测 stats、再 `VACUUM`、再测 stats，整个 HTTP 请求等 VACUUM 完成；
- `ensure_db_idle` 只检查扫描，不检查压缩包解压/迁移；
- `cache/clear` 只检查扫描，不检查正在生成的缩略图。

方案：

- `cache` 的 meta 批量读，见 1.3；
- `db/optimize` 改成后台任务 + 进度接口，或至少前端提示“可能需要几十秒到几分钟”；
- `VACUUM` 期间禁止压缩包解压/迁移/收藏写入，避免长时间锁等待；
- `cache/clear` 增加“正在生成的缩略图”计数，等待或返回 busy；
- 缓存大小统计保持“点击才统计”，不要回到实时统计；这与现有产品决策一致。

### 3.12 更新、迁移、客户端

路由：

- `GET /api/update/check`
- `GET /api/update/progress`
- `POST /api/update/apply`
- `POST /api/migrate/preview`
- `POST /api/migrate/start`
- `GET /api/migrate/status`
- `GET /api/server`
- `POST /api/app/open-browser`
- `POST /api/app/restart`

现状：

- `update/check` 每次请求都访问 GitHub API，没有服务端缓存；客户端 30 分钟一次，但多标签/多客户端会重复；
- `update/progress` 内存；
- `update/apply` 异步下载，长任务，已有进度；
- `migrate/preview` 在 async handler 里同步调用 `migrate::preview`，可能扫描旧目录/旧数据库/缩略图；
- `migrate/start` 后台线程，`status` 内存；
- `server` 内存；`app/open-browser`、`app/restart` 是控制操作，成本低。

方案：

- `update/check` 增加 5~10 分钟内存缓存，GitHub 失败时返回上次结果；
- `migrate/preview` 放 `spawn_blocking`，并限制扫描深度/数量，返回预览进度；
- `migrate/start` 已经在后台，保持；
- `app/restart` 注意先 flush 进度/缓存，不要丢未落库的进度。

## 4. 优化清单（按优先级）

### P0：先做，直接改善“卡、慢、随机读”

| 编号 | 改动 | 触及位置 | 预期 | 风险 |
|---|---|---|---|---|
| P0-1 | folder 条件改成范围/UNION，命中 folder 索引；summary folder 同步 | `api.rs photo_where`、`summary`、`timeline_buckets` | 文件夹列表从全库扫描变为只扫该目录子树；打开文件夹、继续下拉明显变快 | 路径大小写/分隔符要统一；需要回归 tree=0/1 |
| P0-2 | 只读连接池（2~4 个）或按查询短借连接；长查询显式 `drop(conn)` 后再组装 JSON | `db.rs`、`api.rs` 各 blocking 函数 | 时间线/目录树不再阻塞缩略图和列表；首屏更顺 | VACUUM 要关闭所有读连接；连接池上限要保守 |
| P0-3 | `get_meta_many` 走只读连接，`cache_info_json` 一次取完 | `db.rs`、`api.rs` | 设置页缓存卡片不再排队 10 次写锁；扫描时打开设置明显变快 | 注意 meta 值缺失时的默认值 |
| P0-4 | `cache/status` 不再 WalkDir；用 ready 标记 + 内存/DB 进度；完成后写入 files/bytes | `archive_cache.rs`、`api.rs` | 压缩包解压时轮询不再打盘；浏览不再被缓存统计拖慢 | 外部删除缓存时计数可能旧；保留“重新统计”按钮 |
| P0-5 | 压缩包列表批量查询：progress LEFT JOIN、预览窗口函数、ready 缓存 | `api.rs archives`、`db.rs` | 50 张卡片从约 150 次 DB 降到个位数；列表滚动更稳 | 窗口函数需要 SQLite 3.25+；当前 bundled 满足 |
| P0-6 | `refresh_scan_counts` 后台化/缓存化 | `state.rs`、`api.rs` 收藏/删除 | 收藏、取消收藏、删除不再等全库 counts | UI 计数可能延迟 1 秒内；可接受 |
| P0-7 | `purge_scope_changes` 先判断 scope 是否变化；批量删除 | `scan.rs`、`api.rs put_settings` | 保存设置不再无脑遍历全库；关闭目录时删除更快 | 批量 SQL 要精确匹配路径前缀，避免误删 |
| P0-8 | 设置页 `/api/cache` 独立加载 + `api()` 超时 | `SettingsPanel.vue`、`useApi.ts` | 设置表单先显示，缓存慢不阻塞整页 | 纯前端，风险低 |

### P1：第二批，解决大库和深页

| 编号 | 改动 | 触及位置 | 预期 |
|---|---|---|---|
| P1-1 | 压缩包 entries 加 `count` 参数、收藏 LEFT JOIN、排序索引 | `db.rs archive_entries_page`、`api.rs` | 深页不再每页 COUNT + 全量收藏 |
| P1-2 | 收藏去重改 `favorite_groups` 表 | `db.rs`、`scan.rs`、收藏接口 | 收藏视图从相关子查询变 JOIN |
| P1-3 | 搜索 FTS5 trigram（短词回退 LIKE） | `db.rs` schema、扫描 upsert | 搜索不再全表 LIKE |
| P1-4 | 时间线 `local_day/local_hour` 列 + 索引；缓存改 LRU | `db.rs`、`scan.rs`、`api.rs` | 时间线首次/切换跨度更快 |
| P1-5 | 收藏首次落库跳过重新 probe，优先 hardlink/reflink | `api.rs` 收藏、`scan.rs index_media_file` | 首次收藏从秒级降到更短 |
| P1-6 | 缩略图已有缓存时绕过 `thumb_gate` | `thumbs.rs`、`api.rs serve_thumb` | 首屏网格更快，减少无谓排队 |
| P1-7 | 压缩包 cover/entry file 用 ServeFile/ETag/Range | `api.rs` | 减少整文件读入内存，支持缓存协商 |
| P1-8 | 进度 POST 前端 debounce + 后端合并事务 | `[id].vue`、`api.rs` | 翻图时写事务大幅减少 |
| P1-9 | `fs/list`、`migrate/preview`、`ffmpeg/test` 放 `spawn_blocking` + 超时 | `api.rs` | 网络盘/大目录不再卡 tokio worker |

### P2：第三批，低风险打磨

| 编号 | 改动 | 预期 |
|---|---|---|
| P2-1 | 缓存 auth_key、Cookie 临近过期才续期、Config Arc 快照 | 减少每请求固定开销 |
| P2-2 | JSON 响应 gzip（排除图片/视频） | 压缩包详情、大列表传输更小 |
| P2-3 | `recent` 加 `(viewed_at DESC)` 索引；`most_recent` 只在第一页算 | 压缩包列表少一次全表扫描 |
| P2-4 | 扫描状态更新节流 | 减少扫描线程锁竞争 |
| P2-5 | `db/optimize` 后台化 + 进度；检查压缩包/迁移任务 | 避免长时间 HTTP 等待 |
| P2-6 | `dir_size_bytes` 与删除合并；删除缓存后台化 | 删除压缩包更快 |
| P2-7 | 删除空的 `/groups`、`/recent` 路由或实现 | 减少无效接口 |
| P2-8 | 数据库缓存/`mmap` 参数按机器内存调整；展示 WAL 大小 | 大库页缓存更合理 |

## 5. 建议实施顺序

### 第 1 批（P0，先解决体感）

1. folder 范围查询 + summary folder 复用；
2. 只读连接池 + 显式释放；
3. `get_meta_many` + 设置页独立加载；
4. `cache/status` 去 WalkDir；
5. 压缩包列表批量查询；
6. `refresh_scan_counts` 后台化；
7. `purge_scope_changes` 快速返回/批量删除。

这一批完成后，预期最明显的改善是：

- 打开文件夹、继续下拉更稳；
- 扫描/解压时设置页不再长时间转圈；
- 压缩包列表滚动不再越滚越慢；
- 收藏/取消收藏不再等全库统计。

### 第 2 批（P1，解决大库）

- entries 分页 count/收藏 JOIN/索引；
- 收藏去重表；
- 搜索 FTS；
- 时间线日/小时列；
- 缩略图缓存快速路径；
- 收藏首次落库优化。

### 第 3 批（P2，打磨）

- 鉴权/Cookie/Config；
- gzip；
- recent 索引；
- 扫描状态节流；
- 数据库优化后台化；
- 删除缓存合并遍历。

## 6. 验收与测试建议

### 6.1 数据规模

不要只用开发库的十几张图。建议构造：

- 100,000 条媒体（图片 70%、视频 10%、实况 20%）；
- 5,000 个压缩包，单包 50~2,000 张图；
- 50,000 条收藏；
- 目录层级 5~8 层，单目录 100~5,000 个文件；
- 混合 HDD 和 SSD 各跑一遍。

### 6.2 必测接口与指标

| 场景 | 接口 | 指标 |
|---|---|---|
| 首页/窗口 focus | `/api/summary` | p50/p95，DB 扫描行数 |
| 打开文件夹 | `/api/photos?tree=1&folder=...&count=1` | p50/p95，是否命中 folder 索引 |
| 继续下拉 | 同上 `cursor_*` | 每页 p95，是否只扫当前页 |
| 时间线首次/切换 | `/api/timeline`、`/api/months` | p50/p95，临时 B-Tree 行数 |
| 压缩包列表 | `/api/archives` | 50 卡片的 DB 查询次数、p95 |
| 压缩包详情 | `/api/archives/{id}` | 首开索引耗时、JSON 大小 |
| 压缩包内页深页 | `/api/archives/{id}/entries?offset=...` | p95、COUNT/排序成本 |
| 压缩包解压轮询 | `/api/archives/{id}/cache/status` | 单次是否 O(1)，磁盘读次数 |
| 设置页 | `/api/settings` + `/api/cache` | 整体加载 p95，扫描中 p95 |
| 首次收藏 | `/api/archives/{id}/entries/{idx}/favorite` | 端到端耗时，DB 事务数 |
| 翻图 | `/api/archives/{id}/progress` | 每秒写事务数 |

### 6.3 计划断言

把关键 SQL 的 `EXPLAIN QUERY PLAN` 写成测试或启动日志断言：

- folder tree 查询必须出现 `idx_media_source_folder_mtime` 或 `idx_media_folder`，不能是 `SCAN media`；
- 收藏视图不能出现逐行相关子查询；
- 压缩包 entries 排序必须命中对应索引，不能每页 `TEMP B-TREE`；
- summary 的 counts 必须是覆盖索引扫描，不是 `SCAN media`。

### 6.4 回归

- 功能回归：文件夹/收藏/时间线/压缩包四个列表的搜索、排序、分页、跳页、继续查看、灯箱定位；
- 扫描回归：全量/增量/取消/未变复用，确认新增索引没有把扫描写入拖慢；
- 缓存回归：统计、清理、孤儿清理、压缩包缓存命名/ready 标记；
- 主题/移动端不受影响。

## 7. 风险与兼容性

1. **folder_key 迁移**：Windows 路径大小写不敏感，但历史数据可能大小写不一致。新增 `folder_key` 时要统一小写/分隔符，并在启动迁移回填；旧查询保留兼容一段时间。
2. **只读连接池与 VACUUM**：VACUUM 需要独占，必须关闭/锁定所有读连接；连接池实现要避免 `DbReadGuard` 在 `None` 时 panic。
3. **FTS5**：trigram 对 1~2 个汉字无效，需要 LIKE 回退；FTS 会增加写入和 DB 大小，先在小库测扫描吞吐。
4. **counts 口径**：`counts()` 目前没有 `missing=0`，和列表不一致；修改前确认 UI 的“照片/视频”到底想显示“索引总数”还是“当前可见数”。
5. **收藏硬链接**：硬链接不是独立副本，原文件修改会影响收藏；如果产品语义要求独立副本，就不要用硬链接，改用 reflink 或普通复制。
6. **缓存计数**：用 DB/内存计数替代 WalkDir 后，外部删除缓存目录会导致计数偏大；保留“重新统计”按钮，清理时重置。
7. **API 兼容**：压缩包详情去掉 `entries`、entries 增加 `count` 参数，需要同步前端；建议先加可选参数，旧客户端保持默认行为。
8. **索引写放大**：新增覆盖索引会降低扫描写入速度，必须用扫描性能测试对比；优先加 partial/covering 索引，删除冗余 `idx_media_source`。

## 8. 附：路由清单（按功能分组）

- 公共：`/api/auth/status`、`/api/auth/login`、`/api/auth/logout`
- 汇总/配置：`/api/summary`、`/api/libraries/summary`、`/api/config`
- 图库：`/api/tree`、`/api/photos`、`/api/timeline`、`/api/months`、`/api/groups`、`/api/recent`
- 压缩包：`/api/archives`、`/api/archives/{id}`、`/api/archives/{id}/entries`、`/api/archives/{id}/cache/status`、`/api/archives/{id}/cover`、`/api/archives/{id}/entries/{idx}/thumb`、`/api/archives/{id}/entries/{idx}/file`、`/api/archives/{id}/entries/{idx}/favorite`、`/api/archives/{id}/progress`、`/api/archives/{id}/delete`、`/api/archives/{id}/cache/drop`、`/api/archives/{id}/reindex`
- 媒体：`/api/media/{id}/thumb`、`/api/media/{id}/preview`、`/api/media/{id}/file`、`/api/media/{id}/favorite`、`/api/media/{id}/delete`
- 扫描：`/api/scan`、`/api/scan/status`、`/api/scan/summary`、`/api/scan/cancel`
- 迁移：`/api/migrate/preview`、`/api/migrate/start`、`/api/migrate/status`
- 设置：`/api/settings` GET/PUT
- 更新：`/api/update/check`、`/api/update/progress`、`/api/update/apply`
- 文件/工具：`/api/fs/list`、`/api/ffmpeg/test`
- 缓存/数据库：`/api/cache`、`/api/cache/measure`、`/api/cache/clear`、`/api/db/optimize`、`/api/cache/archives/clear`、`/api/cache/images/clear`、`/api/cache/orphans/clear`
- 客户端：`/api/server`、`/api/app/open-browser`、`/api/app/restart`

## 9. 附：已落地优化（本次不重复建议）

- keyset 分页：时间线 `(mtime,id)`、网格按排序字段 + id、压缩包/收藏也支持 cursor；
- 只有首屏或显式 `count=1` 才精确 `COUNT(*)`，后续页用 `limit+1`；
- `photos`、`timeline`、`tree` 的 SQL 放进 `spawn_blocking`；
- 时间线 5 秒缓存、目录树 10 秒缓存；
- 时间过滤优先转 Unix 秒，命中 `(source,missing,mtime,id)`；
- 收藏列表去重（同 size/width/height/mtime 取最长路径）；
- 数据库统计和缓存大小按需统计，不在页面加载时遍历；
- 压缩包缓存命名“索引_安全原名”，旧格式自动失效；
- 扫描未变路径复用、批量 upsert/批量创建时间更新、缩略图配置缓存；
- ffmpeg 配置路径优先，不再每次读系统；
- 扫描状态拆成 summary/detail，顶部按钮不拉完整状态；
- 主题默认日间并用 cookie/localStorage 持久化；
- 压缩包详情独立分页缓冲、上次阅读位置/继续查看、详情关闭回原位置。

这些是现状，不是待办。上面的 P0/P1/P2 是在这些基础上继续做的增量。
