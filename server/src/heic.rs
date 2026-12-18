#![cfg(windows)]

use anyhow::{Context, Result};
use image::{DynamicImage, RgbImage};
use std::path::Path;
use windows::core::HSTRING;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppBGR, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

pub fn is_heif_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .as_deref(),
        Some("heic") | Some("heif") | Some("hif")
    )
}

/// 判断文件是否 HEIC/HEIF：先看后缀，再看文件头。
///
/// 有些相机/传输工具会把 HEIC 存成 `.jpg`，只信后缀会导致解码失败
/// （image crate 报 "Illegal start bytes"）。这里按 ISO BMFF 的 `ftyp` box
/// 嗅探实际格式，major brand / 兼容品牌命中 HEIF 系列即当作 HEIC 处理。
/// 只读取开头一小段，不做完整解析，开销可忽略。
pub fn is_heif_file(path: &Path) -> bool {
    if is_heif_path(path) {
        return true;
    }
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 64];
    let Ok(n) = file.read(&mut head) else {
        return false;
    };
    if n < 12 {
        return false;
    }
    // ftyp box：字节 4..8 为 "ftyp"，字节 8..12 为 major brand。
    if &head[4..8] != b"ftyp" {
        return false;
    }
    is_heif_brand(&head[8..12]) || compatible_brands_are_heif(&head[12..n])
}

fn is_heif_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"heif" | b"mif1" | b"msf1" | b"heim" | b"heis"
    )
}

/// 检查 ftyp 之后的 compatible brands（每 4 字节一个）里是否有 HEIF 品牌。
fn compatible_brands_are_heif(brands: &[u8]) -> bool {
    brands.chunks_exact(4).any(is_heif_brand)
}

pub fn dimensions(path: &Path) -> Result<(u32, u32)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("创建 WIC 工厂失败")?;
        let file_name = HSTRING::from(path.to_string_lossy().to_string());
        let decoder = factory
            .CreateDecoderFromFilename(
                &file_name,
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .with_context(|| format!("系统 HEIF 解码器打不开: {}", path.display()))?;
        let frame = decoder.GetFrame(0).context("读取 HEIF 首帧失败")?;
        let mut width = 0u32;
        let mut height = 0u32;
        frame.GetSize(&mut width, &mut height)?;
        Ok((width, height))
    }
}

pub fn decode(path: &Path) -> Result<DynamicImage> {    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("创建 WIC 工厂失败")?;
        let file_name = HSTRING::from(path.to_string_lossy().to_string());
        let decoder = factory
            .CreateDecoderFromFilename(
                &file_name,
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .with_context(|| format!("系统 HEIF 解码器打不开: {}", path.display()))?;
        let frame = decoder.GetFrame(0).context("读取 HEIF 首帧失败")?;
        let converter = factory.CreateFormatConverter().context("创建 WIC 转换器失败")?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat24bppBGR,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .context("初始化 WIC 转换器失败")?;

        let mut width = 0u32;
        let mut height = 0u32;
        converter.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 {
            anyhow::bail!("HEIF 图片尺寸为空");
        }
        let stride = (width * 3 + 3) & !3;
        let mut buffer = vec![0u8; (stride * height) as usize];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut buffer)
            .context("复制 HEIF 像素失败")?;

        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            let start = (y * stride) as usize;
            rgb.extend_from_slice(&buffer[start..start + (width * 3) as usize]);
        }
        let image = RgbImage::from_raw(width, height, rgb).context("构造 HEIF 位图失败")?;
        Ok(DynamicImage::ImageRgb8(image))
    }
}

/// 系统 HEIF 扩展解不开时的兜底：用 ffmpeg 把首帧解成 PNG 再交给 image 解析。
/// 适合 10-bit、带 HDR 增益图等 WIC 不支持的 HEIC；不要求系统安装 HEIF 扩展。
pub fn decode_via_ffmpeg(ffmpeg: &Path, path: &Path) -> Result<DynamicImage> {
    use std::process::Command;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-noautorotate", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let output = cmd.output().context("启动 ffmpeg 解码 HEIF 失败")?;
    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr.trim().chars().take(160).collect();
        anyhow::bail!("ffmpeg 解码 HEIF 失败：{detail}");
    }
    image::load_from_memory(&output.stdout).context("解析 ffmpeg 输出的 HEIF 图片失败")
}

pub fn decode_bytes(bytes: &[u8], hint: &str) -> Result<DynamicImage> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = std::env::temp_dir().join(format!(
        "gallery-heif-{}-{}.heic",
        std::process::id(),
        stamp
    ));
    std::fs::write(&temp, bytes).with_context(|| format!("写入 HEIF 临时文件失败: {hint}"))?;
    let result = decode(&temp);
    let _ = std::fs::remove_file(&temp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_head(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn detects_heif_by_header_even_with_wrong_extension() {
        let dir = std::env::temp_dir().join(format!("gallery-heif-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // ISO BMFF: box size + "ftyp" + major brand "heic"
        let mut heic = Vec::new();
        heic.extend_from_slice(&24u32.to_be_bytes());
        heic.extend_from_slice(b"ftyp");
        heic.extend_from_slice(b"heic");
        heic.extend_from_slice(b"mif1heic");
        // 后缀故意写成 .jpg，验证按文件头识别
        let p = write_head(&dir, "mislabeled.jpg", &heic);
        assert!(is_heif_file(&p), "错后缀的 HEIC 应被文件头识别");

        // 普通 JPEG（FF D8 FF E0 ... JFIF）不应误判
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0, 1];
        let p2 = write_head(&dir, "real.jpg", &jpg);
        assert!(!is_heif_file(&p2), "正常 JPEG 不应识别为 HEIC");

        // 后缀是 .heic 的直接识别（即使头不是标准 ftyp，保持向后兼容）
        let p3 = write_head(&dir, "by-name.heic", &jpg);
        assert!(is_heif_file(&p3), ".heic 后缀应直接识别");

        // 太短的文件不 panic
        let p4 = write_head(&dir, "tiny.jpg", &[0u8; 4]);
        assert!(!is_heif_file(&p4));

        std::fs::remove_dir_all(&dir).ok();
    }
}
