use crate::util::sha256_hex;
use anyhow::Result;
use exif::{In, Reader, Tag};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    pub duration: Option<f64>,
    pub orientation: u8,
}

pub fn thumb_key(path: &str, size: i64, mtime_ns: i64) -> String {
    sha256_hex(&format!("m2|{}|{}|{}", path, size, mtime_ns))
}

/// 只读取尺寸与方向。拍摄时间不再解析：列表统一使用文件创建时间和修改时间。
pub fn probe_image(path: &Path, ffmpeg: Option<&Path>) -> Probe {
    // 1 表示“无旋转/未发现 EXIF 方向”。新记录直接存 1，缩略图阶段就不必为了
    // 一张没有 EXIF 的普通照片再打开一次文件；旧记录仍是 0，才走回退解析。
    let mut probe = Probe {
        orientation: 1,
        ..Probe::default()
    };
    // 同一文件句柄先读 EXIF，再 seek 回开头读图片尺寸；避免每张图 open 两次。
    if let Ok(file) = File::open(path) {
        let mut buf = BufReader::new(file);
        if let Some(v) = read_orientation(&mut buf) {
            probe.orientation = v;
        }
        if buf.seek(SeekFrom::Start(0)).is_ok() {
            if let Ok(reader) = image::ImageReader::new(buf).with_guessed_format() {
                if let Ok((w, h)) = reader.into_dimensions() {
                    probe.width = w;
                    probe.height = h;
                }
            }
        }
    }
    #[cfg(windows)]
    if probe.width == 0 && crate::heic::is_heif_file(path) {
        if let Ok((w, h)) = crate::heic::dimensions(path) {
            probe.width = w;
            probe.height = h;
        } else if let Some((w, h)) = heif_size_via_ffprobe(path, ffmpeg) {
            // 系统 HEIF 扩展不支持的 HEIC（如 10-bit）用 ffprobe 兜底读尺寸。
            probe.width = w;
            probe.height = h;
        }
    }
    let _ = ffmpeg;
    probe
}

/// 系统 HEIF 扩展读不到尺寸时，用 ffprobe 兜底读 HEIC 宽高。
#[cfg(windows)]
fn heif_size_via_ffprobe(path: &Path, ffmpeg: Option<&Path>) -> Option<(u32, u32)> {
    let ffmpeg = ffmpeg?;
    let ffprobe = ffmpeg
        .parent()
        .map(|p| p.join("ffprobe.exe"))
        .filter(|p| p.is_file())
        .or_else(|| crate::state::find_in_path("ffprobe.exe"))?;
    let mut cmd = std::process::Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "json",
    ])
    .arg(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let stream = json.get("streams")?.get(0)?;
    let w = stream.get("width")?.as_u64()? as u32;
    let h = stream.get("height")?.as_u64()? as u32;
    (w > 0 && h > 0).then_some((w, h))
}

fn read_orientation<R: BufRead + Seek>(reader: &mut R) -> Option<u8> {
    let exif = Reader::new().read_from_container(reader).ok()?;
    exif.get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .map(|v| v as u8)
}

pub fn orientation(path: &Path) -> Option<u8> {
    let mut buf = BufReader::new(File::open(path).ok()?);
    read_orientation(&mut buf)
}

pub fn probe_video(path: &Path, ffmpeg: Option<&Path>) -> Probe {
    let mut probe = Probe::default();
    let Some(ffmpeg) = ffmpeg else {
        return probe;
    };
    let ffprobe = ffmpeg
        .parent()
        .map(|p| p.join("ffprobe.exe"))
        .filter(|p| p.is_file())
        .or_else(|| crate::state::find_in_path("ffprobe.exe"));
    let Some(ffprobe) = ffprobe else {
        return probe;
    };
    let mut cmd = std::process::Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height:format=duration",
        "-of",
        "json",
    ])
    .arg(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let Ok(out) = cmd.output() else {
        return probe;
    };
    if !out.status.success() {
        return probe;
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return probe;
    };
    if let Some(stream) = json.get("streams").and_then(|s| s.get(0)) {
        probe.width = stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        probe.height = stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    }
    if let Some(dur) = json
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|d| d.parse::<f64>().ok())
    {
        probe.duration = Some(dur);
    }
    probe
}

pub fn apply_orientation(img: image::DynamicImage, orientation: u8) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

pub fn flatten(img: image::DynamicImage) -> image::RgbImage {
    if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut out = image::RgbImage::new(w, h);
        for (x, y, px) in rgba.enumerate_pixels() {
            let a = px[3] as f32 / 255.0;
            let r = (px[0] as f32 * a + 17.0 * (1.0 - a)) as u8;
            let g = (px[1] as f32 * a + 19.0 * (1.0 - a)) as u8;
            let b = (px[2] as f32 * a + 24.0 * (1.0 - a)) as u8;
            out.put_pixel(x, y, image::Rgb([r, g, b]));
        }
        out
    } else {
        img.to_rgb8()
    }
}

pub fn image_dimensions(path: &Path) -> Result<(u32, u32)> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    Ok(reader.into_dimensions()?)
}

#[cfg(test)]
mod tests {
    use super::thumb_key;

    #[test]
    fn thumb_key_uses_mtime_ns_and_stays_stable() {
        let a = thumb_key("/photos/a.jpg", 1024, 1_700_000_000_123_456_789);
        let b = thumb_key("/photos/a.jpg", 1024, 1_700_000_000_123_456_789);
        let c = thumb_key("/photos/a.jpg", 1024, 1_700_000_000_123_456_790);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }
}
