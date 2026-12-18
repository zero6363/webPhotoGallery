//! 实况图（Motion Photo / Live Photo）检测与视频读取。
//!
//! 兼容目前主流厂商方案：
//!   1. Google Motion Photo v1（最常见，小米/华为/OPPO/vivo 单文件方案都用这套）：
//!      XMP 里 `GCamera:MotionPhoto="1"` + `Container:Directory` 声明视频 item 的
//!      `Item:Length`，视频紧接着主图拼在文件尾部，起点 = 文件长度 - Length。
//!   2. Google MicroVideo 旧格式：`GCamera:MicroVideo="1"` + `MicroVideoOffset`
//!      （从文件末尾回退的字节数），起点 = 文件长度 - Offset。
//!   3. 通用尾嵌 MP4：无标准 XMP 标记，但 JPEG EOI(FF D9) 之后直接拼了一段 MP4，
//!      通过 ftyp box 定位。覆盖厂商私有标记 / SEF trailer 等变体。
//!   4. 独立文件配对（Apple Live Photo / vivo 双文件）：同名 .HEIC/.JPG + .MOV，
//!      视频作为 sidecar 单独存在，扫描时按文件名配对。
//!
//! 检测只在扫描阶段做一次，结果（kind/offset/length/path）写进数据库；
//! 浏览时按记录切出视频返回给前端播放，不重复解析。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// 实况图方案类型，存进数据库 live_kind 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveKind {
    /// Google Motion Photo v1（Container:Directory + Item:Length）
    MotionPhoto,
    /// Google MicroVideo 旧格式（MicroVideoOffset）
    MicroVideo,
    /// 通用尾嵌 MP4（JPEG EOI 后 ftyp）
    EmbeddedMp4,
    /// 独立视频文件配对（Apple / vivo 双文件）
    Sidecar,
}

impl LiveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveKind::MotionPhoto => "motion_photo",
            LiveKind::MicroVideo => "micro_video",
            LiveKind::EmbeddedMp4 => "embedded_mp4",
            LiveKind::Sidecar => "sidecar",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "motion_photo" => Some(LiveKind::MotionPhoto),
            "micro_video" => Some(LiveKind::MicroVideo),
            "embedded_mp4" => Some(LiveKind::EmbeddedMp4),
            "sidecar" => Some(LiveKind::Sidecar),
            _ => None,
        }
    }
}

/// 检测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveInfo {
    pub kind: LiveKind,
    /// 内嵌视频相对文件起点的偏移；Sidecar 方案固定为 0。
    pub video_offset: u64,
    /// 视频长度（优先取 XMP 声明的长度）；None 表示读到文件末尾。
    pub video_len: Option<u64>,
    /// Sidecar 视频文件路径；内嵌方案为 None。
    pub video_path: Option<PathBuf>,
}

/// 从数据库读出的实况视频信息，供 API 层切视频使用。
#[derive(Debug, Clone)]
pub struct LiveMediaInfo {
    /// 媒体源文件路径（可能是图库相对路径，需经 resolve_media_path 解析）。
    pub path: String,
    pub kind: LiveKind,
    pub video_offset: u64,
    pub video_len: Option<u64>,
    /// Sidecar 方案下独立视频文件的路径。
    pub video_path: Option<String>,
}

const XMP_SCAN_BYTES: usize = 64 * 1024;
const SCAN_CHUNK: usize = 1024 * 1024;
const OVERLAP: usize = 16;
const MIN_VIDEO_BYTES: u64 = 1024;

/// 检测实况图：先按内嵌方案嗅探，未命中再尝试同目录 sidecar 配对。
pub fn detect_with_sidecar(path: &Path) -> Option<LiveInfo> {
    detect(path).or_else(|| detect_sidecar(path))
}

/// 检测内嵌方案的实况图。只读取文件头与分块扫描，不解码图像。
pub fn detect(path: &Path) -> Option<LiveInfo> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size < 1024 {
        return None;
    }

    // 头部 XMP 通常在前 32KB，放宽到 64KB 兼容更长元数据。
    let head_len = XMP_SCAN_BYTES.min(size as usize);
    let mut head = vec![0u8; head_len];
    file.seek(SeekFrom::Start(0)).ok()?;
    file.read_exact(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);

    let is_motion = text.contains("MotionPhoto=\"1\"")
        || text.contains("MotionPhotoVersion")
        || (text.contains("MotionPhoto") && text.contains("video/mp4"));
    let is_micro = text.contains("MicroVideo");

    if is_motion || is_micro {
        // 1) 优先用 XMP 声明的长度精确定位（最快、最准，无需全文件扫描）。
        if let Some(len) = parse_item_length(&text).or_else(|| parse_micro_video_offset(&text)) {
            if len >= MIN_VIDEO_BYTES && len < size {
                let offset = size - len;
                if looks_like_mp4(&mut file, offset) {
                    let kind = if is_motion {
                        LiveKind::MotionPhoto
                    } else {
                        LiveKind::MicroVideo
                    };
                    return Some(LiveInfo {
                        kind,
                        video_offset: offset,
                        video_len: Some(len),
                        video_path: None,
                    });
                }
            }
        }
        // 2) XMP 标记存在但长度字段缺失/不符：分块找 ftyp 兜底。
        if let Some(offset) = find_ftyp_offset(&mut file, size, 0) {
            return Some(LiveInfo {
                kind: if is_motion {
                    LiveKind::MotionPhoto
                } else {
                    LiveKind::MicroVideo
                },
                video_offset: offset,
                video_len: None,
                video_path: None,
            });
        }
        return None;
    }

    // 3) 通用尾嵌：普通 JPEG 在 EOI 之后拼接 MP4，没有标准 XMP 标记。
    //    先确认是 JPEG 且能找到 EOI，避免把视频文件自身的 ftyp 误判为实况图。
    if head.starts_with(&[0xFF, 0xD8]) {
        if let Some(eoi) = find_jpeg_eoi(&head) {
            if size.saturating_sub(eoi) >= MIN_VIDEO_BYTES {
                if let Some(offset) = find_ftyp_offset(&mut file, size, eoi) {
                    return Some(LiveInfo {
                        kind: LiveKind::EmbeddedMp4,
                        video_offset: offset,
                        video_len: None,
                        video_path: None,
                    });
                }
            }
        }
    }

    None
}

/// 在已读取的文件头里找 JPEG EOI(FF D9) 位置。只认头部窗口内的 EOI；
/// 大文件的 EOI 可能落在窗口外，此时返回 None，跳过通用尾嵌检测（保守，
/// 不误判）。有标准 XMP 的方案由上面的 Item:Length / ftyp 路径覆盖。
fn find_jpeg_eoi(head: &[u8]) -> Option<u64> {
    let mut i = 2;
    while i + 1 < head.len() {
        if head[i] == 0xFF && head[i + 1] == 0xD9 {
            return Some(i as u64 + 2);
        }
        i += 1;
    }
    None
}

/// 独立文件配对：Apple Live Photo / vivo 双文件方案。
/// 图片 IMG_1234.HEIC/.JPG 与同目录 IMG_1234.MOV 通过文件名配对。
fn detect_sidecar(path: &Path) -> Option<LiveInfo> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())?;
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "heic" | "heif" | "hif") {
        return None;
    }
    let stem = path.file_stem()?.to_string_lossy();
    let parent = path.parent()?;
    for movie_ext in ["mov", "MOV", "Mov", "mp4", "MP4"] {
        let candidate = parent.join(format!("{stem}.{movie_ext}"));
        if candidate.is_file() {
            if std::fs::metadata(&candidate).ok()?.len() >= MIN_VIDEO_BYTES {
                return Some(LiveInfo {
                    kind: LiveKind::Sidecar,
                    video_offset: 0,
                    video_len: None,
                    video_path: Some(candidate),
                });
            }
        }
    }
    None
}

/// 从 XMP 文本里解析 `Item:Length="N"`（Google Motion Photo v1 视频长度）。
fn parse_item_length(text: &str) -> Option<u64> {
    // 只取紧跟 video/mp4 声明之后的长度，避免拿到主图的 Length。
    let lower = text.to_ascii_lowercase();
    let video_pos = lower.find("video/mp4")?;
    let tail = &text[video_pos..];
    parse_quoted_number(tail, "Item:Length")
}

/// 从 XMP 文本里解析 `MicroVideoOffset="N"`（旧格式视频长度）。
fn parse_micro_video_offset(text: &str) -> Option<u64> {
    parse_quoted_number(text, "MicroVideoOffset")
}

/// 在文本片段里找 `key="数字"`，支持单引号与前后空格。
fn parse_quoted_number(text: &str, key: &str) -> Option<u64> {
    let pos = text.find(key)? + key.len();
    let rest = &text[pos..];
    let rest = rest.trim_start();
    if !rest.starts_with('=') {
        return None;
    }
    let rest = rest[1..].trim_start();
    let quote = rest.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let end = rest[1..].find(quote as char)? + 1;
    rest[1..end].trim().parse::<u64>().ok()
}

/// 从 offset 起分块扫描 ftyp box，返回其起始绝对偏移。
/// `from` 限定起始位置（通用方案里从 JPEG EOI 之后开始找）。
fn find_ftyp_offset(file: &mut File, size: u64, from: u64) -> Option<u64> {
    let mut pos = from;
    let mut carry: Vec<u8> = Vec::with_capacity(OVERLAP);
    while pos < size {
        let want = SCAN_CHUNK.min((size - pos) as usize);
        let mut buf = vec![0u8; want + OVERLAP];
        file.seek(SeekFrom::Start(pos)).ok()?;
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        // 拼接上一块尾部，避免 ftyp 跨越分块边界被漏掉。
        let mut scan = Vec::with_capacity(carry.len() + n);
        scan.extend_from_slice(&carry);
        scan.extend_from_slice(&buf[..n]);
        let scan_base = pos.saturating_sub(carry.len() as u64);
        if let Some(rel) = find_mp4_ftyp(&scan) {
            let abs = scan_base + rel as u64;
            if abs >= 4 {
                return Some(abs - 4); // ftyp 前 4 字节是 box 长度
            }
        }
        carry.clear();
        let keep = OVERLAP.min(n);
        carry.extend_from_slice(&buf[n - keep..n]);
        if n < SCAN_CHUNK {
            break;
        }
        pos += SCAN_CHUNK as u64;
    }
    None
}

/// 在字节流里找 "ftyp" + 合法 MP4 brand，返回 "ftyp" 四字符的起始下标。
fn find_mp4_ftyp(buf: &[u8]) -> Option<usize> {
    if buf.len() < 12 {
        return None;
    }
    let mut i = 0;
    while i + 12 <= buf.len() {
        if &buf[i..i + 4] == b"ftyp" && is_mp4_brand(&buf[i + 4..i + 8]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_mp4_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"mp42" | b"mp41" | b"isom" | b"iso2" | b"avc1" | b"mmp4" | b"M4V " | b"qt  "
    )
}

/// 校验 offset 处是否像 MP4 开头（ftyp box 长度合理 + brand 合法）。
fn looks_like_mp4(file: &mut File, offset: u64) -> bool {
    let mut head = [0u8; 12];
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    let box_len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
    box_len >= 8 && box_len <= 4096 && &head[4..8] == b"ftyp" && is_mp4_brand(&head[8..12])
}

/// 读取视频字节。len 为 Some 时只读声明长度，避免把尾部杂项带进去。
pub fn read_video(path: &Path, offset: u64, len: Option<u64>) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if offset >= size {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(offset))?;
    let available = size - offset;
    let want = len.map(|n| n.min(available)).unwrap_or(available);
    let mut bytes = Vec::with_capacity(want as usize);
    file.take(want).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gallery-live-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mp4_payload(size: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(size);
        data.extend_from_slice(&(24u32).to_be_bytes());
        data.extend_from_slice(b"ftypmp42isom");
        data.resize(size, 0xAA);
        data
    }

    #[test]
    fn detects_mp4_brand() {
        assert!(is_mp4_brand(b"mp42"));
        assert!(is_mp4_brand(b"isom"));
        assert!(!is_mp4_brand(b"heic"));
        assert!(!is_mp4_brand(b"jpeg"));
    }

    #[test]
    fn parses_xmp_lengths() {
        assert_eq!(
            parse_item_length(
                "Item:Mime=\"video/mp4\" Item:Semantic=\"MotionPhoto\" Item:Length=\"1103255\""
            ),
            Some(1103255)
        );
        assert_eq!(
            parse_micro_video_offset("GCamera:MicroVideoOffset=\"9184688\""),
            Some(9184688)
        );
        assert_eq!(parse_quoted_number("Item:Length = '4096'", "Item:Length"), Some(4096));
    }

    #[test]
    fn detects_motion_photo_by_item_length() {
        let dir = temp_dir("itemlen");
        let p = dir.join("sample.jpg");
        let video = mp4_payload(4096);
        let mut data = Vec::new();
        data.extend_from_slice(b"GCamera:MotionPhoto=\"1\" Item:Mime=\"video/mp4\" Item:Length=\"4096\"");
        data.extend_from_slice(&[0u8; 200]);
        data.extend_from_slice(&[0xFF, 0xD9]);
        data.extend_from_slice(&video);
        std::fs::write(&p, &data).unwrap();
        let info = detect(&p).unwrap();
        assert_eq!(info.kind, LiveKind::MotionPhoto);
        assert_eq!(info.video_offset, (data.len() - 4096) as u64);
        assert_eq!(info.video_len, Some(4096));
        let bytes = read_video(&p, info.video_offset, info.video_len).unwrap();
        assert_eq!(bytes.len(), 4096);
        assert_eq!(&bytes[4..8], b"ftyp");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_micro_video() {
        let dir = temp_dir("micro");
        let p = dir.join("micro.jpg");
        let video = mp4_payload(2048);
        let mut data = Vec::new();
        data.extend_from_slice(b"GCamera:MicroVideo=\"1\" GCamera:MicroVideoOffset=\"2048\"");
        data.extend_from_slice(&vec![0u8; 300]);
        data.extend_from_slice(&video);
        std::fs::write(&p, &data).unwrap();
        let info = detect(&p).unwrap();
        assert_eq!(info.kind, LiveKind::MicroVideo);
        assert_eq!(info.video_offset, (data.len() - 2048) as u64);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_embedded_mp4_without_xmp() {
        let dir = temp_dir("embedded");
        let p = dir.join("plain_live.jpg");
        let video = mp4_payload(2048);
        let mut data = vec![0xFF, 0xD8];
        data.extend_from_slice(&vec![0u8; 500]);
        data.extend_from_slice(&[0xFF, 0xD9]);
        data.extend_from_slice(&video);
        std::fs::write(&p, &data).unwrap();
        let info = detect(&p).unwrap();
        assert_eq!(info.kind, LiveKind::EmbeddedMp4);
        // SOI(2) + 500 填充 + EOI(2) = 504
        assert_eq!(info.video_offset, 504);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_sidecar_pair() {
        let dir = temp_dir("sidecar");
        let image = dir.join("IMG_1234.HEIC");
        let movie = dir.join("IMG_1234.MOV");
        let mut f = File::create(&image).unwrap();
        f.write_all(&[0u8; 2048]).unwrap();
        let mut f = File::create(&movie).unwrap();
        f.write_all(&[0u8; 4096]).unwrap();
        let info = detect_with_sidecar(&image).unwrap();
        assert_eq!(info.kind, LiveKind::Sidecar);
        let got = info.video_path.unwrap();
        // Windows 文件系统大小写不敏感，按扩展名不区分大小写比对。
        assert_eq!(got.extension().unwrap().to_string_lossy().to_ascii_lowercase(), "mov");
        assert_eq!(got.file_stem().unwrap(), "IMG_1234");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn plain_jpeg_not_detected() {
        let dir = temp_dir("plain");
        let p = dir.join("plain.jpg");
        let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
        data.extend_from_slice(&vec![0u8; 4096]);
        data.extend_from_slice(&[0xFF, 0xD9]);
        std::fs::write(&p, &data).unwrap();
        assert!(detect(&p).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
