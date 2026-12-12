use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ScanRootOption {
    pub path: String,
    pub photos: bool,
    pub archives: bool,
}

impl Default for ScanRootOption {
    fn default() -> Self {
        Self {
            path: String::new(),
            photos: true,
            archives: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub scan_roots: Vec<String>,
    #[serde(default)]
    pub scan_root_options: Vec<ScanRootOption>,
    pub scan_photos: bool,
    pub scan_archives: bool,
    pub cache_dir: String,
    pub thumb_cache_dir: String,
    pub zip_cache_dir: String,
    pub trash_dir: String,
    pub favorite_dir: String,
    pub groups_dir: String,
    pub thumb_size: u32,
    pub preview_size: u32,
    pub thumb_quality: u8,
    #[serde(default = "default_true")]
    pub detail_show_original: bool,
    #[serde(default = "default_scan_threads")]
    pub scan_threads: u32,
    /// 扫描时是否预生成缩略图/视频封面。
    /// 开启（默认）：图片加载模式为“缩略图”时，扫描后台生成图片缩略图与
    /// 视频封面；原图模式跳过图片缩略图。浏览期只读缓存，不生成缩略图，
    /// 缺图直接回退原图，优先保障浏览速度。扫描本身可后台慢慢跑。
    /// 关闭：扫描更快，但浏览时大量图片会回退原图、加载更慢。
    #[serde(default = "default_true")]
    pub scan_prewarm_thumbs: bool,
    pub page_size: u32,
    #[serde(default = "default_sort_key")]
    pub sort_key: String,
    #[serde(default = "default_sort_dir")]
    pub sort_dir: String,
    #[serde(default = "default_gallery_image_mode")]
    pub gallery_image_mode: String,
    #[serde(default = "default_image_layout")]
    pub image_layout: String,
    /// 图片之间的间距（像素），0 表示紧挨无边框间距。
    #[serde(default = "default_grid_gap")]
    pub grid_gap: u32,
    /// 图库卡片圆角（像素），0 表示直角。
    #[serde(default = "default_grid_radius")]
    pub grid_radius: u32,
    #[serde(default = "default_slideshow_interval_ms")]
    pub slideshow_interval_ms: u32,
    #[serde(default = "default_slideshow_animation")]
    pub slideshow_animation: String,
    pub ffmpeg_path: String,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub start_minimized: bool,
    #[serde(default = "default_update_check")]
    pub update_check: String,
    #[serde(default = "default_true")]
    pub show_file_name: bool,
    #[serde(default = "default_true")]
    pub show_file_size: bool,
    #[serde(default = "default_true")]
    pub show_dimensions: bool,
    #[serde(default = "default_true")]
    pub show_taken_at: bool,
    #[serde(default = "default_true")]
    pub show_folder: bool,
    #[serde(default = "default_true")]
    pub lightbox_show_file_name: bool,
    #[serde(default = "default_true")]
    pub lightbox_show_file_size: bool,
    #[serde(default = "default_true")]
    pub lightbox_show_dimensions: bool,
    #[serde(default)]
    pub lightbox_show_taken_at: bool,
    /// 灯箱详情是否显示文件创建时间。拍摄时间已下线，时间类字段只剩创建与修改。
    pub lightbox_show_created_at: bool,
    #[serde(default)]
    pub lightbox_show_folder: bool,
}

fn default_true() -> bool {
    true
}

fn default_update_check() -> String {
    "daily".into()
}

fn default_sort_key() -> String {
    "mtime".into()
}

fn default_sort_dir() -> String {
    "desc".into()
}

fn default_gallery_image_mode() -> String {
    "thumb".into()
}

fn default_image_layout() -> String {
    "justified".into()
}

fn default_grid_gap() -> u32 {
    8
}

fn default_grid_radius() -> u32 {
    3
}

fn default_slideshow_interval_ms() -> u32 {
    3000
}

fn default_slideshow_animation() -> String {
    "fade".into()
}

fn default_scan_threads() -> u32 {
    // 默认单线程：低配机/机械盘上并行探测与缩略图反而会加剧随机读。
    // 需要更快的机器可在设置页调到 2-16。
    1
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: 55000,
            password: String::new(),
            scan_roots: Vec::new(),
            scan_root_options: Vec::new(),
            scan_photos: true,
            scan_archives: true,
            cache_dir: "cache".into(),
            thumb_cache_dir: String::new(),
            zip_cache_dir: String::new(),
            trash_dir: "trash".into(),
            favorite_dir: "收藏".into(),
            groups_dir: "分组".into(),
            thumb_size: 1024,
            preview_size: 1600,
            thumb_quality: 85,
            detail_show_original: true,
            scan_threads: default_scan_threads(),
            scan_prewarm_thumbs: true,
            page_size: 60,
            sort_key: default_sort_key(),
            sort_dir: default_sort_dir(),
            gallery_image_mode: default_gallery_image_mode(),
            image_layout: default_image_layout(),
            grid_gap: default_grid_gap(),
            grid_radius: default_grid_radius(),
            slideshow_interval_ms: default_slideshow_interval_ms(),
            slideshow_animation: default_slideshow_animation(),
            ffmpeg_path: String::new(),
            autostart: false,
            close_to_tray: true,
            start_minimized: false,
            update_check: default_update_check(),
            show_file_name: true,
            show_file_size: true,
            show_dimensions: true,
            show_taken_at: true,
            show_folder: true,
            lightbox_show_file_name: true,
            lightbox_show_file_size: true,
            lightbox_show_dimensions: true,
            lightbox_show_taken_at: true,
            lightbox_show_created_at: true,
            lightbox_show_folder: false,
        }
    }
}

impl Config {
    pub fn load_or_create(base: &Path) -> Result<Self> {
        let path = base.join("config.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("读取配置失败: {}", path.display()))?;
            let cfg: Config = serde_json::from_str(&raw)
                .with_context(|| format!("解析配置失败: {}", path.display()))?;
            Ok(cfg)
        } else {
            let cfg = Config::default();
            cfg.save(base)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, base: &Path) -> Result<()> {
        let path = base.join("config.json");
        let tmp = base.join("config.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn path(&self, base: &Path, value: &str) -> PathBuf {
        let p = PathBuf::from(value);
        if p.is_absolute() {
            p
        } else {
            base.join(p)
        }
    }

    /// 返回某个扫描根目录的有效扫描内容。
    /// 新配置没有该目录的独立选项时，回退到旧版全局开关，保证老配置行为不变。
    pub fn scan_options_for(&self, path: &Path) -> ScanRootOption {
        let path_str = path.to_string_lossy().to_string();
        let key = scan_path_key(&path_str);
        self.scan_root_options
            .iter()
            .find(|option| scan_path_key(&option.path) == key)
            .cloned()
            .unwrap_or_else(|| ScanRootOption {
                path: path_str,
                photos: self.scan_photos,
                archives: self.scan_archives,
            })
    }

    /// 返回路径所属扫描根目录的有效选项；不在任何扫描目录内时返回 None。
    /// 子目录优先使用最近的根目录选项；旧配置缺少逐目录选项时回退到全局开关。
    pub fn scan_option_for_scope(&self, path: &Path) -> Option<ScanRootOption> {
        let path_key = scan_path_key(&path.to_string_lossy());
        let mut best: Option<(usize, ScanRootOption)> = None;
        for option in &self.scan_root_options {
            let root_key = scan_path_key(&option.path);
            if root_key.is_empty() {
                continue;
            }
            let contains = path_key == root_key
                || path_key
                    .strip_prefix(&root_key)
                    .is_some_and(|rest| rest.starts_with('/'));
            if contains && best.as_ref().map(|(len, _)| root_key.len() > *len).unwrap_or(true) {
                best = Some((root_key.len(), option.clone()));
            }
        }
        if best.is_some() {
            return best.map(|(_, option)| option);
        }

        // 兼容旧配置：scan_root_options 为空时，按 scan_roots + 全局开关判断。
        let mut legacy: Option<(usize, String)> = None;
        for root in &self.scan_roots {
            let root_key = scan_path_key(root);
            if root_key.is_empty() {
                continue;
            }
            let contains = path_key == root_key
                || path_key
                    .strip_prefix(&root_key)
                    .is_some_and(|rest| rest.starts_with('/'));
            if contains && legacy.as_ref().map(|(len, _)| root_key.len() > *len).unwrap_or(true) {
                legacy = Some((root_key.len(), root.clone()));
            }
        }
        legacy.map(|(_, root)| ScanRootOption {
            path: root,
            photos: self.scan_photos,
            archives: self.scan_archives,
        })
    }

    /// 扫描子目录时，向上寻找最近的扫描根目录选项；
    /// 否则子目录重扫会错误地回退到全局开关。
    pub fn scan_options_for_scope(&self, path: &Path) -> ScanRootOption {
        self.scan_option_for_scope(path)
            .unwrap_or_else(|| self.scan_options_for(path))
    }

    pub fn cache_path(&self, base: &Path) -> PathBuf {
        self.path(base, &self.cache_dir)
    }

    pub fn thumb_root(&self, base: &Path) -> PathBuf {
        if self.thumb_cache_dir.trim().is_empty() {
            self.cache_path(base).join("thumbs")
        } else {
            self.path(base, &self.thumb_cache_dir)
        }
    }

    pub fn zip_cache_root(&self, base: &Path) -> PathBuf {
        if self.zip_cache_dir.trim().is_empty() {
            self.cache_path(base).join("archives")
        } else {
            self.path(base, &self.zip_cache_dir)
        }
    }

    pub fn archive_cache_root(&self, base: &Path) -> PathBuf {
        self.zip_cache_root(base)
    }

    pub fn live_root(&self, base: &Path) -> PathBuf {
        self.cache_path(base).join("live")
    }

    pub fn ensure_dirs(&self, base: &Path) -> Result<()> {
        for p in [
            self.cache_path(base),
            self.thumb_root(base),
            self.zip_cache_root(base),
            self.live_root(base),
            self.path(base, &self.trash_dir),
            self.path(base, &self.favorite_dir),
            self.path(base, &self.groups_dir),
        ] {
            fs::create_dir_all(&p)
                .with_context(|| format!("创建目录失败: {}", p.display()))?;
        }
        Ok(())
    }

    pub fn is_under_excluded(&self, base: &Path, path: &Path) -> bool {
        let excluded = [
            self.cache_path(base),
            self.thumb_root(base),
            self.zip_cache_root(base),
            self.path(base, &self.trash_dir),
            self.path(base, &self.favorite_dir),
            self.path(base, &self.groups_dir),
        ];
        excluded.iter().any(|root| path.starts_with(root))
    }
}

fn scan_path_key(value: &str) -> String {
    value
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

pub fn resolve_base_dir() -> PathBuf {
    if let Ok(v) = std::env::var("GALLERY_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("config.json").exists() {
                return dir.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn missing_display_flags_stay_visible() {
        let cfg: Config = serde_json::from_str(r#"{"host":"127.0.0.1"}"#).unwrap();
        assert!(cfg.show_file_name);
        assert!(cfg.show_file_size);
        assert!(cfg.show_dimensions);
        assert!(cfg.show_taken_at);
        assert!(cfg.show_folder);
    }

    #[test]
    fn missing_sort_settings_keep_legacy_order() {
        let cfg: Config = serde_json::from_str(r#"{"host":"127.0.0.1"}"#).unwrap();
        assert_eq!(cfg.sort_key, "mtime");
        assert_eq!(cfg.sort_dir, "desc");
    }

    #[test]
    fn missing_image_layout_defaults_to_justified() {
        let cfg: Config = serde_json::from_str(r#"{"host":"127.0.0.1"}"#).unwrap();
        assert_eq!(cfg.image_layout, "justified");

        let cfg: Config =
            serde_json::from_str(r#"{"host":"127.0.0.1","image_layout":"contain"}"#).unwrap();
        assert_eq!(cfg.image_layout, "contain");
    }

    #[test]
    fn missing_grid_settings_use_visible_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"host":"127.0.0.1"}"#).unwrap();
        assert_eq!(cfg.grid_gap, 8);
        assert_eq!(cfg.grid_radius, 3);
    }

    #[test]
    fn missing_slideshow_settings_use_safe_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"host":"127.0.0.1"}"#).unwrap();
        assert_eq!(cfg.slideshow_interval_ms, 3000);
        assert_eq!(cfg.slideshow_animation, "fade");
        assert_eq!(cfg.update_check, "daily");
    }

    #[test]
    fn old_config_falls_back_to_global_scan_flags() {
        let cfg: Config = serde_json::from_str(
            r#"{"scan_roots":["D:\\Photos"],"scan_photos":false,"scan_archives":true}"#,
        )
        .unwrap();
        let option = cfg.scan_options_for(std::path::Path::new(r"D:\Photos"));
        assert!(!option.photos);
        assert!(option.archives);
    }

    #[test]
    fn per_root_scan_options_override_global_flags() {
        let cfg: Config = serde_json::from_str(
            r#"{
                "scan_roots":["D:\\Photos","D:\\Books"],
                "scan_photos":true,
                "scan_archives":true,
                "scan_root_options":[
                    {"path":"d:/photos/","photos":true,"archives":false},
                    {"path":"D:\\Books","photos":false,"archives":true}
                ]
            }"#,
        )
        .unwrap();
        let photos = cfg.scan_options_for(std::path::Path::new(r"D:\Photos"));
        let books = cfg.scan_options_for(std::path::Path::new(r"D:\Books"));
        assert!(photos.photos);
        assert!(!photos.archives);
        assert!(!books.photos);
        assert!(books.archives);
    }

    #[test]
    fn scope_uses_nearest_root_option() {
        let cfg: Config = serde_json::from_str(
            r#"{
                "scan_roots":["D:\\Photos","D:\\Photos\\Books"],
                "scan_photos":true,
                "scan_archives":true,
                "scan_root_options":[
                    {"path":"D:\\Photos","photos":true,"archives":true},
                    {"path":"D:\\Photos\\Books","photos":false,"archives":true}
                ]
            }"#,
        )
        .unwrap();

        let parent = cfg
            .scan_option_for_scope(std::path::Path::new(r"D:\Photos\Camera\a.jpg"))
            .unwrap();
        let child = cfg
            .scan_option_for_scope(std::path::Path::new(r"D:\Photos\Books\a.zip"))
            .unwrap();
        assert!(parent.photos);
        assert!(!child.photos);
        assert!(cfg
            .scan_option_for_scope(std::path::Path::new(r"D:\Other\a.jpg"))
            .is_none());
    }

    #[test]
    fn legacy_roots_fall_back_to_global_flags_for_scope() {
        let cfg: Config = serde_json::from_str(
            r#"{"scan_roots":["D:\\Photos"],"scan_photos":false,"scan_archives":true}"#,
        )
        .unwrap();
        let option = cfg
            .scan_option_for_scope(std::path::Path::new(r"D:\Photos\Camera\a.jpg"))
            .unwrap();
        assert!(!option.photos);
        assert!(option.archives);
    }
}
