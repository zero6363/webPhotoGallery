# 文件夹图库 + 压缩包图库：合并重构方案

> 输入：`D:\code\webPhotoGallery`（Flask 照片库）、`D:\code\galleryZip`（Gally 压缩包浏览器）  
> 目标：Rust + Nuxt 4 + Nuxt UI，单 exe，桌面托盘 + 手机网页访问

## 0. 结论

采用 **“一个应用、一次扫描、两个图库视图”**：

- **扫描合并**：一份扫描根目录，一次遍历同时收集文件夹内的图片 / 视频 / 实况图和压缩包；不是两套扫描配置。
- **页面切换**：顶部固定“文件夹图库 / 压缩包图库”切换；两个视图共享鉴权、设置、扫描、缩略图/缓存、收藏、搜索、托盘，但各自保留独立的筛选、排序、列数、滚动位置。
- **文件夹图库**：文件系统里的图片 / 视频 / 实况图，保留目录树、瀑布流、时间线、分组、批量操作。
- **压缩包图库（书架）**：zip/cbz（后续 rar/7z）里的图片，保留书架、三种阅读模式、阅读进度、最近阅读、整包删除。
- **不把压缩包内页混进文件夹瀑布流**。两类内容的浏览方式、元数据成本、删除语义都不同；页面切换是“换图库”，不是“混在一起排”。
- 压缩包从“打开即全量解压”改为 **按需读取 + 缩略图缓存**；zip 直接随机读，solid 压缩包后台顺序解压。
- 收藏 / 分组从“物理移动文件”改为 **虚拟集合**（数据库记录），压缩包内页也能收藏、分组；需要落盘时再单独提供“导出副本 / 移动到文件夹”。

## 1. 两个应用的对照

| 维度 | webPhotoGallery | galleryZip / Gally |
|---|---|---|
| 数据源 | 文件系统图片、视频、实况图 | 压缩包内图片 |
| 目录树 | 文件夹筛选，含子目录开关 | 压缩包列表，点击打开整包 |
| 主视图 | 服务端分页 + 页码跳转 | 网格 / 瀑布流 / 连续阅读，客户端分页 |
| 元数据 | EXIF 拍摄时间、宽高、时长、实况信息 | 基本只有文件名/序号，宽高需解压后才知道 |
| 缩略图 | 大于阈值才生成 1024px 缓存 | 没有缩略图，网格直接加载原图 |
| 打开成本 | 即时 | 首次打开会全量解压整个压缩包 |
| 收藏 | 文件移动到 `收藏/` | 导出副本到 `fav_images/` |
| 分组 | 文件移动到 `分组/组名/` | 没有分组 |
| 删除 | 图片/视频移到回收站 | 整个压缩包移到回收站 |
| 阅读进度 | 没有 | 有，按缓存索引保存 |
| 最近浏览 | 没有 | 有设计，但当前 `recent` 未返回（功能实际缺失） |
| 缓存 | 缩略图 / 预览图 / 实况视频 | 整包解压，按 LRU 限制 2GB |
| 鉴权 | 持久 cookie，改密码全端失效 | 进程内存 session，重启后需重新登录 |
| 格式 | 图片 + 视频 + 实况 | zip/cbz 开箱即用；rar/7z 可选依赖 |
| 搜索 | 文件名实时过滤 | 目录/压缩包名过滤 |
| 移动端 | 抽屉侧栏、灯箱、滑动切换 | 抽屉侧栏、触屏翻页、工具栏折叠 |

两个应用已经解决了很多相同问题：本地 HTTP 服务、SQLite、密码、目录树、响应式、深色 UI、分页/无限滚动、回收站、缓存清理。合并的价值主要在于 **一套外壳 + 一套基础设施 + 两种内容模型**，而不是把两套代码硬拼在一起。

## 2. 结合方式的选择

### 方案 A：一个应用、一次扫描、两个图库（推荐）

顶部切换“文件夹图库 / 压缩包图库”：

- 扫描：同一份根目录列表，一次遍历同时发现文件夹媒体和压缩包；结果进同一个数据库。
- 文件夹图库：现有照片能力，目录树过滤文件夹。
- 压缩包图库：目录树选压缩包，右侧进入阅读器；另有“最近阅读”“收藏页”。
- 共享设置、扫描、缓存、收藏、搜索、托盘；切换视图不重新扫描、不丢各自状态。

优点：扫描和配置只有一套；两个图库各自保留最合适的交互；压缩包百万级内页不会拖垮文件夹查询；删除/收藏语义不会互相污染。

### 方案 B：全部混成一个媒体库

把所有压缩包内页也建成 `media` 记录，和照片一起进瀑布流、时间线、搜索。

优点：概念上最“统一”，可以全局搜索/全局收藏。

代价：压缩包一更新，内页 ID 全部失效；百万级 entry 的索引、缩略图、EXIF 成本很高；照片的“按拍摄时间”与漫画的“按页码顺序”冲突；批量删除/移动对内页没有意义。第一版不建议。

### 方案 C：两个独立进程/端口

不推荐。设置、鉴权、托盘、单实例、缓存都要做两套，和“结合”目标相反。

**选择 A。** 后续如果确实需要，可以在 A 之上加“全局收藏/全局搜索”，不必先把数据模型混在一起。

## 3. 统一产品结构

### 3.0 一次扫描、两个视图

```text
扫描根目录（一份列表）
        │
        ├─ 文件夹媒体收集器 ──► media 表 ──► 文件夹图库
        └─ 压缩包收集器     ──► archives 表 ──► 压缩包图库
```

- 扫描弹窗同时显示两类进度：媒体文件数、压缩包数、新增/更新/移除/错误。
- 每个根目录可选“扫描文件夹媒体 / 扫描压缩包”，默认全开；不需要为两类内容各配一份目录。
- 两个图库共用同一套根目录树；文件夹图库显示媒体计数，压缩包图库显示压缩包计数/封面。
- 页面切换只换数据源和布局，不触发扫描；各自的筛选、排序、列数、滚动位置用独立状态保存。
- 顶部切换器显示两类数量（照片/视频/压缩包），让用户一眼知道扫描是否两边都有结果。

### 3.1 文件夹图库

保留现有能力：

- 视图：全部 / 图片 / 视频 / 实况 / 时间线；收藏目录在顶层独立页面浏览。
- 目录树筛选、含子目录、文件名搜索、列数、排序、服务端分页、页码显示与跳页。
- 多选批量：收藏、移入分组、重做缩略图、删除。
- 灯箱：键盘、触摸滑动、倍速、实况播放、下载原图、收藏、删除，以及跨分页的上一张 / 下一张。

改动点：

- 收藏/分组改为虚拟集合（见 3.3）。
- 网格默认始终走缩略图，不再让 ≤3MB 的图直接回原图（移动端流量更可控）。
- 时间线仍按 `taken_at`；视频继续用文件时间兜底，但 UI 标注“文件时间”。

### 3.2 压缩包图库（书架）

保留 Gally 的能力：

- 目录树（可折叠、可过滤、可隐藏）；“最近阅读”虚拟分组。
- 网格 / 瀑布流（从左到右阅读顺序）/ 连续阅读三种模式。
- 列数、排序（包内顺序 / 文件名自然排序）、每页张数、跳页、继续阅读。
- 阅读进度、最近浏览、整包删除、缓存清除（单包/全部）。
- zip 中文文件名 GBK 修正、`__MACOSX`/隐藏文件过滤。

改进点：

- **打开不再全量解压**：先返回 entry 列表，再按需生成缩略图/原图。
- **补上缩略图**：网格/瀑布流不再加载原图。
- **修复“最近浏览”**：Gally 的 `db.list_recent()` 没有被 `_tree_payload` 使用，当前实际不显示。
- **稳定收藏/进度**：Gally 的 archive id 是路径哈希，压缩包一移动进度/收藏就丢；新库用路径 + 内容指纹，并在移动时做名称回退匹配。
- **缓存状态语义**：从“整包已解压”改为“有缩略图/有原图缓存”，tooltip 说明。

### 3.3 收藏与分组：虚拟集合

两个旧应用的收藏语义不同（移动 vs 导出副本），合并后采用：

- `collections`：收藏、分组都是集合；默认有“收藏”。
- `collection_items`：可以指向文件夹媒体，也可以指向压缩包内页。
- 文件夹图片收藏时：写入虚拟收藏集合，同时复制一份原文件到可配置的收藏目录；取消收藏只删集合记录，不删除副本。
- 扫描时把 `favorite_dir` 作为独立来源扫描，媒体表用 `source='library' | 'favorite'` 区分；主图库只查 library，收藏目录页面只查 favorite，即使收藏目录位于普通扫描根目录内也不会混入主图库。
- 收藏目录页面有独立分页、搜索、排序和灯箱；详情页不再显示“收藏”按钮，避免对副本再次收藏。删除副本只影响收藏目录，不影响文件夹图库里的原图。
- 收藏/分组不移动原文件；删除媒体时移动到可配置的删除目录，并清理集合引用和缓存。
- 需要落盘时提供独立动作：
  - 文件夹媒体：`导出副本` / `移动到文件夹`（可选）。
  - 压缩包内页：`导出副本`（等价 Gally 的 fav_images）。
- 迁移时，旧的 `收藏/`、`分组/` 物理目录可作为普通扫描目录导入，或按目录内容生成集合；不把文件搬回去。

这样压缩包内页也能收藏、分组，且不会出现“收藏一张图要把整个 zip 拆开”的尴尬。

## 4. 统一数据模型（SQLite）

两张主表分开，避免多态外键；收藏/最近用 `item_key` 统一引用。

```sql
-- 扫描根目录；同一目录同时扫文件夹媒体和压缩包
CREATE TABLE scan_roots (
  id            INTEGER PRIMARY KEY,
  path          TEXT NOT NULL UNIQUE,
  scan_photos   INTEGER NOT NULL DEFAULT 1,
  scan_archives INTEGER NOT NULL DEFAULT 1,
  created_at    TEXT NOT NULL
);

-- 文件夹图库：文件系统媒体
CREATE TABLE media (
  id          INTEGER PRIMARY KEY,
  path        TEXT NOT NULL UNIQUE,
  name        TEXT NOT NULL,
  folder      TEXT NOT NULL,
  kind        TEXT NOT NULL,            -- image | video
  is_live     INTEGER NOT NULL DEFAULT 0,
  live_kind   TEXT,                     -- embedded | pair
  live_path   TEXT,
  live_offset INTEGER,
  size        INTEGER NOT NULL DEFAULT 0,
  mtime       INTEGER NOT NULL DEFAULT 0,
  taken_at    TEXT,
  width       INTEGER NOT NULL DEFAULT 0,
  height      INTEGER NOT NULL DEFAULT 0,
  duration    REAL,
  thumb_key   TEXT,
  missing     INTEGER NOT NULL DEFAULT 0,
  indexed_at  TEXT
);
CREATE INDEX idx_media_folder ON media(folder);
CREATE INDEX idx_media_taken  ON media(taken_at);
CREATE INDEX idx_media_kind   ON media(kind, is_live);

-- 压缩包图库：容器
CREATE TABLE archives (
  id            INTEGER PRIMARY KEY,
  path          TEXT NOT NULL UNIQUE,
  name          TEXT NOT NULL,
  size          INTEGER NOT NULL DEFAULT 0,
  mtime         INTEGER NOT NULL DEFAULT 0,
  fingerprint   TEXT NOT NULL,          -- hash(path|size|mtime)
  entry_count   INTEGER NOT NULL DEFAULT 0,
  image_count   INTEGER NOT NULL DEFAULT 0,
  cover_entry   INTEGER,
  indexed_at    TEXT,
  missing       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_archives_path ON archives(path);

-- 压缩包内页；懒索引：首次打开/后台索引时写入
CREATE TABLE archive_entries (
  archive_id  INTEGER NOT NULL,
  idx         INTEGER NOT NULL,         -- 包内自然排序后的序号
  name        TEXT NOT NULL,
  raw_name    TEXT,
  size        INTEGER NOT NULL DEFAULT 0,
  crc         INTEGER,
  is_image    INTEGER NOT NULL DEFAULT 1,
  width       INTEGER NOT NULL DEFAULT 0,
  height      INTEGER NOT NULL DEFAULT 0,
  taken_at    TEXT,
  thumb_key   TEXT,
  PRIMARY KEY (archive_id, idx)
);

-- 虚拟集合：收藏 / 分组
CREATE TABLE collections (
  id         INTEGER PRIMARY KEY,
  name       TEXT NOT NULL UNIQUE,
  kind       TEXT NOT NULL,             -- favorite | group
  created_at TEXT NOT NULL
);
CREATE TABLE collection_items (
  collection_id INTEGER NOT NULL,
  item_key      TEXT NOT NULL,          -- m:<media_id> | a:<archive_id>:<idx>
  kind          TEXT NOT NULL,          -- media | archive_entry
  added_at      TEXT NOT NULL,
  PRIMARY KEY (collection_id, item_key)
);

-- 阅读进度 / 最近浏览
CREATE TABLE progress (
  archive_id INTEGER PRIMARY KEY,
  last_index INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL
);
CREATE TABLE recent (
  item_key  TEXT PRIMARY KEY,
  viewed_at TEXT NOT NULL
);

CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
```

要点：

- `archives.fingerprint` 变化 = 包被替换/修改；旧 entry、缩略图、缓存全部作废，按名称尽量保留进度。
- `archive_entries` 懒索引：zip 中央目录很便宜，首次打开即列出；7z/RAR solid 包先列目录，缩略图后台生成。
- `thumb_key` 统一缓存标识；文件夹媒体缩略图走 `thumb_cache_dir`，压缩包内页缩略图走 `zip_cache_dir`。
- `item_key` 让收藏/最近浏览不依赖两张表的外键，跨库引用简单。

## 5. 压缩包引擎

### 5.1 格式与后端

| 格式 | 方案 | 说明 |
|---|---|---|
| zip / cbz | `zip` crate（纯 Rust） | 随机读 entry，开箱即用；处理 zip64、deflate、CRC |
| rar / cbr | `unrar` crate 静态编译，或设置里配置 `UnRAR.exe` | RAR5；unRAR 许可证限制“不能用来重建 RAR 压缩”，仅解压可用 |
| 7z / cb7 | `sevenz-rust` / `sevenz-rust2`，或设置里配置 `7z.exe` | solid 包随机读慢，按“整包后台解压”处理 |

第一版建议：**zip/cbz 必做；rar/7z 作为可配置后端**，和 ffmpeg 一样在设置里检测/浏览/测试，缺失时只影响对应格式。这样单 exe 不被 RAR/7z 的编译与许可证问题卡住。

### 5.2 懒解压策略

- **zip/cbz**：打开时只读中央目录 → 返回 entry 列表；缩略图按需读 entry 解码；大图首次查看时解到缓存文件，之后走 `ServeFile`（支持 Range）。
- **solid 7z / 部分 RAR**：列目录后启动后台顺序解压，页面显示“解压 12/200”，已完成的内页可先看；解压结果按 fingerprint 存 `cache/archives/<fingerprint>/`。
- **不做**“选中压缩包就阻塞到全部解压完”。Gally 当前 `_api_archive` 会先 `cache.get()` 全量解压再返回，大包首开体验很差，必须改。

### 5.3 命名与安全

- zip 文件名：`flag_bits & 0x800` 为 UTF-8；否则按 CP437 字节尝试 GBK 解码（移植 Gally 的 `_zip_name`）。
- 过滤 `__MACOSX/`、隐藏文件、目录项；只保留图片扩展名（后续可加视频）。
- 不把 entry 名直接当磁盘路径；缓存文件一律用 `idx` 命名，下载时才还原文件名。
- 限制单 entry 解压大小、总解压大小、压缩比、图片像素，防解压炸弹。
- 加密压缩包第一版提示“不支持”，后续可加密码输入。

### 5.4 缓存键

```text
照片：      thumb_key = hash("m|" + path + "|" + size + "|" + mtime)
压缩包内页：thumb_key = hash("a|" + archive.fingerprint + "|" + idx + "|" + crc)
```

缓存布局（缩略图与压缩包缓存目录均可在设置中改成相对或绝对路径）：

```text
cache/
  thumbs/<key[:2]>/<key>_grid.jpg
  thumbs/<key[:2]>/<key>_preview.jpg
  archives/<key[:2]>/<key>_grid.jpg
  live/<key>.mp4
```

`thumb_cache_dir` 控制文件夹媒体缩略图与预览；`zip_cache_dir` 控制压缩包封面/内页缩略图。`fingerprint` 变化后按需重建；清除缓存会同时清理两个目录。

## 6. 缩略图与缓存管理

- 文件夹媒体和压缩包内页共用 `thumb_key` + 两档尺寸：网格 `grid`（默认 480–720px，WebP）、阅读/预览 `preview`（默认 1600px，JPEG）。
- 网格一律走缩略图；灯箱/阅读器才取 preview/original。
- 压缩包内页的缩略图从 entry 流解码，不落原图；只有进入阅读器/下载时才落原图缓存。
- 统一缓存上限（默认 2GB，可配）：缩略图 + 压缩包原图 + 实况视频一起算；LRU 按最后访问时间清理。
- 并发控制：同一 `thumb_key` / 同一 archive 只允许一个生成任务；解码用信号量限制并发，避免扫描时 CPU 打满。
- 缓存页：总量、分类占用（文件夹缩略图 / 压缩包 / 实况）、单包清除、全部清除、最近清理记录。

## 7. 扫描：一次遍历，两类结果

- 一份 `scan_roots`，每个根目录可勾选“扫描文件夹媒体 / 扫描压缩包”，默认全开。
- 一次遍历同时收集媒体文件和压缩包；跳过隐藏目录、缓存/回收/导出目录、`$RECYCLE.BIN` 等。
- 扫描结果分两路写入：媒体 → `media`，压缩包 → `archives`；同一个扫描任务、同一份进度。
- 增量：`size + mtime` 未变跳过；压缩包 `fingerprint` 变化才重新索引。
- 压缩包扫描阶段只 `stat`，不打开；`entry_count/cover` 由后台索引队列补，或在首次打开时补。
- 删除清理：根目录内本次未发现的记录删除；范围外但文件还在的只同步 size/mtime；孤儿缩略图/解压缓存一并清理。
- 扫描进度：保留轮询接口（简单稳定），弹窗显示阶段/当前文件/媒体新增更新移除/压缩包新增更新移除/错误；可“后台运行”。
- 扫描结束后两个图库各自刷新，不需要用户手动切换或重新扫描。

## 8. API 草案

```text
GET  /api/auth/status           -> { required, authed, version }
POST /api/auth/login            -> set-cookie
POST /api/auth/logout

GET  /api/settings              -> 全量配置（密码脱敏）
PUT  /api/settings              -> 保存；标记 restart_required 字段
POST /api/scan                  -> 启动扫描
GET  /api/scan/status           -> 进度
POST /api/choose-directory      -> 桌面壳原生目录选择（Tauri command）

# 总览 / 文件夹图库
GET  /api/summary                                -> { photos, videos, archives, favorites, last_scan_at }
GET  /api/libraries/summary                      -> { photos, videos, archives, last_scan_at }
GET  /api/tree?library=photos&view=              -> 文件夹树（媒体计数）
GET  /api/photos?view=&folder=&tree=&search=&ym=&sort=&dir=&offset=&limit=&source=
                                                -> source=library 默认主图库；source=favorite 收藏目录
GET  /api/months
GET  /api/groups
POST /api/batch                 -> favorite | delete | add_to_group | regen_thumb
POST /api/media/{id}/favorite   -> { favorite: true | false }
POST /api/media/{id}/delete     -> 移动到删除目录，清理索引/收藏/缓存
GET  /api/media/{id}/thumb
GET  /api/media/{id}/preview
GET  /api/media/{id}/file?dl=1

# 压缩包图库
GET  /api/tree?library=archives                  -> 压缩包树（包数量）
GET  /api/archives?folder=&search=&sort=          -> 书架卡片（封面/数量/进度）
GET  /api/archives/{id}                           -> entry 列表 + progress + 缓存状态
GET  /api/archives/{id}/entries/{idx}/thumb
GET  /api/archives/{id}/entries/{idx}/preview
GET  /api/archives/{id}/entries/{idx}/file?dl=1
POST /api/archives/{id}/progress
POST /api/archives/{id}/delete                    -> 移到回收站
POST /api/archives/{id}/cache/drop

# 集合 / 最近
GET  /api/collections
POST /api/collections/{id}/items                  -> { item_key }
DELETE /api/collections/{id}/items/{item_key}
GET  /api/recent

# 缓存
GET  /api/cache
POST /api/cache/clear

# 桌面客户端
POST /api/app/open-browser      -> 在服务器本机调用系统浏览器打开图库
```

所有 `/api/*` 未授权返回 401；前端统一跳登录。错误返回 `{ error, code }`，不要 HTML。桌面客户端启动时带一次性的 `x-gallery-client` 请求头，只用于本机设置窗免密；浏览器没有这个头，仍需密码。

## 9. UI 信息架构（Nuxt UI）

- 顶部：品牌、`文件夹图库 / 压缩包图库` 分段切换（带数量）、搜索、扫描、缓存、设置。
- 切换器记住上次选择；首次使用显示两个入口卡片，说明两个库的区别，避免用户不知道点哪里。
- 文件夹图库：左侧目录树；顶部分类标签；瀑布流；底部多选栏；灯箱。
- 压缩包图库：左侧“最近阅读 / 收藏页 / 目录树”；右侧书架卡片；打开后进入阅读器（工具栏 + 网格/瀑布流/连续）。
- 阅读器工具栏：模式、列数、排序、每页张数、跳页、继续阅读、删除、清本包缓存；折叠时只保留分页。
- 设置：分“常规 / 扫描目录 / 文件夹图库 / 压缩包图库 / 缓存 / 网络与安全 / 启动与托盘 / 迁移”八个分区。
- 组件：`UButton / UInput / USelect / USlider / USwitch / UCheckbox / UModal / UProgress / UTabs / UBadge / UTooltip / UDropdownMenu / UToast / USkeleton / UEmpty`。
- 瀑布流：文件夹媒体用 CSS `columns`（视觉优先）；压缩包阅读器用 JS 横向轮流分列（阅读顺序优先），两种模式不要混用。
- 移动端：同一套页面；侧栏抽屉；输入框 ≥16px；阅读器触屏翻页；灯箱缩放/拖动。

## 10. 桌面壳

- Tauri 2：内嵌 axum；客户端主窗口只加载 `/desktop` 设置页，不内嵌图库页面；图库通过托盘菜单或设置页按钮调用系统浏览器打开。
- 访问密码只保护 Web/局域网访问；桌面客户端启动时用一次性令牌访问设置 API，避免开启密码后锁死本机设置窗。
- 主题：深色/浅色两套变量，右上角切换；WEB 设置页隐藏桌面体验，只保留浏览器相关项。
- 关闭按钮 → 隐藏到托盘；托盘菜单：打开图库 / 立即扫描 / 客户端设置 / 退出。
- 单实例：第二次启动唤起已有设置窗口，`--settings` 等参数转发给第一个实例。
- 自启动：注册表 Run + `--minimized`；设置页开关；说明是“登录后启动”，不是 Windows 服务。
- 端口占用：原生对话框提示，直接打开设置改端口；保存后优雅重启服务。
- 首次关闭到托盘时提示一次“仍在托盘运行”。

## 11. 迁移工具

支持三代旧数据，全部只读，导入到新库：

| 来源 | 文件 | 迁移内容 |
|---|---|---|
| 旧版照片相册 | `album.db`（`photos` 表）+ 大写 `config.json` | 路径、文件名、大小、宽高、`create_time` → `taken_at` 兜底；type 按扩展名推断；缩略图 300px 默认不复用 |
| Flask 照片库 | `gallery.db`（`media` 表）+ 小写 `config.json` + `paths.txt` | 全字段映射（含 live/taken_at/token）；可选择性复用 1024px 缩略图/预览/实况 mp4 |
| Gally 压缩包 | `gally.db` + `config.json` + `dirs.txt` | 压缩包路径、阅读进度、收藏页（`fav_images`）、最近历史；entry 索引按新包重建；导出的收藏副本可按文件名匹配回 entry |

规则：

- 扫描根目录取 `paths.txt` + `config.SCAN_PATHS` + `dirs.txt` 的并集；去重、校验存在性。
- 配置键大小写归一化；端口、密码、分页、缩略图尺寸、缓存/回收/收藏/分组目录映射到新配置。
- 旧照片的 `收藏/`、`分组/` 是物理目录：可导入为普通扫描目录，或按内容生成同名集合，不移动文件。
- 压缩包进度按“路径 + entry 名称”匹配；包更新导致序号变化时尽量按名称恢复。
- 导入前显示摘要（将导入多少照片/压缩包/进度/收藏，哪些路径不存在），导入后输出报告。
- 独立 CLI（`--migrate <旧目录>`）+ 首次启动向导两种入口；新库先写临时文件，成功后原子替换。

## 12. 技术栈与仓库布局

```text
webPhotoGallery/                  # 一个仓库
├─ legacy/
│  ├─ python-photo/               # 现有 Flask 代码（保留对照/迁移）
│  └─ gally/                      # Gally 源码（迁移参考，需确认是否复制进来）
├─ server/                        # Rust: axum + rusqlite + 扫描/缩略图/压缩包
├─ web/                           # Nuxt 4 + Nuxt UI，ssr:false
├─ docs/
├─ scripts/                       # 构建、生成测试压缩包、迁移测试
├─ output/                        # 构建产物（按现有偏好）
└─ README.md
```

Rust 侧候选：

- `axum` + `tokio` + `tower-http`（静态资源、Range、压缩）
- `rusqlite`（bundled）+ WAL；写操作用单写连接/互斥
- `image` + `kamadak-exif`；AVIF 走 `image` 原生解码；HEIC 在 Windows 上走系统 WIC / HEIF 扩展，缺失时可再补 libheif DLL
- `zip`、`unrar`、`sevenz-rust`；`walkdir`；`sha2` / `hmac` / `cookie`
- `rust-embed` 嵌入前端；`tracing` 日志；`serde` 配置
- `tauri` 2 + 托盘/单实例/自启动插件

构建：Rust 默认 debug；产物放 `output/`；调试版 `项目名-debug-版本号.exe`，正式版 `项目名.exe`，单文件、同名覆盖、不打 zip。

## 13. 风险与决策点

1. **收藏语义**：虚拟集合（推荐，安全、跨库）vs 保持物理移动（老用户习惯）。这是最大的产品决策。
2. **压缩格式范围**：v1 只做 zip/cbz，还是同时上 rar/7z（unRAR 许可证、7z solid 性能、构建复杂度）。
3. **是否全混合**：文件夹媒体和压缩包内页是否要进同一个瀑布流/时间线（不推荐 v1；当前方案是页面切换两个图库）。
4. **HEIC 方案**：libheif 嵌入 DLL（推荐 v1）vs 静态链接。
5. **压缩包内视频/实况**：v1 不做，后续按需。
6. **百万级 entry 的 DB 体积**：懒索引 + 只存图片 entry；必要时 archive_entries 用独立库/分表。
7. **Tauri 外部 URL 安全**：只监听 `127.0.0.1`/局域网，密码保护；不要把端口暴露公网。
8. **便携 exe 移动后自启动失效**：启动时检测注册表路径，提示重新注册。

## 14. 里程碑

- **M0 基础**：已完成。仓库布局、配置/DB schema、鉴权、扫描根目录、文件夹图库 API + Nuxt 外壳。
- **M1 压缩包核心**：已完成。zip/cbz 后端、entry 列表、懒缩略图、书架/详情、缩略图/单页/双页/条漫、进度。
- **M2 统一集合**：进行中。迁移 CLI 已完成（album.db / gallery.db / gally.db）；文件夹图库的灯箱收藏/删除、收藏目录独立扫描与页面已接入，分组页面待接。
- **M3 桌面与增强**：已完成桌面壳（Tauri 托盘/单实例/自启动/关闭到托盘）与 HEIC WIC；rar/7z、收藏页、移动端继续打磨。

每个里程碑结束都产出可运行的 debug exe，放 `output/`，并在虚拟桌面做冒烟测试，避免干扰主桌面。
