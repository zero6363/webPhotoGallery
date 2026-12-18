use crate::db::{ArchiveEntryView, MediaFull};
use crate::media::{apply_orientation, flatten};
use crate::state::AppState;
use anyhow::{anyhow, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

/// 解码图片时允许的最大内存分配（2GiB）。image 0.25 默认仅 512MiB，
/// 高分辨率照片解码成 RGBA 后体积会膨胀数倍，70MB+ 的图容易误报
/// "Memory limit exceeded"。缩略图只需缩小尺寸，放宽上限是安全的。
const DECODE_MAX_ALLOC: u64 = 2 * 1024 * 1024 * 1024;

/// 缩略图/预览图的渲染参数版本。
///
/// 除了写进数据库 meta，还会写进缩略图目录下的 `.render-spec` 标记文件。
/// 这样即使数据库 meta 因旧版本、迁移或异常退出而领先于真实缓存，只要缓存
/// 目录里的标记不一致，下一次整库扫描仍然会清空旧缓存并按新参数重建。
pub fn render_spec(cfg: &crate::config::Config) -> String {
    // v4：按宽度等比缩放；缓存文件名带渲染参数指纹，目录内写标记文件。
    // 版本号变化会在启动或整库扫描时清空旧缓存，避免继续使用旧尺寸。
    format!(
        "v4|{}|{}|{}",
        cfg.thumb_size, cfg.thumb_quality, cfg.preview_size
    )
}

const RENDER_SPEC_FILE: &str = ".render-spec";

pub fn cache_render_spec(state: &AppState) -> Option<String> {
    let path = state
        .config()
        .thumb_root(&state.base)
        .join(RENDER_SPEC_FILE);
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn write_cache_render_spec(root: &Path, spec: &str) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    fs::write(root.join(RENDER_SPEC_FILE), spec.as_bytes())
}

pub(crate) fn remove_dir_all_retry(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut last_error = None;
    for attempt in 0..6 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                last_error = Some(err);
                if attempt < 5 {
                    // Windows 上浏览器/扫描线程可能刚好还在读某个缩略图文件，
                    // 短暂占用会导致 remove_dir_all 失败，退避后重试。
                    sleep(Duration::from_millis(80 * (attempt + 1)));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "删除缩略图缓存目录失败")
    }))
}

pub fn thumb_dir(state: &AppState, media_kind: &str) -> PathBuf {
    let folder = if media_kind == "video" {
        "videos"
    } else {
        "images"
    };
    state.config().thumb_root(&state.base).join(folder)
}

pub fn render_tag(cfg: &crate::config::Config) -> String {
    let spec = render_spec(cfg);
    crate::util::sha256_hex(&spec)
        .get(..12)
        .unwrap_or("render")
        .to_string()
}

/// 按当前渲染参数计算缩略图文件路径。迁移旧库时也使用同一套路径，
/// 否则复制过来的旧缩略图会落在当前版本不会读取的旧目录里。
pub fn cache_path_at(
    root: &Path,
    render_tag: &str,
    key: &str,
    kind: &str,
    media_kind: &str,
) -> PathBuf {
    let folder = if media_kind == "video" {
        "videos"
    } else {
        "images"
    };
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    root.join(folder)
        .join(prefix)
        .join(format!("{}_{}_{}.jpg", key, kind, render_tag))
}

pub fn cache_path(state: &AppState, key: &str, kind: &str, media_kind: &str) -> PathBuf {
    let cfg = state.config();
    cache_path_at(
        &cfg.thumb_root(&state.base),
        &render_tag(&cfg),
        key,
        kind,
        media_kind,
    )
}

/// 扫描期间复用的缩略图参数，避免每个文件都 clone 一次完整配置并重新计算
/// render_tag。配置在一次扫描内不变，因此可以在扫描开始时构造一次。
#[derive(Clone, Debug)]
pub struct ThumbContext {
    pub root: PathBuf,
    pub render_tag: String,
    pub render_spec: String,
    pub zip_root: PathBuf,
    pub thumb_size: u32,
    pub preview_size: u32,
    pub quality: u8,
}

impl ThumbContext {
    pub fn new(cfg: &crate::config::Config, base: &Path) -> Self {
        Self {
            root: cfg.thumb_root(base),
            render_tag: render_tag(cfg),
            render_spec: render_spec(cfg),
            zip_root: cfg.zip_cache_root(base),
            thumb_size: cfg.thumb_size,
            preview_size: cfg.preview_size,
            quality: cfg.thumb_quality.clamp(50, 95),
        }
    }
}

/// 扫描开始时枚举一次缩略图目录，后续按目标路径判断缓存是否存在。
/// 生成过程使用临时文件 + rename，正常缓存不会留下空文件；这里仍检查大小，
/// 以免外部工具截断成 0 字节后被误认为可用。
#[derive(Default)]
pub struct ThumbCacheIndex {
    files: HashSet<PathBuf>,
}

impl ThumbCacheIndex {
    pub fn scan(root: &Path) -> Self {
        let mut files = HashSet::new();
        for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
            if entry.file_type().is_file()
                && entry
                    .metadata()
                    .map(|m| m.len() > 0)
                    .unwrap_or(false)
            {
                files.insert(entry.path().to_path_buf());
            }
        }
        Self { files }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.files.contains(path)
    }
}

fn thumb_target(
    ctx: &ThumbContext,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> (PathBuf, u32, String) {
    let size = width.unwrap_or(if kind == "preview" {
        ctx.preview_size
    } else {
        ctx.thumb_size
    });
    let key = if item.thumb_key.is_empty() {
        crate::media::thumb_key(&item.path, item.size, item.mtime_ns)
    } else {
        item.thumb_key.clone()
    };
    let storage_kind = if width.is_some() {
        format!("{kind}-{size}")
    } else {
        kind.to_string()
    };
    (
        cache_path_at(&ctx.root, &ctx.render_tag, &key, &storage_kind, &item.kind),
        size,
        storage_kind,
    )
}

fn usable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

/// 已有缩略图时直接返回路径，调用方可以绕过生成信号量。
/// 滚动浏览绝大多数请求都会命中这里。
pub fn cached_thumb_path(
    cfg: &crate::config::Config,
    base: &Path,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> Option<PathBuf> {
    let ctx = ThumbContext::new(cfg, base);
    let (path, _, _) = thumb_target(&ctx, item, kind, width);
    usable_file(&path).then_some(path)
}

pub fn ensure_thumb(
    state: &AppState,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> Result<PathBuf> {
    // API 单张请求仍需读取当前配置；扫描路径会复用 ThumbContext。
    let cfg = state.config();
    let ctx = ThumbContext::new(&cfg, &state.base);
    ensure_thumb_with_context(state, &ctx, item, kind, width)
}

/// 同一缩略图 key 的生成锁。使用 Drop guard，保证 `generate` panic 时
/// 也会移除 key；否则该 key 会永久卡住，后续请求只能每 80ms 空转。
struct ThumbLockGuard {
    locks: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for ThumbLockGuard {
    fn drop(&mut self) {
        if let Ok(mut locks) = self.locks.lock() {
            locks.remove(&self.key);
        }
    }
}

pub fn ensure_thumb_with_context(
    state: &AppState,
    ctx: &ThumbContext,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> Result<PathBuf> {
    let (dest, size, storage_kind) = thumb_target(ctx, item, kind, width);
    if usable_file(&dest) {
        return Ok(dest);
    }
    let lock_key = format!("{}:{}", dest.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default(), storage_kind);
    let _guard = loop {
        {
            let mut locks = state
                .thumb_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !locks.contains(&lock_key) {
                locks.insert(lock_key.clone());
                break ThumbLockGuard {
                    locks: state.thumb_locks.clone(),
                    key: lock_key.clone(),
                };
            }
        }
        if usable_file(&dest) {
            return Ok(dest);
        }
        sleep(Duration::from_millis(80));
    };

    generate(state, item, size, &dest, ctx.quality).map(|_| dest)
}

pub fn ensure_thumb_indexed(
    state: &AppState,
    ctx: &ThumbContext,
    index: &ThumbCacheIndex,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> Result<PathBuf> {
    let (dest, _, _) = thumb_target(ctx, item, kind, width);
    if index.contains(&dest) {
        return Ok(dest);
    }
    ensure_thumb_with_context(state, ctx, item, kind, width)
}

/// 迁移完成后把目标缓存标记为当前渲染参数，避免启动或首次整库扫描
/// 把刚导入的缩略图当成旧版本缓存清空。
pub fn mark_cache_current(cfg: &crate::config::Config, base: &Path) -> std::io::Result<()> {
    write_cache_render_spec(&cfg.thumb_root(base), &render_spec(cfg))
}

fn generate(state: &AppState, item: &MediaFull, size: u32, dest: &Path, quality: u8) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let result = if item.kind == "video" {
        make_video_thumb(state, &item.path, size, &tmp, item.duration)
    } else {
        let ffmpeg = state.ffmpeg_path();
        make_image_thumb(
            &item.path,
            size,
            quality,
            &tmp,
            item.orientation,
            ffmpeg.as_deref(),
        )
    };
    match result {
        Ok(()) => {
            if dest.exists() {
                let _ = fs::remove_file(dest);
            }
            fs::rename(&tmp, dest)
                .with_context(|| format!("重命名缩略图失败: {}", dest.display()))?;
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn decode_image_file(
    path: &Path,
    label: &str,
    ffmpeg: Option<&Path>,
) -> Result<image::DynamicImage> {
    // image 0.25 默认 Limits.max_alloc = 512MiB：一张大图解码成 RGBA 后
    // 像素体积会膨胀数倍，70MB+ 的 JPEG/PNG 很容易超限并报 "Memory limit exceeded"。
    // 这里放宽到 DECODE_MAX_ALLOC；真正的 OOM 仍由操作系统兜底。
    // Limits 是 #[non_exhaustive]，只能先取 Default 再改字段；
    // limits() 原地修改 reader 后返回 ()，不能接在链式调用里。
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(DECODE_MAX_ALLOC);
    let mut reader = image::ImageReader::open(path)
        .with_context(|| format!("打开图片失败: {}", label))?
        .with_guessed_format()?;
    reader.limits(limits);
    let result = reader
        .decode()
        .with_context(|| format!("解码图片失败: {}", label));
    match result {
        Ok(img) => Ok(img),
        Err(err) => {
            #[cfg(windows)]
            if crate::heic::is_heif_file(path) {
                return decode_heif(path, label, ffmpeg);
            }
            let _ = ffmpeg;
            Err(err)
        }
    }
}

/// HEIC 解码：先走系统 HEIF 扩展（WIC）；失败且已配置 ffmpeg 时再用 ffmpeg 兜底，
/// 覆盖 10-bit / HDR 等 WIC 不支持的 HEIC，同时把完整错误链留给扫描警告。
#[cfg(windows)]
fn decode_heif(path: &Path, label: &str, ffmpeg: Option<&Path>) -> Result<image::DynamicImage> {
    let wic = crate::heic::decode(path);
    if wic.is_ok() {
        return wic;
    }
    let wic_err = wic.unwrap_err();
    if let Some(ffmpeg) = ffmpeg {
        match crate::heic::decode_via_ffmpeg(ffmpeg, path) {
            Ok(img) => return Ok(img),
            Err(ff_err) => {
                return Err(wic_err).with_context(|| {
                    format!("系统 HEIF 解码失败: {label}（ffmpeg 兜底也失败: {ff_err:#}）")
                });
            }
        }
    }
    Err(wic_err).with_context(|| {
        format!("系统 HEIF 解码失败: {label}（可安装 HEIF 图像扩展 / HEVC 视频扩展，或在设置中配置 ffmpeg 作为回退）")
    })
}

/// 按“宽度”等比缩放，竖图不会被压成横图，也不会被正方形限制少掉宽度。
/// 只缩小不放大；返回尺寸保持原图宽高比。
fn resize_to_width(img: image::DynamicImage, width: u32) -> image::DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w <= width {
        return img;
    }
    let target_h = ((h as u64 * width as u64 + w as u64 / 2) / w as u64)
        .clamp(1, u32::MAX as u64) as u32;
    // thumbnail_exact 使用快速整数采样，比 resize_exact 的双线性/三角形滤波
    // 更适合批量缩略图；宽高由原图比例算出，因此不会拉伸竖图或横图。
    img.thumbnail_exact(width, target_h)
}

fn make_image_thumb(
    src: &str,
    size: u32,
    quality: u8,
    dest: &Path,
    orientation_hint: u8,
    ffmpeg: Option<&Path>,
) -> Result<()> {
    let path = Path::new(src);
    let img = decode_image_file(path, src, ffmpeg)?;
    // 新扫描记录已经在 probe 阶段拿到方向，这里直接复用；只有旧库 orientation=0
    // 的记录才回退到重新解析 EXIF，避免每张缩略图都二次打开文件。
    let orientation = if orientation_hint == 0 {
        crate::media::orientation(path).unwrap_or(1)
    } else {
        orientation_hint
    };
    let img = apply_orientation(img, orientation);
    let img = resize_to_width(img, size.max(1));
    let rgb = flatten(img);
    let mut out = BufWriter::new(
        File::create(dest).with_context(|| format!("创建缩略图失败: {}", dest.display()))?,
    );
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(())
}

fn make_video_thumb(
    state: &AppState,
    src: &str,
    size: u32,
    dest: &Path,
    duration: Option<f64>,
) -> Result<()> {
    let ffmpeg = state
        .ffmpeg_path()
        .ok_or_else(|| anyhow!("未检测到 ffmpeg，无法生成视频缩略图"))?;
    // 短视频如果先试 -ss 1 会落到 EOF，失败后再跑一次 -ss 0，等于双倍 ffmpeg 启动。
    // 已知时长时直接选一个更安全的首帧位置；未知时长仍保留 1 -> 0 的兼容回退。
    let primary_seek = match duration {
        Some(d) if d.is_finite() && d > 0.0 && d < 0.8 => "0",
        Some(d) if d.is_finite() && d <= 1.5 => "0.5",
        _ => "1",
    };
    let seeks: &[&str] = if primary_seek == "0" {
        &["0"]
    } else {
        &[primary_seek, "0"]
    };
    for seek in seeks {
        let mut cmd = Command::new(&ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-ss", seek, "-i"])
            .arg(src)
            .args([
                "-frames:v",
                "1",
                "-vf",
                &format!("scale=min(iw\\,{}):-2", size),
                "-q:v",
                "3",
                "-f",
                "image2",
                "-y",
            ])
            .arg(dest);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let output = cmd.output();
        if let Ok(out) = output {
            if out.status.success() && dest.is_file() {
                return Ok(());
            }
        }
    }
    Err(anyhow!("ffmpeg 生成视频缩略图失败"))
}

pub fn archive_thumb_key(fingerprint: &str, idx: i64, name: &str) -> String {
    crate::util::sha256_hex(&format!("archive|{}|{}|{}", fingerprint, idx, name))
}

/// 压缩包封面单独放在 zip_cache_root/covers 下，避免和图片、视频缩略图混在一起。
/// 只依赖指纹、条目序号和当前渲染参数，扫描阶段拿到第一张图后就能生成，
/// 不需要完整索引；改缩略图宽度或 JPEG 质量后会落到新的缓存文件。
pub fn archive_cover_key(fingerprint: &str, idx: i64, render_spec: &str) -> String {
    crate::util::sha256_hex(&format!(
        "archive-cover|{}|{}|{}",
        fingerprint, idx, render_spec
    ))
}

pub fn archive_cover_path_with_context(
    ctx: &ThumbContext,
    fingerprint: &str,
    idx: i64,
) -> PathBuf {
    let key = archive_cover_key(fingerprint, idx, &ctx.render_spec);
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    ctx.zip_root
        .join("covers")
        .join(prefix)
        .join(format!("{}_cover.jpg", key))
}

pub fn archive_cover_path(state: &AppState, fingerprint: &str, idx: i64) -> PathBuf {
    let cfg = state.config();
    let render_spec = render_spec(&cfg);
    archive_cover_path_at(&cfg.zip_cache_root(&state.base), &render_spec, fingerprint, idx)
}

pub fn archive_cover_path_at(
    zip_root: &Path,
    render_spec: &str,
    fingerprint: &str,
    idx: i64,
) -> PathBuf {
    let key = archive_cover_key(fingerprint, idx, render_spec);
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    zip_root
        .join("covers")
        .join(prefix)
        .join(format!("{}_cover.jpg", key))
}

pub fn ensure_archive_cover(
    state: &AppState,
    archive_path: &str,
    fingerprint: &str,
    idx: i64,
) -> Result<PathBuf> {
    let cfg = state.config();
    let ctx = ThumbContext::new(&cfg, &state.base);
    ensure_archive_cover_with_context(&ctx, archive_path, fingerprint, idx)
}

pub fn ensure_archive_cover_with_context(
    ctx: &ThumbContext,
    archive_path: &str,
    fingerprint: &str,
    idx: i64,
) -> Result<PathBuf> {
    let dest = archive_cover_path_with_context(ctx, fingerprint, idx);
    if usable_file(&dest) {
        return Ok(dest);
    }
    let bytes = read_zip_entry(archive_path, idx)?;
    make_cover_from_bytes(&bytes, ctx.thumb_size, ctx.quality, &dest)?;
    Ok(dest)
}

fn make_cover_from_bytes(bytes: &[u8], size: u32, quality: u8, dest: &Path) -> Result<()> {
    let img = image::load_from_memory(bytes).context("解码压缩包封面图片失败")?;
    let img = resize_to_width(img, size.max(1));
    let rgb = flatten(img);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dest.with_extension(format!("{}.{}.tmp", std::process::id(), stamp));
    let _ = fs::remove_file(&tmp);
    let result = (|| -> Result<()> {
        let mut out = BufWriter::new(
            File::create(&tmp).with_context(|| format!("创建压缩包封面失败: {}", tmp.display()))?,
        );
        let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
        encoder.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
        out.flush()?;
        if dest.exists() {
            let _ = fs::remove_file(dest);
        }
        fs::rename(&tmp, dest)
            .with_context(|| format!("保存压缩包封面失败: {}", dest.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn drop_archive_cover_cache(
    state: &AppState,
    fingerprint: &str,
    idx: Option<i64>,
) -> u64 {
    let Some(idx) = idx else {
        return 0;
    };
    let path = archive_cover_path(state, fingerprint, idx);
    let freed = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let _ = fs::remove_file(&path);
    if let Some(parent) = path.parent() {
        let _ = fs::remove_dir(parent);
    }
    freed
}

fn archive_cache_path(state: &AppState, key: &str) -> PathBuf {
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    state
        .config()
        .zip_cache_root(&state.base)
        .join(prefix)
        .join(format!("{}_grid.jpg", key))
}

/// 删除旧版本为某个压缩包生成的封面/内页缩略图。
/// 新版本压缩包内页直接使用原图，不再生成这些文件；这里用于清理历史缓存。
pub fn drop_archive_thumb_cache(
    state: &AppState,
    fingerprint: &str,
    entries: &[ArchiveEntryView],
) -> u64 {
    let mut parents = HashSet::new();
    let mut freed = 0u64;
    for entry in entries {
        if !entry.is_image {
            continue;
        }
        let key = archive_thumb_key(fingerprint, entry.index, &entry.name);
        let path = archive_cache_path(state, &key);
        if let Some(parent) = path.parent() {
            parents.insert(parent.to_path_buf());
        }
        if let Ok(meta) = fs::metadata(&path) {
            freed += meta.len();
        }
        let _ = fs::remove_file(path);
    }
    // 旧版缩略图按两位 hash 分目录；文件删完后顺手移除空目录。
    for parent in parents {
        let _ = fs::remove_dir(parent);
    }
    freed
}

pub fn read_zip_entry(archive_path: &str, idx: i64) -> Result<Vec<u8>> {
    let mut zip = crate::zip_read::ZipFile::open(Path::new(archive_path))?;
    zip.read_entry(idx, 512 * 1024 * 1024)
}

/// 直接把压缩包条目流式解压到目标文件，避免大图收藏时先读进内存再写盘。
pub fn extract_zip_entry(archive_path: &str, idx: i64, dest: &Path) -> Result<()> {
    let mut zip = crate::zip_read::ZipFile::open(Path::new(archive_path))?;
    zip.extract_entry_to_file(idx, dest, 512 * 1024 * 1024)?;
    Ok(())
}


pub fn drop_cache_for_key(state: &AppState, key: &str) {
    drop_cache_for_key_counted(state, key);
}

/// 批量清理一组 thumb_key 的缩略图。按 key 前两位分组后，每个前缀目录
/// 只 read_dir 一次；范围清理上万条记录时，避免 N 个 key × 6 次目录扫描。
pub fn drop_cache_for_keys(state: &AppState, keys: &HashSet<String>) -> u64 {
    if keys.is_empty() {
        return 0;
    }
    let root = state.config().thumb_root(&state.base);
    let mut prefixes: HashSet<String> = HashSet::new();
    for key in keys {
        if let Some(prefix) = key.get(..2) {
            prefixes.insert(prefix.to_string());
        }
    }
    let mut freed = 0u64;
    for folder in ["images", "videos"] {
        for prefix in &prefixes {
            freed += remove_files_for_keys(&root.join(folder).join(prefix), keys);
        }
    }
    // 兼容旧版本混放在根目录的缓存。
    for prefix in &prefixes {
        freed += remove_files_for_keys(&root.join(prefix), keys);
    }
    freed
}

fn remove_files_for_keys(dir: &Path, keys: &HashSet<String>) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".jpg") {
            continue;
        }
        // 缓存文件名是 "{key}_{kind}_{render_tag}.jpg"，key 本身是十六进制，
        // 不会包含下划线。
        let Some((key, _)) = name.split_once('_') else {
            continue;
        };
        if keys.contains(key) {
            freed += remove_file_counted(&entry.path());
        }
    }
    freed
}

/// 媒体文件移动后把旧 thumb_key 的缩略图改名到新 key。
/// thumb_key 由「路径 + 大小 + 纳秒修改时间」算成，移动会换 key；
/// 内容没变时直接改名复用，避免要等下一次扫描才能恢复缩略图。
/// 返回改名的文件数，0 表示没有可复用的缓存。
pub fn rename_cache_for_key(state: &AppState, old_key: &str, new_key: &str) -> usize {
    if old_key.is_empty() || new_key.is_empty() || old_key == new_key {
        return 0;
    }
    let root = state.config().thumb_root(&state.base);
    let old_prefix = if old_key.len() >= 2 { &old_key[..2] } else { "00" };
    let new_prefix = if new_key.len() >= 2 { &new_key[..2] } else { "00" };
    let mut moved = 0;
    for folder in ["images", "videos"] {
        moved += rename_key_files(
            &root.join(folder).join(old_prefix),
            &root.join(folder).join(new_prefix),
            old_key,
            new_key,
        );
    }
    // 兼容旧版本混放在根目录的缓存。
    moved += rename_key_files(
        &root.join(old_prefix),
        &root.join(new_prefix),
        old_key,
        new_key,
    );
    moved
}

fn rename_key_files(src_dir: &Path, dest_dir: &Path, old_key: &str, new_key: &str) -> usize {
    let Ok(entries) = fs::read_dir(src_dir) else {
        return 0;
    };
    let mut moved = 0;
    let mut prepared = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".jpg") {
            continue;
        }
        // 缓存文件名是 "{key}_{kind}_{render_tag}.jpg"，key 是十六进制，不会含下划线。
        let Some(rest) = name.strip_prefix(old_key) else {
            continue;
        };
        if !rest.starts_with('_') {
            continue;
        }
        if !prepared {
            let _ = fs::create_dir_all(dest_dir);
            prepared = true;
        }
        let dest = dest_dir.join(format!("{new_key}{rest}"));
        if dest.exists() {
            let _ = fs::remove_file(&dest);
        }
        if fs::rename(entry.path(), &dest).is_ok() {
            moved += 1;
        }
    }
    moved
}

fn drop_cache_for_key_counted(state: &AppState, key: &str) -> u64 {
    if key.is_empty() {
        return 0;
    }
    let root = state.config().thumb_root(&state.base);
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    let mut freed = 0u64;
    for folder in ["images", "videos"] {
        let dir = root.join(folder).join(prefix);
        for kind in ["grid", "preview"] {
            freed += remove_files_with_prefix(&dir, &format!("{}_{}", key, kind));
        }
    }
    // 兼容旧版本混放在根目录的缓存。
    let legacy_dir = root.join(prefix);
    for kind in ["grid", "preview"] {
        freed += remove_files_with_prefix(&legacy_dir, &format!("{}_{}", key, kind));
    }
    freed
}

fn remove_files_with_prefix(dir: &Path, prefix: &str) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(prefix) && name.ends_with(".jpg") {
            freed += remove_file_counted(&entry.path());
        }
    }
    freed
}

fn remove_file_counted(path: &Path) -> u64 {
    let bytes = fs::metadata(path)
        .map(|meta| if meta.is_file() { meta.len() } else { 0 })
        .unwrap_or(0);
    if fs::remove_file(path).is_ok() {
        bytes
    } else {
        0
    }
}

/// 只清理数据库里源文件已不存在的媒体缩略图；源文件还在的缓存全部保留。
/// 返回（释放字节数，处理过的媒体记录数）。
pub fn drop_missing_source_caches(state: &AppState) -> (u64, usize) {
    let mut freed = 0u64;
    let mut cleaned = 0usize;
    let mut seen_keys: HashSet<String> = HashSet::new();
    for (_, path, _, _, thumb_key, _, missing) in state.db.all_media_paths() {
        // 旧库导入时保留的缺失记录，其缩略图是唯一的可见副本，缓存清理也不能碰。
        if missing != 0 || thumb_key.is_empty() || Path::new(&path).is_file() {
            continue;
        }
        cleaned += 1;
        if !seen_keys.insert(thumb_key.clone()) {
            continue;
        }
        freed += drop_cache_for_key_counted(state, &thumb_key);
    }
    (freed, cleaned)
}

/// 只统计不删除：用于设置页点击“清理失效缓存”时先展示预计释放空间。
pub fn missing_source_cache_bytes(state: &AppState) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut cleaned = 0usize;
    let mut seen_keys: HashSet<String> = HashSet::new();
    for (_, path, _, _, thumb_key, _, missing) in state.db.all_media_paths() {
        if missing != 0 || thumb_key.is_empty() || Path::new(&path).is_file() {
            continue;
        }
        cleaned += 1;
        if !seen_keys.insert(thumb_key.clone()) {
            continue;
        }
        bytes += cache_bytes_for_key(state, &thumb_key);
    }
    (bytes, cleaned)
}

/// 目录被移出扫描范围后索引会删除、缓存故意保留，由这里统一回收
/// 没有任何记录引用的缩略图与封面。源文件还在、记录还存在的缓存不会被碰到。
pub fn drop_orphan_caches(state: &AppState) -> (u64, usize) {
    let (mut freed, mut cleaned) = scan_orphan_thumbs(state, true);
    let (cover_bytes, covers) = scan_orphan_covers(state, true);
    freed += cover_bytes;
    cleaned += covers;
    (freed, cleaned)
}

/// 只统计不删除：设置页确认清理前展示预计释放空间。
pub fn orphan_cache_bytes(state: &AppState) -> (u64, usize) {
    let (mut bytes, mut count) = scan_orphan_thumbs(state, false);
    let (cover_bytes, covers) = scan_orphan_covers(state, false);
    bytes += cover_bytes;
    count += covers;
    (bytes, count)
}

fn scan_orphan_thumbs(state: &AppState, delete: bool) -> (u64, usize) {
    let root = state.config().thumb_root(&state.base);
    let valid = state.db.all_thumb_keys();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for folder in ["images", "videos"] {
        if let Ok(entries) = fs::read_dir(root.join(folder)) {
            for entry in entries.flatten() {
                if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    dirs.push(entry.path());
                }
            }
        }
    }
    // 兼容旧版本混放在根目录的两位前缀缓存目录。
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let legacy_prefix =
                name.len() == 2 && name.chars().all(|ch| ch.is_ascii_hexdigit());
            if legacy_prefix && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                dirs.push(entry.path());
            }
        }
    }

    let mut freed = 0u64;
    let mut cleaned = 0usize;
    for dir in dirs {
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut removed_in_dir = false;
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().to_string();
            if !name.ends_with(".jpg") {
                continue;
            }
            let key = name.split('_').next().unwrap_or("");
            if key.is_empty() || valid.contains(key) {
                continue;
            }
            if delete {
                freed += remove_file_counted(&file.path());
                removed_in_dir = true;
            } else {
                freed += fs::metadata(file.path()).map(|meta| meta.len()).unwrap_or(0);
            }
            cleaned += 1;
        }
        if delete && removed_in_dir {
            let _ = fs::remove_dir(&dir);
        }
    }
    (freed, cleaned)
}

fn scan_orphan_covers(state: &AppState, delete: bool) -> (u64, usize) {
    let cfg = state.config();
    let zip_root = cfg.zip_cache_root(&state.base);
    let render_spec = render_spec(&cfg);
    let mut valid: HashSet<PathBuf> = HashSet::new();
    for (_, fingerprint, cover_entry) in state.db.all_archive_cache_refs() {
        let Some(idx) = cover_entry.filter(|idx| *idx >= 0) else {
            continue;
        };
        valid.insert(archive_cover_path_at(
            &zip_root,
            &render_spec,
            &fingerprint,
            idx,
        ));
    }
    let covers = zip_root.join("covers");
    let Ok(prefixes) = fs::read_dir(&covers) else {
        return (0, 0);
    };
    let mut freed = 0u64;
    let mut cleaned = 0usize;
    for prefix in prefixes.flatten() {
        if !prefix.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(files) = fs::read_dir(prefix.path()) else {
            continue;
        };
        let mut removed_in_dir = false;
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jpg") {
                continue;
            }
            if valid.contains(&path) {
                continue;
            }
            if delete {
                freed += remove_file_counted(&path);
                removed_in_dir = true;
            } else {
                freed += fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            }
            cleaned += 1;
        }
        if delete && removed_in_dir {
            let _ = fs::remove_dir(prefix.path());
        }
    }
    (freed, cleaned)
}

fn cache_bytes_for_key(state: &AppState, key: &str) -> u64 {
    if key.is_empty() {
        return 0;
    }
    let root = state.config().thumb_root(&state.base);
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    let mut bytes = 0u64;
    for folder in ["images", "videos"] {
        let dir = root.join(folder).join(prefix);
        for kind in ["grid", "preview"] {
            bytes += dir_bytes_with_prefix(&dir, &format!("{}_{}", key, kind));
        }
    }
    let legacy_dir = root.join(prefix);
    for kind in ["grid", "preview"] {
        bytes += dir_bytes_with_prefix(&legacy_dir, &format!("{}_{}", key, kind));
    }
    bytes
}

fn dir_bytes_with_prefix(dir: &Path, prefix: &str) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(prefix) && name.ends_with(".jpg") {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    bytes += meta.len();
                }
            }
        }
    }
    bytes
}

fn dir_size_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if entry.file_type().is_file() {
            if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

pub fn cache_size_bytes(state: &AppState) -> u64 {
    let cfg = state.config();
    dir_size_bytes(&cfg.thumb_root(&state.base)) + dir_size_bytes(&cfg.zip_cache_root(&state.base))
}

/// 只统计图片/视频缩略图目录（不含压缩包缓存），供缓存占用展示使用。
pub fn image_cache_size_bytes(state: &AppState) -> u64 {
    dir_size_bytes(&state.config().thumb_root(&state.base))
}

pub fn clear_cache(state: &AppState) -> Result<u64, std::io::Error> {
    let cfg = state.config();
    let roots = [
        cfg.thumb_root(&state.base),
        cfg.zip_cache_root(&state.base),
    ];
    let bytes = cache_size_bytes(state);
    for root in roots {
        remove_dir_all_retry(&root)?;
        fs::create_dir_all(&root)?;
    }
    write_cache_render_spec(&cfg.thumb_root(&state.base), &render_spec(&cfg))?;
    Ok(bytes)
}

pub fn clear_image_cache(state: &AppState) -> Result<u64, std::io::Error> {
    let cfg = state.config();
    let root = cfg.thumb_root(&state.base);
    let archive_root = cfg.zip_cache_root(&state.base);
    if archive_root.starts_with(&root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "图片缩略图缓存目录包含压缩包缓存目录，请先在设置中分开两个目录",
        ));
    }
    let bytes = dir_size_bytes(&root);
    remove_dir_all_retry(&root)?;
    fs::create_dir_all(&root)?;
    write_cache_render_spec(&root, &render_spec(&cfg))?;
    Ok(bytes)
}

pub fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if path.is_file() {
            return true;
        }
        sleep(Duration::from_millis(60));
    }
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::{cache_path_at, rename_key_files, DECODE_MAX_ALLOC};
    use std::path::Path;

    #[test]
    fn decode_max_alloc_is_relaxed_above_image_default() {
        // image 0.25 默认 512MiB；放宽到 2GiB 才能覆盖 70MB+ 大图的解码膨胀。
        assert_eq!(DECODE_MAX_ALLOC, 2 * 1024 * 1024 * 1024);
        assert!(DECODE_MAX_ALLOC > 512 * 1024 * 1024);
    }

    #[test]
    fn cache_path_uses_media_folder_and_render_tag() {
        let path = cache_path_at(
            Path::new("cache/thumbs"),
            "abc123",
            "deadbeef",
            "grid",
            "video",
        );
        assert!(path.ends_with(
            Path::new("videos")
                .join("de")
                .join("deadbeef_grid_abc123.jpg")
        ));
    }

    #[test]
    fn rename_key_files_moves_matching_cache_to_new_prefix() {
        let base = std::env::temp_dir().join(format!("thumbs-rename-{}", std::process::id()));
        let src = base.join("aa");
        let dest = base.join("cc");
        std::fs::create_dir_all(&src).unwrap();
        let old_key = "aa11bb22";
        let new_key = "cc33dd44";
        let old_file = src.join(format!("{old_key}_grid_render.jpg"));
        std::fs::write(&old_file, b"x").unwrap();
        // 前缀相同但不是同一个 key 的文件不能被顺手改走。
        let other = src.join("aa99ff00_grid_render.jpg");
        std::fs::write(&other, b"x").unwrap();

        assert_eq!(rename_key_files(&src, &dest, old_key, new_key), 1);
        assert!(dest.join(format!("{new_key}_grid_render.jpg")).is_file());
        assert!(!old_file.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
