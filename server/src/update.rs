use crate::state::AppState;
use anyhow::{anyhow, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::Duration;

pub const TARGET_EXE_NAME: &str = "相屿.exe";
const RELEASE_API: &str = "https://api.github.com/repos/zero6363/webPhotoGallery/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/zero6363/webPhotoGallery/releases/latest";
const RELEASE_API_ENV: &str = "GALLERY_UPDATE_API";
const USER_AGENT: &str = "Xiangyu-Updater";
const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    pub release_name: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub notes: String,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
    pub download_url: Option<String>,
    pub can_self_update: bool,
    pub reason: Option<String>,
    pub busy_reason: Option<String>,
}

#[derive(Debug)]
pub struct ApplyResult {
    pub version: String,
    pub target: String,
}

#[derive(Debug)]
pub enum UpdateError {
    Busy(String),
    Unsupported(String),
    Failed(anyhow::Error),
}

impl UpdateError {
    fn failed(err: impl Into<anyhow::Error>) -> Self {
        Self::Failed(err.into())
    }
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Clone)]
struct ReleaseInfo {
    version: Version,
    version_text: String,
    name: String,
    url: String,
    published_at: Option<String>,
    notes: String,
    asset: Option<GhAsset>,
}

impl ReleaseInfo {
    fn to_check(&self, current: &str, busy_reason: Option<String>) -> UpdateCheck {
        let current_version = Version::parse(current).ok();
        let has_update = current_version
            .as_ref()
            .is_some_and(|value| self.version > *value);
        let target = target_exe();
        let mut reason = None;
        let mut can_self_update = false;
        if !cfg!(windows) {
            reason = Some("当前系统不支持自动覆盖程序".to_string());
        } else if let Err(err) = &target {
            reason = Some(err.to_string());
        } else if self.asset.is_none() {
            reason = Some("Release 中没有找到 Windows 可执行文件".to_string());
        } else {
            can_self_update = true;
        }
        UpdateCheck {
            current: current.to_string(),
            latest: self.version_text.clone(),
            has_update,
            release_name: self.name.clone(),
            release_url: if self.url.is_empty() {
                RELEASE_PAGE.to_string()
            } else {
                self.url.clone()
            },
            published_at: self.published_at.clone(),
            notes: self.notes.clone(),
            asset_name: self.asset.as_ref().map(|asset| asset.name.clone()),
            asset_size: self.asset.as_ref().map(|asset| asset.size),
            download_url: self
                .asset
                .as_ref()
                .map(|asset| asset.browser_download_url.clone()),
            can_self_update,
            reason,
            busy_reason,
        }
    }
}

pub async fn check(state: &AppState) -> Result<UpdateCheck> {
    let release = fetch_latest().await?;
    Ok(release.to_check(state.version, busy_reason(state)))
}

pub async fn apply(state: &AppState) -> std::result::Result<ApplyResult, UpdateError> {
    if let Some(reason) = busy_reason(state) {
        return Err(UpdateError::Busy(reason));
    }
    let target = target_exe().map_err(|err| UpdateError::Unsupported(err.to_string()))?;
    let release = fetch_latest().await.map_err(UpdateError::failed)?;
    let current = Version::parse(state.version)
        .map_err(|err| UpdateError::failed(anyhow!("当前版本号无效：{err}")))?;
    if release.version <= current {
        return Err(UpdateError::Unsupported("当前已经是最新版本".into()));
    }
    let asset = release
        .asset
        .clone()
        .ok_or_else(|| UpdateError::Unsupported("Release 中没有找到 Windows 可执行文件".into()))?;

    // 下载前再检查一次，避免检查更新后用户又启动了扫描或迁移任务。
    if let Some(reason) = busy_reason(state) {
        return Err(UpdateError::Busy(reason));
    }

    let client = http_client().map_err(UpdateError::failed)?;
    let response = client
        .get(&asset.browser_download_url)
        .send()
        .await
        .map_err(|err| UpdateError::failed(anyhow!("下载新版失败：{err}")))?
        .error_for_status()
        .map_err(|err| UpdateError::failed(anyhow!("下载新版失败：{err}")))?;
    if response.content_length().is_some_and(|len| len > MAX_DOWNLOAD_BYTES) {
        return Err(UpdateError::Unsupported("新版安装包异常过大，已中止下载".into()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|err| UpdateError::failed(anyhow!("读取新版安装包失败：{err}")))?;
    if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err(UpdateError::Unsupported("新版安装包异常过大，已中止下载".into()));
    }
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err(UpdateError::failed(anyhow!("下载内容不是 Windows 可执行文件")));
    }
    if asset.size > 0 && bytes.len() as u64 != asset.size {
        return Err(UpdateError::failed(anyhow!(
            "新版安装包大小不一致（期望 {}，实际 {}）",
            asset.size,
            bytes.len()
        )));
    }
    if let Some(digest) = asset.digest.as_deref() {
        if let Some(expected) = digest.strip_prefix("sha256:") {
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(UpdateError::failed(anyhow!("新版安装包 SHA-256 校验失败")));
            }
        }
    }

    let new_file = update_file_path(&target);
    if let Err(err) = std::fs::write(&new_file, &bytes) {
        return Err(UpdateError::failed(anyhow!(
            "写入更新文件失败（目标目录可能不可写）：{err}"
        )));
    }
    if let Some(reason) = busy_reason(state) {
        let _ = std::fs::remove_file(&new_file);
        return Err(UpdateError::Busy(reason));
    }
    let expected_sha256 = sha256_hex(&bytes);
    if let Err(err) = spawn_replacer(&target, &new_file, &expected_sha256) {
        let _ = std::fs::remove_file(&new_file);
        return Err(UpdateError::failed(anyhow!(
            "启动更新程序失败：{err}"
        )));
    }

    let version = release.version_text.clone();
    let target_text = target.display().to_string();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        std::process::exit(0);
    });
    Ok(ApplyResult {
        version,
        target: target_text,
    })
}

pub fn busy_reason(state: &AppState) -> Option<String> {
    if let Ok(scan) = state.scan.lock() {
        if scan.running || scan.queued > 0 || scan.phase == "queued" {
            return Some("正在扫描目录，请等扫描结束后再更新".into());
        }
    }
    if let Ok(migrate) = state.migrate.lock() {
        if migrate.running {
            return Some("正在导入旧数据，请等导入结束后再更新".into());
        }
    }
    if state.archive_cache_worker_running.load(Ordering::Acquire) {
        return Some("正在预解压压缩包，请等任务结束后再更新".into());
    }
    if state
        .archive_cache_queue
        .lock()
        .map(|queue| !queue.is_empty())
        .unwrap_or(false)
    {
        return Some("还有压缩包解压任务在排队，请等任务结束后再更新".into());
    }
    if state
        .archive_progress
        .lock()
        .map(|progress| {
            progress
                .values()
                .any(|item| item.running || item.queued)
        })
        .unwrap_or(false)
    {
        return Some("还有压缩包任务正在运行，请等任务结束后再更新".into());
    }
    None
}

async fn fetch_latest() -> Result<ReleaseInfo> {
    let client = http_client()?;
    let response = client
        .get(release_api())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .context("请求 GitHub Release 失败")?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "GitHub Release 返回 HTTP {}，请确认网络可访问 GitHub",
            response.status()
        ));
    }
    let release: GhRelease = response.json().await.context("解析 GitHub Release 失败")?;
    let version_text = normalize_version(&release.tag_name)?;
    let version = Version::parse(&version_text)
        .with_context(|| format!("无法解析 Release 版本号：{}", release.tag_name))?;
    let name = release
        .name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| release.tag_name.clone());
    let asset = pick_asset(&release.assets, &version_text);
    Ok(ReleaseInfo {
        version,
        version_text,
        name,
        url: release.html_url.unwrap_or_else(|| RELEASE_PAGE.to_string()),
        published_at: release.published_at,
        notes: release.body.unwrap_or_default(),
        asset,
    })
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .context("创建更新网络客户端失败")
}

fn release_api() -> String {
    std::env::var(RELEASE_API_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .unwrap_or_else(|| RELEASE_API.to_string())
}

fn normalize_version(tag: &str) -> Result<String> {
    let value = tag.trim().trim_start_matches(['v', 'V']);
    Version::parse(value)
        .map(|version| version.to_string())
        .with_context(|| format!("无法解析版本号：{tag}"))
}

fn pick_asset(assets: &[GhAsset], version: &str) -> Option<GhAsset> {
    let expected = format!("xiangyu-{version}.exe");
    assets
        .iter()
        .find(|asset| asset.name.eq_ignore_ascii_case(&expected))
        .or_else(|| {
            assets
                .iter()
                .find(|asset| asset.name.eq_ignore_ascii_case(TARGET_EXE_NAME))
        })
        .or_else(|| {
            assets.iter().find(|asset| {
                let name = asset.name.to_ascii_lowercase();
                name.ends_with(".exe") && !name.contains("debug")
            })
        })
        .cloned()
}

fn target_exe() -> Result<PathBuf> {
    let current = std::env::current_exe().context("无法定位当前运行程序")?;
    let name = current
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case(TARGET_EXE_NAME) {
        return Err(anyhow!(
            "仅正式版 {} 支持自动更新，当前文件名是 {}",
            TARGET_EXE_NAME,
            name
        ));
    }
    Ok(current)
}

fn update_file_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(TARGET_EXE_NAME);
    target.with_file_name(format!("{name}.new"))
}

fn backup_file_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(TARGET_EXE_NAME);
    target.with_file_name(format!("{name}.bak"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(windows)]
fn powershell_path() -> PathBuf {
    if let Ok(root) = std::env::var("SystemRoot") {
        let candidate = PathBuf::from(root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("powershell.exe")
}

#[cfg(windows)]
fn spawn_replacer(target: &Path, source: &Path, expected_sha256: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let workdir = target.parent().unwrap_or_else(|| Path::new("."));
    let backup = backup_file_path(target);
    let script = r#"
$ErrorActionPreference = 'Stop'
function Get-Sha256([string]$Path) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  try {
    $stream = [System.IO.File]::OpenRead($Path)
    try {
      $hash = $sha.ComputeHash($stream)
      return ([System.BitConverter]::ToString($hash) -replace '-', '').ToLowerInvariant()
    } finally {
      $stream.Dispose()
    }
  } finally {
    $sha.Dispose()
  }
}
$targetPid = [int]$env:GALLERY_UPDATE_PID
$target = $env:GALLERY_UPDATE_TARGET
$source = $env:GALLERY_UPDATE_SOURCE
$backup = $env:GALLERY_UPDATE_BACKUP
$workdir = $env:GALLERY_UPDATE_WORKDIR
$expectedHash = $env:GALLERY_UPDATE_SHA256
$replaced = $false
try {
  while (Get-Process -Id $targetPid -ErrorAction SilentlyContinue) {
    Start-Sleep -Milliseconds 200
  }
  Start-Sleep -Milliseconds 300
  if (-not (Test-Path -LiteralPath $target)) { throw '目标程序不存在' }
  if (-not (Test-Path -LiteralPath $source)) { throw '待更新文件不存在' }
  $sourceHash = Get-Sha256 $source
  if ($sourceHash -ne $expectedHash) { throw '待更新文件 SHA-256 校验失败' }
  if (Test-Path -LiteralPath $backup) {
    Remove-Item -LiteralPath $backup -Force -ErrorAction Stop
  }
  [System.IO.File]::Replace($source, $target, $backup, $true)
  $targetHash = Get-Sha256 $target
  if ($targetHash -ne $expectedHash) { throw '覆盖后 SHA-256 校验失败' }
  $replaced = $true
  Start-Process -FilePath $target -WorkingDirectory $workdir
} catch {
  $restored = $false
  if (-not $replaced -and (Test-Path -LiteralPath $backup)) {
    try {
      Copy-Item -LiteralPath $backup -Destination $target -Force
      $restored = $true
    } catch {
      $restored = $false
    }
  }
  if ($restored) {
    try {
      Start-Process -FilePath $target -WorkingDirectory $workdir
    } catch {}
  }
  $message = "更新失败：$($_.Exception.Message)`r`n源文件：$source`r`n目标：$target`r`n备份：$backup`r`n已恢复备份：$restored"
  Set-Content -LiteralPath (Join-Path $workdir 'update-error.log') -Value $message -Encoding utf8
} finally {
  Remove-Item -LiteralPath $source -Force -ErrorAction SilentlyContinue
}
"#;
    let mut command = Command::new(powershell_path());
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("GALLERY_UPDATE_PID", std::process::id().to_string())
        .env("GALLERY_UPDATE_SOURCE", source)
        .env("GALLERY_UPDATE_TARGET", target)
        .env("GALLERY_UPDATE_BACKUP", &backup)
        .env("GALLERY_UPDATE_SHA256", expected_sha256)
        .env("GALLERY_UPDATE_WORKDIR", workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command.spawn().context("无法启动 PowerShell 更新进程")?;
    Ok(())
}

#[cfg(not(windows))]
fn spawn_replacer(_target: &Path, _source: &Path, _expected_sha256: &str) -> Result<()> {
    Err(anyhow!("自动更新目前仅支持 Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_v_prefix() {
        let latest = Version::parse(&normalize_version("v1.2.3").unwrap()).unwrap();
        let current = Version::parse("1.2.2").unwrap();
        assert!(latest > current);
    }

    #[test]
    fn picks_the_release_exe_before_other_assets() {
        let assets = vec![
            GhAsset {
                name: "source.zip".into(),
                browser_download_url: "https://example.com/source.zip".into(),
                size: 1,
                digest: None,
            },
            GhAsset {
                name: "xiangyu-1.2.3.exe".into(),
                browser_download_url: "https://example.com/app.exe".into(),
                size: 2,
                digest: None,
            },
        ];
        assert_eq!(pick_asset(&assets, "1.2.3").unwrap().name, "xiangyu-1.2.3.exe");
    }

    #[test]
    fn backup_path_stays_next_to_the_target_exe() {
        let target = Path::new(r"D:\apps\相屿.exe");
        assert_eq!(
            backup_file_path(target),
            PathBuf::from(r"D:\apps\相屿.exe.bak")
        );
        assert_eq!(
            update_file_path(target),
            PathBuf::from(r"D:\apps\相屿.exe.new")
        );
    }

    #[test]
    fn busy_reason_covers_scan_migrate_and_archive_worker() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gallery-update-busy-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let state = AppState::new(base.clone(), crate::config::Config::default()).unwrap();
        assert!(busy_reason(&state).is_none());

        state.scan.lock().unwrap().running = true;
        assert!(busy_reason(&state).unwrap().contains("扫描"));
        state.scan.lock().unwrap().running = false;

        state.migrate.lock().unwrap().running = true;
        assert!(busy_reason(&state).unwrap().contains("旧数据"));
        state.migrate.lock().unwrap().running = false;

        state
            .archive_cache_worker_running
            .store(true, Ordering::Release);
        assert!(busy_reason(&state).unwrap().contains("预解压"));
        state
            .archive_cache_worker_running
            .store(false, Ordering::Release);

        assert!(busy_reason(&state).is_none());
        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }
}
