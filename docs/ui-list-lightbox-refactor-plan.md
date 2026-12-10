# 相屿列表与灯箱统一架构方案

- 状态：已确认，进入实施
- 日期：2026-12-10
- 范围：文件夹图库、时间线、收藏目录、压缩包库、压缩包阅读页、灯箱、设置页相关字段
- 原则：前端交互统一；分页、搜索、排序由后端执行；功能只增不减

## 1. 目标

把当前五类列表里重复的搜索、排序、列数、页码、触底加载、回到顶部和灯箱逻辑收敛成一套可复用结构，同时保留各页面自己的数据源和特殊区域。

最终结构：

```text
GalleryListPage
├─ GalleryListToolbar
│  ├─ 搜索
│  ├─ 排序方式 + 方向
│  ├─ 显示列数
│  └─ 页码跳转
├─ 页面专属区域 slot
│  ├─ 文件夹图库视图切换
│  ├─ 时间线设置
│  └─ 压缩包库特殊卡片
├─ 统一列表主体 slot
│  ├─ PhotoGrid
│  ├─ ArchiveLibraryGrid
│  └─ ArchiveEntryGrid
├─ 触底加载 / 回到顶部
└─ 灯箱 slot
```

四个非时间线列表分别使用适配器：

- 文件夹图库：`useGallery`
- 收藏目录：`useFavoriteGallery`
- 压缩包库：`useArchiveGallery`
- 压缩包阅读页：`useArchiveReader`

时间线不再作为媒体筛选 tab，而是文件夹图库的第二种显示模式。

## 2. 文件夹图库双模式

### 2.1 状态拆分

当前 `view` 同时承担媒体筛选和时间线，拆成两个状态：

```ts
type GalleryMediaFilter = 'all' | 'image' | 'video' | 'live'
type GalleryDisplayMode = 'grid' | 'timeline'
```

- `mediaFilter`：全部 / 照片 / 视频 / 实况。
- `displayMode`：网格 / 时间线。
- 两种模式共用 `mediaFilter`。
- 旧状态 `view === 'timeline'` 映射为 `displayMode = 'timeline'`、`mediaFilter = 'all'`。
- 旧列表位置键失效一次；新的位置键包含 `displayMode + mediaFilter + folder + search + sort + dir`。

### 2.2 界面

- 页面顶部提供“网格 / 时间线”模式切换。
- 媒体筛选保持“全部 / 照片 / 视频 / 实况”四个 tab，两种模式都显示。
- 网格模式：搜索、排序、显示列数、页码跳转。
- 时间线模式：搜索、媒体筛选、跨度、按小时分隔、时间线列数上限、右侧快速导航；不显示普通排序、普通列数和页码跳转。
- 时间线保留自己的分组折叠、时间窗口和触底加载。
- 时间线的“列数上限”与网格“显示列数”继续分开保存。

### 2.3 后端

- `/api/photos` 的 `view` 继续表示媒体筛选。
- 新增 `mode=timeline` 或 `timeline=1` 触发时间线排序与时间窗口逻辑。
- 旧请求 `view=timeline` 继续兼容。
- `/api/timeline` 接收媒体筛选，返回筛选后的桶。
- 时间线搜索、筛选、分页在后端执行。

## 3. 压缩包条目时间

压缩包索引只读 ZIP 中央目录，不打开、不解压条目，不解析 EXIF。

- `ZipEntryMeta` 增加 `mtime`，从中央目录的 DOS 最后修改日期和时间转换。
- `archive_entries` 增加 `mtime INTEGER NOT NULL DEFAULT 0`。
- `index_zip` 写入 `mtime`。
- `ArchiveEntry` JSON 增加 `mtime`。
- 压缩包条目不再产生 `taken_at`。

压缩包库和压缩包阅读页不显示“拍摄时间”排序，只显示：

- 修改时间
- 文件名
- 文件大小

设置默认排序为“拍摄时间”时：

- 压缩包库回退文件名。
- 压缩包阅读页回退修改时间；修改时间为空再回退文件名。

旧压缩包索引不单独迁移，下一次全量扫描时由 `index_zip` 重建；重建前按文件名排序。

## 4. 后端分页/搜索/排序

### 4.1 文件夹图库与收藏目录

`/api/photos` 已支持 `search / sort / dir / offset / limit`，保持接口形状。

前端页码跳转改为：

```text
offset = (page - 1) * pageSize
```

跳页后只保留第 n 页，不补加载第 1 到 n-1 页；触底请求第 n+1 页并追加。

后端排序补充：

```sql
COALESCE(NULLIF(taken_at, ''), 文件修改时间)
```

确保拍摄时间缺失时按修改时间回退。

### 4.2 压缩包库

`/api/archives` 增加：

- `offset`
- `limit`
- `search`
- `sort`
- `dir`

返回：

```json
{
  "featured": null,
  "items": [],
  "total": 3,
  "regular_total": 2,
  "offset": 0,
  "limit": 60,
  "has_more": true
}
```

- `featured` 是特殊卡片，单独返回，不进入 `items`。
- `total` 是全部匹配压缩包数，包含特殊卡片，用于页头总数展示。
- `regular_total` 是普通网格分页口径，不含特殊卡片；页码、触底加载和 `has_more` 都用它。
- 特殊卡片只在“无搜索 + 第 1 页”显示。
- 搜索时隐藏特殊卡片，匹配的压缩包进入统一网格。
- 第 2 页起不返回特殊卡片，但 `total` 保持稳定。
- 已索引和未索引压缩包合并为同一个网格；未索引项使用默认封面，保留状态和点击建立索引行为。

### 4.3 压缩包阅读页

`/api/archives/:id/entries` 增加：

- `offset`
- `limit`
- `search`
- `sort=mtime|name|size`
- `dir`

返回：

```json
{
  "items": [],
  "total": 0,
  "offset": 0,
  "limit": 60,
  "has_more": true
}
```

- `total` 只统计图片条目。
- 搜索匹配条目文件名。
- 稳定排序使用 `mtime + idx`。
- 页码跳转直接按 offset 请求第 n 页。
- 阅读进度按条目稳定 `index` 保存；搜索状态使用搜索结果序列，不覆盖原进度；退出搜索恢复原进度；保存条目不在结果中时从第一页开始。

### 4.4 设置

`update_settings` 的排序白名单增加 `taken_at`。

设置页名称与列表一一对应：

- 列表展示方式
- 列表默认排序
- 列表每页数量
- 列表卡片信息
- 图片详情信息

## 5. 卡片显示

新增统一卡片显示配置：

```ts
interface CardDisplay {
  name: boolean
  size: boolean
  dimensions: boolean
  takenAt: boolean
  folder: boolean
}
```

- `PhotoCard`、`ArchiveCard`、`ArchiveLibraryCard` 都从同一份设置读取。
- 压缩包卡片不显示“拍摄时间”，时间统一显示为修改时间。
- 删除工具栏“显示”菜单。
- 删除 `gallery.list.display` 本地覆盖逻辑。
- 卡片信息设置实时生效。
- 每个列表仍保留自己的排序选择；设置只负责默认值，不覆盖用户当前手选排序。

## 6. 灯箱

先取现有 `Lightbox.vue` 与 `ArchiveLightbox.vue` 的功能并集，再按数据源能力隐藏按钮。

能力矩阵：

| 页面 | 收藏 | 取消收藏 | 删除 | 视频控制 |
|---|---|---|---|---|
| 文件夹图库 | 有 | 有 | 有 | 有 |
| 时间线 | 有 | 有 | 有 | 有 |
| 收藏目录 | 无 | 有 | 无 | 有 |
| 压缩包阅读页 | 有 | 有 | 无 | 无 |

统一范围：

- 缩放、拖拽、双击、滚轮、触摸、键盘、焦点、幻灯片、详情面板、下载、收藏。
- 压缩包阅读进度、视频倍速/循环等差异能力保留。
- 信息面板统一服从“图片详情信息”设置。
- 压缩包名称作为来源标签常显，压缩包路径受“显示所在文件夹”控制。
- 压缩包时间字段显示为“修改时间”。

## 7. 实施顺序

1. 压缩包条目 `mtime`、数据库字段、索引写入。
2. `/api/archives` 分页与特殊卡片独立返回。
3. `/api/archives/:id/entries` 分页、搜索、排序。
4. `/api/photos` 排序回退和设置白名单。
5. 共享卡片显示配置。
6. 共享列表工具栏与分页适配器。
7. 文件夹图库双模式。
8. 收藏、压缩包库、压缩包阅读页接入。
9. 灯箱统一与能力开关。
10. Rust 测试、Nuxt 生成、桌面 debug 构建和页面回归。

## 8. 验收

- 五类列表的搜索、排序、分页、触底加载、回到顶部可用。
- 页码跳转直接请求目标页；收藏、压缩包库、压缩包阅读页一致。
- 压缩包特殊卡片只在无搜索第 1 页显示，不参与分页计数。
- 压缩包条目按 ZIP 修改时间排序，不出现拍摄时间选项。
- 卡片信息完全由设置控制，工具栏不再有“显示”菜单。
- 灯箱在不同页面只隐藏不适用按钮，不删除已有功能。
- 功能清点无减少；发现遗漏先确认再处理。
