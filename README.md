# 相屿 · 本地双图库

相屿是一个 **Windows 本地优先** 的照片/视频与压缩包图库桌面应用。一次扫描即可同时浏览文件夹媒体和压缩包相册，所有索引、缩略图和缓存都保存在本机。

[下载最新版](https://github.com/zero6363/webPhotoGallery/releases/latest) · [GitHub 仓库](https://github.com/zero6363/webPhotoGallery)

## 功能

- **文件夹图库**：瀑布流、等比网格、1–16 列、目录树、时间线、分页跳转、视频/实况、灯箱、详情面板、收藏、下载、删除。
- **时间线**：日/周/月/年跨度，按时间分组折叠，右侧快捷导航；触底自动加载下一页，支持回到顶部。
- **压缩包图库**：`zip` / `cbz` 书架与原图网格，支持封面、包内浏览、排序、分页、灯箱、收藏和删除压缩包。
- **收藏目录**：独立扫描收藏目录，不与主图库混合；取消收藏不会删除原图。
- **桌面客户端**：托盘、单实例、关闭到托盘、开机自启、启动最小化、明暗主题。
- **浏览器访问**：设置监听地址后，可在手机或局域网浏览器中浏览；支持访问密码。
- **缓存与扫描**：扫描任务队列、缩略图缓存、压缩包解压缓存、失效缓存清理，以及旧数据导入。
- **图片信息**：文件名、大小、尺寸、修改时间、创建时间、目录等显示项可按需开关，灯箱配置独立（拍摄时间已取消，只保留文件创建与修改时间）。

## 技术栈

| 层 | 实现 |
|---|---|
| 服务端 | Rust、axum、SQLite、image |
| 前端 | Nuxt 4、Nuxt UI、Tailwind CSS |
| 桌面壳 | Tauri 2 |
| 打包 | 前端经 `rust-embed` 嵌入服务端，最终输出单文件 exe |

## 使用

1. 从 [Releases](https://github.com/zero6363/webPhotoGallery/releases) 下载 Windows 单文件版。
2. 启动 `相屿.exe`，在客户端设置中添加扫描目录。
3. 点击「打开图库」，或从托盘菜单打开浏览器图库。

数据目录优先级：

1. 环境变量 `GALLERY_HOME`
2. `相屿.exe` 所在目录（可写时使用便携模式）
3. `%LOCALAPPDATA%\Gallery`

主要数据文件：

```text
config.json      配置
gallery.db       SQLite 索引
cache/thumbs     图片/视频缩略图缓存
cache/archives   压缩包解压缓存
收藏/            收藏副本
trash/           软删除回收目录
```

局域网访问时，将监听地址设为 `0.0.0.0`，手机和电脑连同一网络后访问客户端显示的 Web 地址。建议同时设置访问密码。

## 开发与构建

```powershell
# 1. 构建前端
cd web
npm install
npm run generate

# 2. 构建正式版桌面程序
cd ..\desktop
cargo build --release

# 3. 输出便携包
copy .\target\release\gallery-desktop.exe ..\output\相屿.exe
```

修改前端后必须重新执行 `npm run generate`，再编译 Rust；否则 exe 内仍是旧页面。

产物约定：输出到根目录 `output/`，单文件、同名覆盖、不打 zip。

```text
output\相屿.exe                 正式版
output\相屿-debug-1.0.0.exe     调试版
```

## 说明与限制

- 压缩包目前完整支持 `zip` / `cbz`；`rar` / `7z` 只登记，暂不解析。
- HEIC 预览依赖系统 HEIF 解码能力；浏览器不支持时会提示无法预览，可下载原图。
- 视频缩略图和时长需要 ffmpeg；没有 ffmpeg 不影响图片浏览。
- 删除为软删除：文件移动到 `trash/`，同时清理索引和缓存。
- 旧的 Python 版本仅保留作迁移参考，新版本不依赖旧数据格式；客户端设置中提供图形化旧数据导入。
- 扫描性能与实现细节见 [`docs/scan-performance.md`](docs/scan-performance.md)。

当前版本：**1.0.12**

