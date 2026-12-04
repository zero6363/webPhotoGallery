use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub scan_roots: Vec<String>,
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
    pub page_size: u32,
    pub ffmpeg_path: String,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub start_minimized: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: 55000,
            password: String::new(),
            scan_roots: Vec::new(),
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
            page_size: 60,
            ffmpeg_path: String::new(),
            autostart: false,
            close_to_tray: true,
            start_minimized: false,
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
