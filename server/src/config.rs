use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 一条定时扫描规则：每天 / 每周（星期几）/ 每月（几号），时刻统一 "HH:MM"。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct AutoScanSchedule {
    /// daily | weekly | monthly
    pub kind: String,
    /// weekly: 1=周一..7=周日；monthly: 1..31；daily 忽略。
    pub day: u32,
    /// HH:MM
    pub time: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct AutoScanRule {
    /// 间隔扫描：每隔多少分钟扫一次；0 表示关闭。
    pub interval_minutes: u32,
    /// 间隔扫描：每隔多少天扫一次（从上次扫描算起）；0 表示关闭。
    pub interval_days: u32,
    /// 统一定时规则（每天 / 每周 / 每月）。
    pub schedules: Vec<AutoScanSchedule>,
    /// 旧版每天定时配置；读取后迁移到 schedules，保存时不再产生。
    pub daily_times: Vec<String>,
    /// 文件变化时自动扫描（依赖目录监听）。
    pub watch: bool,
}

impl AutoScanRule {
    pub fn is_enabled(&self) -> bool {
        self.interval_minutes > 0
            || self.interval_days > 0
            || !self.schedules.is_empty()
            || self.watch
    }

    /// 把旧 daily_times 迁移到 schedules，并做校验、去重、排序。
    pub fn normalize(&mut self) {
        for time in self.daily_times.drain(..) {
            let time = time.trim().to_string();
            if crate::auto_scan::parse_hhmm(&time).is_some()
                && !self.schedules.iter().any(|s| s.kind == "daily" && s.time == time)
            {
                self.schedules.push(AutoScanSchedule {
                    kind: "daily".into(),
                    day: 0,
                    time,
                });
            }
        }
        self.schedules.retain(|s| {
            let valid_time = crate::auto_scan::parse_hhmm(&s.time).is_some();
            match s.kind.as_str() {
                "daily" => valid_time,
                "weekly" => valid_time && (1..=7).contains(&s.day),
                "monthly" => valid_time && (1..=31).contains(&s.day),
                _ => false,
            }
        });
        self.schedules.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then(a.day.cmp(&b.day))
                .then(a.time.cmp(&b.time))
        });
        self.schedules.dedup_by(|a, b| a.kind == b.kind && a.day == b.day && a.time == b.time);
        self.interval_minutes = self.interval_minutes.min(10080);
        self.interval_days = self.interval_days.min(365);
    }
}

/// 全局自动扫描时间策略：白名单只在这些时段跑，黑名单在这些时段不跑，
/// 黑名单优先；两者都为空时等于全天可用。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ScanTimePolicy {
    pub enabled: bool,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ScanRootOption {
    pub path: String,
    pub photos: bool,
    pub archives: bool,
    /// 这个目录的自动扫描规则；默认全关，避免升级后突然开始扫盘。
    pub auto: AutoScanRule,
}

impl Default for ScanRootOption {
    fn default() -> Self {
        Self {
            path: String::new(),
            photos: true,
            archives: true,
            auto: AutoScanRule::default(),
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
    /// 全局自动扫描时段策略（手动扫描不受它限制）。
    pub scan_time_policy: ScanTimePolicy,
    /// 磁盘繁忙阈值（百分比）。PDH 的 % Disk Time 连续超过它即判定繁忙，
    /// 自动扫描会推迟；手动扫描不受影响。
    #[serde(default = "default_disk_threshold")]
    pub scan_disk_threshold: u32,
    /// 文件变化监听的静默时长（秒）：最后一个事件之后要安静这么久才触发扫描。
    /// 每来一个新事件都会重新计时，所以批量复制期间不会中途扫描。
    #[serde(default = "default_watch_quiet_secs")]
    pub watch_quiet_secs: u32,
    /// 扫描时跳过小于该体积的媒体文件（KB）。0 表示关闭过滤。
    /// 隐藏目录/系统目录里常有 256B 之类的占位图，它们无法解码且会污染图库。
    #[serde(default = "default_min_media_size_kb")]
    pub min_media_size_kb: u32,
}

fn default_true() -> bool {
    true
}

fn default_update_check() -> String {
    "daily".into()
}

fn default_disk_threshold() -> u32 {
    70
}

fn default_watch_quiet_secs() -> u32 {
    300
}

/// 静默时长的合法范围（秒）。太短会在批量复制中途触发扫描，太长则变化后迟迟不扫。
pub fn clamp_watch_quiet_secs(secs: u32) -> u32 {
    secs.clamp(15, 3600)
}

fn default_min_media_size_kb() -> u32 {
    1
}

/// 1KB 足以滤掉 256B 占位图，又不会误伤常见的极小缩略图；
/// 上限 1MB 防止误填大数值把正常照片全部排除。0 表示关闭过滤。
pub fn clamp_min_media_size_kb(kb: u32) -> u32 {
    kb.clamp(0, 1024)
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
            scan_time_policy: ScanTimePolicy::default(),
            scan_disk_threshold: default_disk_threshold(),
            watch_quiet_secs: default_watch_quiet_secs(),
            min_media_size_kb: default_min_media_size_kb(),
        }
    }
}

impl Config {
    pub fn load_or_create(base: &Path) -> Result<Self> {
        let path = base.join("config.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("读取配置失败: {}", path.display()))?;
            let mut cfg: Config = serde_json::from_str(&raw)
                .with_context(|| format!("解析配置失败: {}", path.display()))?;
            cfg.normalize_paths();
            cfg.normalize_auto_rules();
            Ok(cfg)
        } else {
            let cfg = Config::default();
            cfg.save(base)?;
            Ok(cfg)
        }
    }

    /// 统一扫描根路径写法（Windows 下 `/` 与 `\` 都收敛为 `\`），
    /// 并按不区分分隔符/大小写的键去重，避免同一目录以两种写法进入监听和扫描。
    pub fn normalize_paths(&mut self) {
        let mut roots: Vec<String> = Vec::new();
        for raw in std::mem::take(&mut self.scan_roots) {
            let cleaned = clean_path(&raw);
            if cleaned.is_empty() {
                continue;
            }
            let key = scan_path_key(&cleaned);
            if !roots.iter().any(|r| scan_path_key(r) == key) {
                roots.push(cleaned);
            }
        }
        self.scan_roots = roots;

        let mut options: Vec<ScanRootOption> = Vec::new();
        for mut option in std::mem::take(&mut self.scan_root_options) {
            option.path = clean_path(&option.path);
            if option.path.is_empty() {
                continue;
            }
            let key = scan_path_key(&option.path);
            if !options.iter().any(|o| scan_path_key(&o.path) == key) {
                options.push(option);
            }
        }
        self.scan_root_options = options;
    }

    /// 统一收敛每个扫描根的自动扫描规则（旧 daily_times 迁移 + 校验去重）。
    pub fn normalize_auto_rules(&mut self) {
        for option in &mut self.scan_root_options {
            option.auto.normalize();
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
                auto: AutoScanRule::default(),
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
            auto: AutoScanRule::default(),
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

/// 清洗用户粘贴进来的路径。
///
/// Windows 的地址栏、"复制地址"、聊天窗口都会夹带不可见字符（零宽空格、
/// 方向标记、BOM），资源管理器照常能打开，但按字面去 `is_dir()` 一定失败，
/// 表现为"目录明明在，程序说不存在"。这里统一去掉这些字符，并去掉尾随分隔符，
/// 避免 `D:\Photos\` 与 `D:\Photos` 被当成两个目录。
pub fn clean_path(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|c| {
            !matches!(
                *c,
                '\u{200b}'..='\u{200f}'   // 零宽空格、LRM/RLM、零宽连接符
                    | '\u{202a}'..='\u{202e}' // 方向嵌入/覆盖
                    | '\u{2060}'..='\u{2064}' // word joiner 等
                    | '\u{feff}'              // BOM
                    | '\u{00a0}'              // 不换行空格
            )
        })
        .collect();
    let trimmed = filtered.trim();
    let normalized = crate::util::normalize_path_text(trimmed);
    let without_sep = normalized.trim_end_matches(['\\', '/']);
    if without_sep.is_empty() {
        // 只输入了分隔符的情况保留原样，交给后续 is_dir() 判断；
        // 盘符根（D:）不能退化成 D，否则会被当成相对路径。
        return normalized;
    }
    if without_sep.len() == 2 && without_sep.ends_with(':') {
        // "D:\" 的 after-trim 结果是 "D:"，补回分隔符，保持绝对路径语义。
        return format!("{without_sep}\\");
    }
    without_sep.to_string()
}

fn scan_path_key(value: &str) -> String {
    clean_path(value)
        .replace('\\', "/")
        .to_lowercase()
        .trim_end_matches('/')
        .to_string()
}

/// 供 API 层比较两个路径是否指向同一目录：
/// 大小写、分隔符方向、尾随分隔符与不可见字符都不敏感。
pub fn scan_path_key_for_compare(value: &str) -> String {
    scan_path_key(value)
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
    use super::{AutoScanRule, Config};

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

    #[test]
    fn clean_path_unifies_separators_and_normalize_paths_dedupes_roots() {
        assert_eq!(
            super::clean_path("S:/bak/pictures/"),
            crate::util::normalize_path_text("S:/bak/pictures")
        );
        let mut cfg: Config = serde_json::from_str(
            r#"{
                "scan_roots":["S:/bak/pictures/","S:\\bak\\pictures"],
                "scan_root_options":[
                    {"path":"S:/bak/pictures","photos":true,"archives":true},
                    {"path":"S:\\bak\\pictures","photos":false,"archives":true}
                ]
            }"#,
        )
        .unwrap();
        cfg.normalize_paths();
        assert_eq!(cfg.scan_roots.len(), 1);
        assert_eq!(
            cfg.scan_roots[0],
            crate::util::normalize_path_text("S:/bak/pictures")
        );
        assert_eq!(cfg.scan_root_options.len(), 1);
        assert_eq!(cfg.scan_root_options[0].path, cfg.scan_roots[0]);
    }

    #[test]
    fn clean_path_strips_invisible_characters() {
        // 地址栏复制出来的路径常夹带零宽空格（U+200B）。
        assert_eq!(
            super::clean_path("S:\u{200b}\\新建文件夹\\\u{200b}p"),
            r"S:\新建文件夹\p"
        );
        assert_eq!(super::clean_path("\u{feff}D:\\Photos\u{00a0}"), r"D:\Photos");
    }

    #[test]
    fn clean_path_keeps_drive_root_and_drops_trailing_separator() {
        assert_eq!(super::clean_path(r"D:\Photos\"), r"D:\Photos");
        assert_eq!(super::clean_path("D:\\"), "D:\\");
        assert_eq!(super::clean_path(r"\\nas\share\"), r"\\nas\share");
        assert_eq!(super::clean_path("   "), "");
    }

    #[test]
    fn watch_quiet_secs_defaults_to_five_minutes_and_clamps() {
        // 老配置没有这个字段时，serde 默认值必须是 5 分钟，而不是 0（0 会导致每次事件立刻扫描）。
        let cfg: Config = serde_json::from_str(r#"{"scan_roots":[]}"#).unwrap();
        assert_eq!(cfg.watch_quiet_secs, 300);
        assert_eq!(super::clamp_watch_quiet_secs(0), 15);
        assert_eq!(super::clamp_watch_quiet_secs(60), 60);
        assert_eq!(super::clamp_watch_quiet_secs(99999), 3600);
    }

    #[test]
    fn min_media_size_kb_defaults_to_one_and_clamps() {
        // 老配置没有字段时必须默认为 1KB；0 是用户主动关闭过滤，不能被默认值覆盖。
        let cfg: Config = serde_json::from_str(r#"{"scan_roots":[]}"#).unwrap();
        assert_eq!(cfg.min_media_size_kb, 1);
        let disabled: Config = serde_json::from_str(r#"{"min_media_size_kb":0}"#).unwrap();
        assert_eq!(disabled.min_media_size_kb, 0);
        assert_eq!(super::clamp_min_media_size_kb(0), 0);
        assert_eq!(super::clamp_min_media_size_kb(4), 4);
        assert_eq!(super::clamp_min_media_size_kb(99999), 1024);
    }

    #[test]
    fn offline_root_keeps_its_index_scope() {
        // 目录离线（移动盘没插）时仍然要认它是有效扫描范围，
        // 否则保存设置会把它在图库里的索引当成“已关闭扫描”清掉。
        let cfg: Config = serde_json::from_str(
            r#"{"scan_roots":["S:\\Offline"],"scan_root_options":[{"path":"S:\\Offline","photos":true,"archives":false}]}"#,
        )
        .unwrap();
        let option = cfg
            .scan_option_for_scope(std::path::Path::new(r"S:\Offline\DCIM\a.jpg"))
            .unwrap();
        assert!(option.photos);
    }

    #[test]
    fn legacy_daily_times_migrate_into_schedules() {
        let mut rule: AutoScanRule = serde_json::from_str(
            r#"{"interval_days":3,"daily_times":["03:00","03:00","bad"],"watch":false}"#,
        )
        .unwrap();
        rule.normalize();
        assert_eq!(rule.interval_days, 3);
        assert!(rule.daily_times.is_empty());
        assert_eq!(rule.schedules.len(), 1);
        assert_eq!(rule.schedules[0].kind, "daily");
        assert_eq!(rule.schedules[0].time, "03:00");
        assert!(rule.is_enabled());
    }

    #[test]
    fn schedules_are_validated_and_deduplicated() {
        let mut rule: AutoScanRule = serde_json::from_str(
            r#"{"schedules":[
                {"kind":"weekly","day":1,"time":"03:00"},
                {"kind":"weekly","day":9,"time":"03:00"},
                {"kind":"monthly","day":31,"time":"20:30"},
                {"kind":"weekly","day":1,"time":"03:00"}
            ]}"#,
        )
        .unwrap();
        rule.normalize();
        assert_eq!(rule.schedules.len(), 2);
        assert!(rule.schedules.iter().all(|s| s.kind != "weekly" || s.day <= 7));
    }

    #[test]
    fn invisible_characters_do_not_break_root_matching() {
        let cfg: Config = serde_json::from_str(
            r#"{"scan_roots":["S:\\新建文件夹\\p"],"scan_root_options":[{"path":"S:\\\u200b新建文件夹\\p","photos":false,"archives":true}]}"#,
        )
        .unwrap();
        let option = cfg.scan_options_for(std::path::Path::new(r"S:\新建文件夹\p"));
        assert!(!option.photos);
        assert!(option.archives);
    }
}
