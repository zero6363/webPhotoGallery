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
    cache_path_at(
        &state.config().thumb_root(&state.base),
        &render_tag(&state.config()),
        key,
        kind,
        media_kind,
    )
}

/// 迁移完成后把目标缓存标记为当前渲染参数，避免启动或首次整库扫描
/// 把刚导入的缩略图当成旧版本缓存清空。
pub fn mark_cache_current(cfg: &crate::config::Config, base: &Path) -> std::io::Result<()> {
    write_cache_render_spec(&cfg.thumb_root(base), &render_spec(cfg))
}

pub fn ensure_thumb(
    state: &AppState,
    item: &MediaFull,
    kind: &str,
    width: Option<u32>,
) -> Result<PathBuf> {
    let size = width.unwrap_or_else(|| {
        let cfg = state.config();
        if kind == "preview" {
            cfg.preview_size
        } else {
            cfg.thumb_size
        }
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
    let dest = cache_path(state, &key, &storage_kind, &item.kind);
    if dest.is_file() && fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }
    let lock_key = format!("{}:{}", key, storage_kind);
    loop {
        let acquired = {
            let mut locks = state.thumb_locks.lock().unwrap();
            if locks.contains(&lock_key) {
                false
            } else {
                locks.insert(lock_key.clone());
                true
            }
        };
        if acquired {
            break;
        }
        if dest.is_file() {
            return Ok(dest);
        }
        sleep(Duration::from_millis(80));
        if !state.thumb_locks.lock().unwrap().contains(&lock_key) {
            continue;
        }
    }

    let result = generate(state, item, kind, size, &dest);
    state.thumb_locks.lock().unwrap().remove(&lock_key);
    result.map(|_| dest)
}

fn generate(state: &AppState, item: &MediaFull, _kind: &str, size: u32, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let quality = state.config().thumb_quality.clamp(50, 95);
    let result = if item.kind == "video" {
        make_video_thumb(state, &item.path, size, &tmp)
    } else {
        make_image_thumb(&item.path, size, quality, &tmp)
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

fn decode_image_file(path: &Path, label: &str) -> Result<image::DynamicImage> {
    let result = image::ImageReader::open(path)
        .with_context(|| format!("打开图片失败: {}", label))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("解码图片失败: {}", label));
    match result {
        Ok(img) => Ok(img),
        Err(err) => {
            #[cfg(windows)]
            if crate::heic::is_heif_path(path) {
                return crate::heic::decode(path)
                    .with_context(|| format!("系统 HEIF 解码失败: {}", label));
            }
            Err(err)
        }
    }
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

fn make_image_thumb(src: &str, size: u32, quality: u8, dest: &Path) -> Result<()> {
    let path = Path::new(src);
    let img = decode_image_file(path, src)?;
    let orientation = crate::media::orientation(path).unwrap_or(1);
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

fn make_video_thumb(state: &AppState, src: &str, size: u32, dest: &Path) -> Result<()> {
    let ffmpeg = state
        .ffmpeg_path()
        .ok_or_else(|| anyhow!("未检测到 ffmpeg，无法生成视频缩略图"))?;
    for seek in ["1", "0"] {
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

pub fn archive_cover_path(state: &AppState, fingerprint: &str, idx: i64) -> PathBuf {
    let key = archive_cover_key(fingerprint, idx, &render_spec(&state.config()));
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    state
        .config()
        .zip_cache_root(&state.base)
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
    let dest = archive_cover_path(state, fingerprint, idx);
    if dest.is_file() && fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }
    let bytes = read_zip_entry(archive_path, idx)?;
    let size = state.config().thumb_size;
    let quality = state.config().thumb_quality.clamp(50, 95);
    make_cover_from_bytes(&bytes, size, quality, &dest)?;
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


pub fn drop_cache_for_key(state: &AppState, key: &str) {
    drop_cache_for_key_counted(state, key);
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
    use super::cache_path_at;
    use std::path::Path;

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
}
