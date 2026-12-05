# 光影库 · 本地双图库

Rust + Nuxt 4 + Nuxt UI 的本地图库桌面应用。一次扫描同时发现**文件夹里的照片/视频**、**压缩包相册**，以及**独立扫描的收藏目录**，在顶部切换三个独立视图：

- **文件夹图库**：瀑布流分页、页码跳转、时间线、目录树、视频/实况、灯箱上下张、下载/删除/收藏、手机网页访问。
- **压缩包图库**：书架、缩略图网格、单页 / 双页 / 条漫阅读、阅读进度、当前页下载。
- **收藏目录**：只显示设置中收藏目录里的媒体；该目录独立扫描，不与文件夹图库混合。

桌面客户端窗口只显示**应用设置**，不内嵌图库页面；图库由托盘菜单或设置页的「打开图库」调用系统浏览器打开。浅色 / 深色主题可在右上角切换。

旧的 Python 版本（`app.py`、`galleryZip/`）保留作迁移参考；新实现不依赖旧数据格式。

## 技术栈

| 层 | 实现 |
|---|---|
| 服务端 | Rust / axum / SQLite（rusqlite bundled）/ image / zip |
| 前端 | Nuxt 4、@nuxt/ui、Tailwind、lucide |
| 桌面壳 | Tauri 2（托盘、单实例、自启动、关闭到托盘） |
| 打包 | 前端通过 `rust-embed` 编进服务端，最终单 exe |

## 开发与构建

```powershell
# 1. 前端（必须先构建，Rust 编译时会嵌入产物）
cd web
npm install
npm run generate

# 2. 服务端（独立运行 / 调试）
cd ..\server
cargo build
.\target\debug\gallery-server.exe --base D:\code\webPhotoGallery\devdata --no-open

# 3. 桌面版（含托盘）
cd ..\desktop
cargo build
.\target\debug\gallery-desktop.exe
```

> `cargo` 不在 PATH 时使用 `C:\Users\<用户>\.cargo\bin\cargo.exe`。
> 修改前端后需要重新 `npm run generate`，再重新编译 Rust；否则 exe 里仍是旧页面。

### 产物

按项目约定输出到根目录 `output/`，单文件、同名覆盖、不打 zip：

```powershell
# 调试版
output\光影库-debug-0.1.0.exe
output\gallery-migrate-debug-0.1.0.exe

# 正式版（需要 release 时）
output\光影库.exe
```

## 数据目录

优先级：

1. 环境变量 `GALLERY_HOME`
2. exe 同目录（可写时，便携模式）
3. `%LOCALAPPDATA%\Gallery`

目录内包含：

```
config.json     配置
gallery.db      SQLite 索引
cache/thumbs    缩略图 / 预览缓存（可在设置中改到其他位置）
cache/archives  压缩包封面和内页缩略图缓存（可在设置中改到其他位置）
收藏/           收藏图片副本（可配置）
trash/          删除图片的回收目录（可配置）
```

`config.json` 主要字段：`host`、`port`、`password`、`scan_roots`、`scan_photos`、`scan_archives`、`thumb_size`、`preview_size`、`page_size`、`thumb_cache_dir`、`zip_cache_dir`、`trash_dir`、`favorite_dir`、`ffmpeg_path`、`autostart`、`close_to_tray`、`start_minimized`。目录字段支持相对路径（按数据目录解析）或绝对路径。

每次扫描会在扫描普通目录的同时，单独扫描 `favorite_dir`，把结果标记为「收藏来源」，只出现在「收藏目录」页面；即使收藏目录位于普通扫描根目录内部，也不会混入文件夹图库。

手机访问：把 `host` 设为 `0.0.0.0`，手机与电脑同一局域网，访问 `http://电脑IP:端口`。建议设置访问密码。

## 桌面版行为

- **客户端窗口**：只加载 `/desktop` 应用设置页，不再内嵌图库；关闭按钮默认隐藏到托盘。设置页右上角有「打开图库」，也可以用托盘菜单。
- **托盘菜单**：打开图库（系统浏览器）/ 立即扫描 / 客户端设置 / 退出。左键单击托盘图标打开客户端设置。
- **单实例**：再次启动会唤起已有设置窗口，不会起第二个服务。
- **关闭到托盘**：默认开启；关闭按钮隐藏窗口，服务和扫描继续运行。
- **开机自启**：设置页开关保存后，桌面壳会轮询配置并写/删注册表 `HKCU\...\Run`，启动参数带 `--minimized`。
- **启动最小化**：开机自启时不弹窗，只显示托盘图标。
- **主题**：右上角太阳 / 月亮按钮在深色和浅色之间切换，选择保存在本机浏览器存储中。
- **访问密码**：在客户端设置里开启，只保护浏览器（包括手机）访问；客户端设置窗使用本机启动令牌免密，不会因为开启密码而把自己锁在外面。
- **Web 设置**：浏览器里的设置页只显示扫描、显示/性能、ffmpeg、网络、缓存和关于；「桌面体验」只在客户端设置中显示。
- **ffmpeg**：启动时检测 PATH / 常见安装目录；设置页可手动指定 `ffmpeg.exe` 并测试。没有 ffmpeg 不影响图片浏览，只影响视频缩略图和时长。
- **端口/监听地址**：修改后需要重启应用；桌面窗口的 URL 在启动时确定。

## 压缩包支持

- v1：`zip` / `cbz`，支持 GBK 文件名、过滤 `__MACOSX` / `.DS_Store` / `Thumbs.db`。
- 扫描时记录 `rar` / `7z` / `cbr` / `cb7` 档案，但暂不解析条目；后续可接 7-Zip / UnRAR 后端。
- 压缩包缩略图按条目懒生成，默认缓存在 `cache/archives`；可在设置中改到自定义目录，清除缓存会同时清理缩略图和压缩包缓存。
- 阅读进度按压缩包保存；移动压缩包后按路径重新匹配。

## 旧数据迁移

迁移工具会识别三类旧库：

| 旧应用 | 文件 | 迁移内容 |
|---|---|---|
| 早期相册 | `album.db`（`photos` 表） | 路径、文件名、目录、尺寸、拍摄时间 |
| Python 版 webPhotoGallery | `gallery.db`（`media` 表，`type` 列） | 媒体、实况配对、视频时长、拍摄时间 |
| Gally 压缩包浏览器 | `gally.db`（`archives` 表） | 压缩包、阅读进度、单图收藏 |

```powershell
# 预演：只统计，不写新库
output\gallery-migrate-debug-0.1.0.exe `
  --source D:\code\webPhotoGallery\dist `
  --base D:\GalleryData `
  --dry-run

# 正式迁移（默认跳过源文件已不存在的记录）
output\gallery-migrate-debug-0.1.0.exe `
  --source D:\code\webPhotoGallery\dist `
  --base D:\GalleryData
```

选项：

- `--keep-missing`：连源文件已不存在的旧记录也导入（标记 `missing=1`，不会出现在图库中）。
- `--no-config`：不把旧 `SCAN_PATHS` / `dirs.txt` 合并进新配置。
- `--dry-run`：只输出统计。

迁移完成后启动桌面版，到设置页确认扫描目录，点一次「扫描」重建索引和缩略图。旧缩略图不复制，按新尺寸重新生成。

## 当前限制

- HEIC：依赖系统 HEIF 解码能力；当前版本不会随 exe 释放 libheif。浏览器不支持 HEIC 时会显示“无法预览”，可下载原图。AVIF 由 `image` / 浏览器原生支持。
- rar / 7z 尚未解析。
- 收藏操作会把原文件复制到收藏目录，并保留虚拟收藏记录；「收藏目录」页面来自对收藏目录的独立扫描。取消收藏只移除集合记录，不删除收藏目录里的副本。
- 在收藏目录页面删除的是该副本本身，会移动到删除目录；文件夹图库里的原图不受影响。
- 删除采用软删除：文件移动到删除目录，数据库记录、收藏引用和缩略图缓存一并清理。
- 灯箱的上一张 / 下一张在当前筛选结果中跨分页连续浏览，到首尾会回到另一端。
- 旧 Python `app.py` 仍保留在根目录作对照，不参与新构建。
