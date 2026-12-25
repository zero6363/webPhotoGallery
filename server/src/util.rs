use chrono::{Local, TimeZone};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::path::Path;

type HmacSha256 = Hmac<Sha256>;

const SAFE_NAME_MAX: usize = 180;
const ASCII_HEADER_NAME_MAX: usize = 120;

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex(&hasher.finalize())
}

pub fn hmac_sha256_hex(key: &str, msg: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC key");
    mac.update(msg.as_bytes());
    hex(&mac.finalize().into_bytes())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn now_unix() -> i64 {
    Local::now().timestamp()
}

pub fn now_local_string() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn format_unix(secs: i64) -> String {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .unwrap_or_else(Local::now)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

pub fn extension_lower(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "jpg" | "jpeg" | "jfif" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "avif" | "heic" | "heif"
    )
}

pub fn is_video_ext(ext: &str) -> bool {
    matches!(
        ext,
        "mp4" | "mov" | "m4v" | "3gp" | "mkv" | "webm" | "avi" | "wmv" | "flv"
    )
}

pub fn is_archive_ext(ext: &str) -> bool {
    matches!(ext, "zip" | "cbz" | "rar" | "cbr" | "7z" | "cb7")
}

pub fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 只用于写目标目录、下载回退名，不修改数据库里的原始名称。
pub fn safe_file_name(name: &str) -> String {
    safe_file_name_with_limit(name, SAFE_NAME_MAX)
}

pub fn safe_file_name_with_limit(name: &str, max_len: usize) -> String {
    let leaf = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let raw = if leaf.is_empty() || leaf == "." || leaf == ".." {
        "image"
    } else {
        leaf
    };
    let (mut stem, ext) = split_file_name(raw);
    stem = sanitize_component(&stem);
    let ext = sanitize_component(&ext);
    let ext = if component_len(&ext) > 24 {
        truncate_component(&ext, 24)
    } else {
        ext
    };

    if stem.is_empty() {
        stem = "image".to_string();
    }
    if is_windows_reserved(&stem) {
        stem = format!("_{stem}");
    }

    let ext_part = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    if component_len(&stem) + component_len(&ext_part) <= max_len {
        return format!("{stem}{ext_part}");
    }

    // 超长时保留扩展名，并在扩展名前加短哈希，降低截断后的重名概率。
    let suffix = format!("~{}", &sha256_hex(raw)[..8]);
    let available = max_len
        .saturating_sub(component_len(&suffix))
        .saturating_sub(component_len(&ext_part));
    let stem = truncate_component(&stem, available);
    let stem = if stem.is_empty() {
        "image".to_string()
    } else {
        stem
    };
    format!("{stem}{suffix}{ext_part}")
}

fn split_file_name(name: &str) -> (String, String) {
    if let Some(pos) = name.rfind('.') {
        if pos > 0 && pos + 1 < name.len() {
            return (name[..pos].to_string(), name[pos + 1..].to_string());
        }
        if pos > 0 && pos + 1 == name.len() {
            return (name[..pos].to_string(), String::new());
        }
    }
    (name.to_string(), String::new())
}

fn sanitize_component(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| {
            if c == '\0'
                || c.is_control()
                || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned.trim_end_matches(|c| c == ' ' || c == '.').to_string()
}

fn is_windows_reserved(stem: &str) -> bool {
    let base = stem
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(|c| c == ' ' || c == '.')
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && matches!(base.as_bytes()[3], b'1'..=b'9'))
}

fn component_len(input: &str) -> usize {
    #[cfg(windows)]
    {
        input.encode_utf16().count()
    }
    #[cfg(not(windows))]
    {
        input.len()
    }
}

fn truncate_component(input: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        let mut next = out.clone();
        next.push(ch);
        if component_len(&next) > max_len {
            break;
        }
        out.push(ch);
    }
    out
}

fn ascii_header_name(name: &str) -> String {
    let safe = safe_file_name_with_limit(name, ASCII_HEADER_NAME_MAX);
    let mut out = String::with_capacity(safe.len());
    for ch in safe.chars() {
        if ch.is_ascii_graphic() && ch != '"' && ch != '\\' {
            out.push(ch);
        } else if ch == ' ' {
            out.push(' ');
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "download".to_string()
    } else {
        out
    }
}

/// RFC 5987 的 Content-Disposition；超长编码时退回安全 ASCII 名，避免响应头过大。
pub fn content_disposition(name: &str) -> String {
    let fallback = ascii_header_name(name);
    let encoded = percent_encode(name);
    if encoded.len() <= 1800 {
        format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
    } else {
        format!("attachment; filename=\"{fallback}\"")
    }
}

/// 把 Windows 路径统一成反斜杠形式，并折叠重复分隔符。
///
/// 同一个文件必须始终得到同一个路径字符串，否则 SQLite 的 `path UNIQUE`
/// 会把 `/` 与 `\` 混用的路径当成两条记录。开头的 `\\` 是 UNC 或 `\\?\`
/// 扩展路径前缀，需要原样保留。
pub fn normalize_path_text(value: &str) -> String {
    #[cfg(windows)]
    {
        let replaced = value.replace('/', "\\");
        let keep_leading_pair = replaced.starts_with("\\\\");
        let mut out = String::with_capacity(replaced.len());
        let mut prev_sep = false;
        for (index, ch) in replaced.chars().enumerate() {
            if ch == '\\' {
                if keep_leading_pair && index < 2 {
                    out.push(ch);
                    prev_sep = true;
                    continue;
                }
                if prev_sep {
                    continue;
                }
                prev_sep = true;
                out.push(ch);
            } else {
                prev_sep = false;
                out.push(ch);
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        value.to_string()
    }
}

pub fn path_string(path: &Path) -> String {
    normalize_path_text(&path.to_string_lossy())
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn folder_string(path: &Path) -> String {
    path.parent()
        .map(|p| normalize_path_text(&p.to_string_lossy()))
        .unwrap_or_default()
}

/// 扫描时跳过的目录：只列明确的系统/工具生成目录，不按 `.` 前缀一刀切。
/// `.` 开头常被用户自己用来命名相册（如 `.私房照`、`.2024旅行`），
/// 宽泛跳过会误伤；真正需要排除的是版本控制与已知系统目录。
pub fn is_hidden_dir(name: &str) -> bool {
    name.starts_with('$')
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("@eaDir")
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
        || name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case(".svn")
        || name.eq_ignore_ascii_case(".hg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn normalize_path_text_unifies_slashes_and_collapses_duplicates() {
        assert_eq!(
            normalize_path_text("S:/bak/pictures/QQ\\a.jpg"),
            r"S:\bak\pictures\QQ\a.jpg"
        );
        assert_eq!(normalize_path_text("S:\\\\bak//pictures"), r"S:\bak\pictures");
        assert_eq!(normalize_path_text("//nas/share/a"), r"\\nas\share\a");
        assert_eq!(normalize_path_text("//?/C:/a/b"), r"\\?\C:\a\b");
    }

    #[test]
    fn sanitizes_invalid_and_reserved_names() {
        assert_eq!(safe_file_name("a?b*c.jpg"), "a_b_c.jpg");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("  ..  "), "image");
        assert_eq!(safe_file_name("dir/图片 1.jpg"), "图片 1.jpg");
    }

    #[test]
    fn truncates_long_names_and_keeps_extension() {
        let raw = format!("{}.jpg", "a".repeat(500));
        let safe = safe_file_name(&raw);
        assert!(safe.ends_with(".jpg"));
        assert!(component_len(&safe) <= SAFE_NAME_MAX);
        assert!(safe.contains('~'));
    }

    #[test]
    fn content_disposition_stays_header_safe() {
        let value = content_disposition("照片 \"<x>\".jpg");
        assert!(value.contains("filename*=UTF-8''"));
        assert!(!value.contains('\n'));
        assert!(!value.contains('\r'));
    }

    #[test]
    fn hidden_dir_only_skips_known_system_dirs() {
        // 用户自建的 . 开头相册应当被扫描，不再一刀切跳过。
        assert!(!is_hidden_dir(".私房照"));
        assert!(!is_hidden_dir(".2024旅行"));
        assert!(!is_hidden_dir(".hidden-photos"));
        // 明确的版本控制/系统目录仍跳过。
        assert!(is_hidden_dir(".git"));
        assert!(is_hidden_dir(".SVN"));
        assert!(is_hidden_dir(".hg"));
        assert!(is_hidden_dir("$RECYCLE.BIN"));
        assert!(is_hidden_dir("System Volume Information"));
        assert!(is_hidden_dir("@eaDir"));
        assert!(is_hidden_dir("node_modules"));
        assert!(is_hidden_dir("target"));
        // 普通目录正常扫描。
        assert!(!is_hidden_dir("Photos"));
        assert!(!is_hidden_dir("我的照片"));
    }
}
