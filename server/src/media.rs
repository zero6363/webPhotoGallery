use crate::util::{format_unix, sha256_hex};
use anyhow::Result;
use chrono::NaiveDateTime;
use exif::{In, Reader, Tag};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    pub taken_at: Option<String>,
    pub duration: Option<f64>,
    pub orientation: u8,
}

pub fn thumb_key(path: &str, size: i64, mtime_ns: i64) -> String {
    sha256_hex(&format!("m2|{}|{}|{}", path, size, mtime_ns))
}

pub fn probe_image(path: &Path, mtime: i64) -> Probe {
    let fallback = format_unix(mtime);
    let mut probe = Probe {
        taken_at: Some(fallback.clone()),
        ..Default::default()
    };
    if let Ok(reader) = image::ImageReader::open(path) {
        if let Ok(reader) = reader.with_guessed_format() {
            if let Ok((w, h)) = reader.into_dimensions() {
                probe.width = w;
                probe.height = h;
            }
        }
    }
    #[cfg(windows)]
    if probe.width == 0 && crate::heic::is_heif_path(path) {
        if let Ok((w, h)) = crate::heic::dimensions(path) {
            probe.width = w;
            probe.height = h;
        }
    }
    if let Ok(file) = File::open(path) {
        let mut buf = BufReader::new(file);
        if let Ok(exif) = Reader::new().read_from_container(&mut buf) {
            for field in exif.fields() {
                if field.tag == Tag::Orientation {
                    if let Some(v) = field.value.get_uint(0) {
                        probe.orientation = v as u8;
                    }
                }
                if probe.taken_at.as_deref() == Some(fallback.as_str())
                    && matches!(
                        field.tag,
                        Tag::DateTimeOriginal | Tag::DateTimeDigitized | Tag::DateTime
                    )
                {
                    if let Some(parsed) = parse_exif_datetime(&field.display_value().to_string()) {
                        probe.taken_at = Some(parsed);
                    }
                }
            }
        }
    }
    probe
}

pub fn orientation(path: &Path) -> Option<u8> {
    let file = File::open(path).ok()?;
    let mut buf = BufReader::new(file);
    let exif = Reader::new().read_from_container(&mut buf).ok()?;
    exif.get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .map(|v| v as u8)
}

fn parse_exif_datetime(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_matches('\0').trim();
    if raw.len() < 19 {
        return None;
    }
    let raw = &raw[..19];
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S").to_string())
}

pub fn probe_video(path: &Path, mtime: i64, ffmpeg: Option<&Path>) -> Probe {
    let mut probe = Probe {
        taken_at: Some(format_unix(mtime)),
        ..Default::default()
    };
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
