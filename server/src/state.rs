use crate::config::{Config, APP_VERSION};
use crate::db::Db;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Debug, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    pub phase: String,
    pub total: usize,
    pub done: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub errors: usize,
    pub current: String,
    pub message: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub media_count: i64,
    pub archive_count: i64,
}

impl Default for ScanStatus {
    fn default() -> Self {
        Self {
            running: false,
            phase: "idle".into(),
            total: 0,
            done: 0,
            added: 0,
            updated: 0,
            removed: 0,
            errors: 0,
            current: String::new(),
            message: String::new(),
            started_at: None,
            finished_at: None,
            media_count: 0,
            archive_count: 0,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub base: Arc<PathBuf>,
    pub config: Arc<RwLock<Config>>,
    pub db: Arc<Db>,
    pub scan: Arc<Mutex<ScanStatus>>,
    pub thumb_locks: Arc<Mutex<HashSet<String>>>,
    pub archive_thumb_limit: Arc<tokio::sync::Semaphore>,
    pub ffmpeg: Arc<RwLock<Option<PathBuf>>>,
    pub started_at: String,
    pub version: &'static str,
    pub client_token: String,
}

impl AppState {
    pub fn new(base: PathBuf, cfg: Config) -> anyhow::Result<Self> {
        cfg.ensure_dirs(&base)?;
        let db = Db::open(&base.join("gallery.db"))?;
        db.ensure_secret()?;
        let ffmpeg = detect_ffmpeg(&cfg);
        let state = Self {
            base: Arc::new(base),
            config: Arc::new(RwLock::new(cfg)),
            db: Arc::new(db),
            scan: Arc::new(Mutex::new(ScanStatus::default())),
            thumb_locks: Arc::new(Mutex::new(HashSet::new())),
            archive_thumb_limit: Arc::new(tokio::sync::Semaphore::new(2)),
            ffmpeg: Arc::new(RwLock::new(ffmpeg)),
            started_at: crate::util::now_local_string(),
            version: APP_VERSION,
            client_token: format!(
                "{:016x}{:016x}",
                rand::random::<u64>(),
                rand::random::<u64>()
            ),
        };
        state.refresh_scan_counts();
        Ok(state)
    }

    pub fn config(&self) -> Config {
        self.config.read().unwrap().clone()
    }

    pub fn ffmpeg_path(&self) -> Option<PathBuf> {
        self.ffmpeg.read().unwrap().clone()
    }

    pub fn refresh_scan_counts(&self) {
        let (photos, videos, archives) = self.db.counts();
        if let Ok(mut s) = self.scan.lock() {
            s.media_count = photos + videos;
            s.archive_count = archives;
        }
    }

    pub fn set_scan_status(&self, f: impl FnOnce(&mut ScanStatus)) {
        if let Ok(mut s) = self.scan.lock() {
            f(&mut s);
        }
    }
}

pub fn detect_ffmpeg(cfg: &Config) -> Option<PathBuf> {
    if !cfg.ffmpeg_path.trim().is_empty() {
        let p = PathBuf::from(&cfg.ffmpeg_path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = find_in_path("ffmpeg.exe") {
        return Some(p);
    }
    let candidates = [
        r"C:\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("ffmpeg.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn ffmpeg_version(path: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("-version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(|s| s.trim().to_string())
}
