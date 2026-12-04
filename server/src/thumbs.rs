use crate::db::MediaFull;
use crate::media::{apply_orientation, flatten};
use crate::state::AppState;
use anyhow::{anyhow, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub fn cache_path(state: &AppState, key: &str, kind: &str) -> PathBuf {
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    state
        .config()
        .thumb_root(&state.base)
        .join(prefix)
        .join(format!("{}_{}.jpg", key, kind))
}

pub fn ensure_thumb(state: &AppState, item: &MediaFull, kind: &str) -> Result<PathBuf> {
    let size = {
        let cfg = state.config();
        if kind == "preview" {
            cfg.preview_size
        } else {
            cfg.thumb_size
        }
    };
    let key = if item.thumb_key.is_empty() {
        crate::media::thumb_key(&item.path, item.size, item.mtime)
    } else {
        item.thumb_key.clone()
    };
    let dest = cache_path(state, &key, kind);
    if dest.is_file() && fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }
    let lock_key = format!("{}:{}", key, kind);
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

fn make_image_thumb(src: &str, size: u32, quality: u8, dest: &Path) -> Result<()> {
    let path = Path::new(src);
    let img = decode_image_file(path, src)?;
    let orientation = crate::media::orientation(path).unwrap_or(1);
    let img = apply_orientation(img, orientation);
    let (w, h) = (img.width(), img.height());
    let img = if w.max(h) > size {
        img.resize(size, size, FilterType::Lanczos3)
    } else {
        img
    };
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

pub struct ArchiveThumb {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

pub fn archive_thumb_key(fingerprint: &str, idx: i64, name: &str) -> String {
    crate::util::sha256_hex(&format!("archive|{}|{}|{}", fingerprint, idx, name))
}

fn archive_cache_path(state: &AppState, key: &str) -> PathBuf {
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    state
        .config()
        .zip_cache_root(&state.base)
        .join(prefix)
        .join(format!("{}_grid.jpg", key))
}

pub fn ensure_archive_thumb(
    state: &AppState,
    archive_id: i64,
    archive_path: &str,
    fingerprint: &str,
    idx: i64,
    entry_name: &str,
) -> Result<ArchiveThumb> {
    let size = state.config().thumb_size;
    let quality = state.config().thumb_quality.clamp(50, 95);
    let key = archive_thumb_key(fingerprint, idx, entry_name);
    let dest = archive_cache_path(state, &key);
    if dest.is_file() && fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(ArchiveThumb {
            path: dest,
            width: 0,
            height: 0,
        });
    }

    let lock_key = format!("archive:{}", key);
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
            return Ok(ArchiveThumb {
                path: dest,
                width: 0,
                height: 0,
            });
        }
        sleep(Duration::from_millis(80));
    }

    let result = generate_archive(state, archive_id, archive_path, idx, entry_name, size, quality, &dest);
    state.thumb_locks.lock().unwrap().remove(&lock_key);
    result
}

fn generate_archive(
    state: &AppState,
    archive_id: i64,
    archive_path: &str,
    idx: i64,
    entry_name: &str,
    size: u32,
    quality: u8,
    dest: &Path,
) -> Result<ArchiveThumb> {
    let bytes = read_zip_entry(archive_path, idx)?;
    let orientation = exif_orientation_bytes(&bytes);
    let decoded = image::load_from_memory(&bytes);
    let img = match decoded {
        Ok(img) => img,
        Err(err) => {
            #[cfg(windows)]
            if crate::heic::is_heif_path(Path::new(entry_name)) {
                crate::heic::decode_bytes(&bytes, entry_name)?
            } else {
                return Err(err).with_context(|| format!("解码压缩包图片失败: {}", entry_name));
            }
            #[cfg(not(windows))]
            return Err(err).with_context(|| format!("解码压缩包图片失败: {}", entry_name));
        }
    };
    let img = apply_orientation(img, orientation);
    let (src_w, src_h) = (img.width(), img.height());
    let img = if src_w.max(src_h) > size {
        img.resize(size, size, FilterType::Lanczos3)
    } else {
        img
    };
    let rgb = flatten(img);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    {
        let mut out = BufWriter::new(File::create(&tmp)?);
        let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
        encoder.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp, dest).with_context(|| format!("重命名缩略图失败: {}", dest.display()))?;
    if src_w > 0 && src_h > 0 {
        state.db.update_archive_entry_size(archive_id, idx, src_w, src_h);
    }
    Ok(ArchiveThumb {
        path: dest.to_path_buf(),
        width: src_w,
        height: src_h,
    })
}

pub fn read_zip_entry(archive_path: &str, idx: i64) -> Result<Vec<u8>> {
    let file = File::open(archive_path)
        .with_context(|| format!("打开压缩包失败: {}", archive_path))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file))
        .with_context(|| format!("读取压缩包失败: {}", archive_path))?;
    let mut entry = zip
        .by_index(idx as usize)
        .with_context(|| format!("压缩包条目不存在: {}", idx))?;
    if entry.size() > 512 * 1024 * 1024 {
        return Err(anyhow!("压缩包条目过大: {}", entry.name()));
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn exif_orientation_bytes(bytes: &[u8]) -> u8 {
    let mut cursor = Cursor::new(bytes);
    exif::Reader::new()
        .read_from_container(&mut cursor)
        .ok()
        .and_then(|exif| {
            exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|field| field.value.get_uint(0))
                .map(|v| v.clamp(1, 8) as u8)
        })
        .unwrap_or(1)
}

pub fn drop_cache_for_key(state: &AppState, key: &str) {
    if key.is_empty() {
        return;
    }
    for kind in ["grid", "preview"] {
        let p = cache_path(state, key, kind);
        let _ = fs::remove_file(p);
    }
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

pub fn clear_cache(state: &AppState) -> Result<u64, std::io::Error> {
    let cfg = state.config();
    let roots = [
        cfg.thumb_root(&state.base),
        cfg.zip_cache_root(&state.base),
    ];
    let bytes = cache_size_bytes(state);
    for root in roots {
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(&root)?;
    }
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
