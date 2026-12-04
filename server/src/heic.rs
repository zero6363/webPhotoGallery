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
