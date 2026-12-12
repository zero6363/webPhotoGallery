use crate::state::AppState;
use anyhow::{anyhow, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::io::SeekFrom;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub const TARGET_EXE_NAME: &str = "相屿.exe";
const RELEASE_API: &str = "https://api.github.com/repos/zero6363/webPhotoGallery/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/zero6363/webPhotoGallery/releases/latest";
const RELEASE_API_ENV: &str = "GALLERY_UPDATE_API";
const USER_AGENT: &str = "Xiangyu-Updater";
const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;
// 安装包下载不能沿用检查更新时的 20 秒总超时。GitHub Release 资产
// 走单独的 CDN，慢网络下 20 MB 的安装包很容易超过 20 秒，reqwest 会在
// 读取响应体时把它报成 “error decoding response body”。这里改为只限制
// 连接和两段数据之间的等待时间，允许整个下载持续数分钟。
const DOWNLOAD_ATTEMPTS: u32 = 8;
const DOWNLOAD_RETRY_BASE_DELAY: Duration = Duration::from_secs(2);
const DOWNLOAD_RETRY_MAX_DELAY: Duration = Duration::from_secs(20);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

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

#[derive(Debug, Clone, Serialize, Default)]
pub struct UpdateProgress {
    pub active: bool,
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub message: String,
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
    if state.update_running.swap(true, Ordering::AcqRel) {
        return Err(UpdateError::Busy("正在下载更新，请稍候".into()));
    }
    let _running = UpdateRunGuard(state.update_running.clone());

    set_progress(state, true, "preparing", 0, 0, "正在准备下载新版安装包…");
    let result = apply_inner(state).await;
    if let Err(err) = &result {
        let message = match err {
            UpdateError::Busy(message) => message.clone(),
            UpdateError::Unsupported(message) => message.clone(),
            UpdateError::Failed(err) => format!("{err:#}"),
        };
        set_progress(state, false, "error", 0, 0, &message);
    }
    result
}

async fn apply_inner(state: &AppState) -> std::result::Result<ApplyResult, UpdateError> {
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

    let client = download_client().map_err(UpdateError::failed)?;
    set_progress(
        state,
        true,
        "downloading",
        0,
        asset.size,
        "正在下载新版安装包…",
    );
    let expected_sha256 = match download_asset(&client, &asset, &target, &state.update_progress)
        .await
    {
        Ok(hash) => hash,
        Err(err) => {
            let _ = tokio::fs::remove_file(download_file_path(&target)).await;
            return Err(UpdateError::failed(err));
        }
    };

    if let Some(reason) = busy_reason(state) {
        let _ = tokio::fs::remove_file(download_file_path(&target)).await;
        return Err(UpdateError::Busy(reason));
    }

    set_progress(state, true, "installing", 0, 0, "正在准备替换旧版程序…");
    let new_file = update_file_path(&target);
    remove_if_exists(&new_file).await.map_err(UpdateError::failed)?;
    tokio::fs::rename(download_file_path(&target), &new_file)
        .await
        .map_err(|err| UpdateError::failed(anyhow!("写入更新文件失败：{err}")))?;
    if let Err(err) = install_update(&target, &new_file, &expected_sha256) {
        let _ = tokio::fs::remove_file(&new_file).await;
        return Err(UpdateError::failed(anyhow!("安装更新失败：{err}")));
    }

    let version = release.version_text.clone();
    let target_text = target.display().to_string();
    set_progress(
        state,
        true,
        "restarting",
        0,
        0,
        "新版已就绪，正在重启客户端…",
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        std::process::exit(0);
    });
    Ok(ApplyResult {
        version,
        target: target_text,
    })
}

struct UpdateRunGuard(Arc<AtomicBool>);

impl Drop for UpdateRunGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub fn progress(state: &AppState) -> UpdateProgress {
    state
        .update_progress
        .lock()
        .map(|progress| progress.clone())
        .unwrap_or_default()
}

fn set_progress(
    state: &AppState,
    active: bool,
    stage: &str,
    downloaded: u64,
    total: u64,
    message: &str,
) {
    store_progress(
        &state.update_progress,
        active,
        stage,
        downloaded,
        total,
        message,
    );
}

fn store_progress(
    progress: &Mutex<UpdateProgress>,
    active: bool,
    stage: &str,
    downloaded: u64,
    total: u64,
    message: &str,
) {
    if let Ok(mut current) = progress.lock() {
        *current = UpdateProgress {
            active,
            stage: stage.to_string(),
            downloaded,
            total,
            message: message.to_string(),
        };
    }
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

async fn download_asset(
    client: &reqwest::Client,
    asset: &GhAsset,
    target: &Path,
    progress: &Mutex<UpdateProgress>,
) -> Result<String> {
    let temp = download_file_path(target);
    remove_if_exists(&temp).await?;
    let mut downloaded = 0u64;
    let mut last_error = None;

    for attempt in 1..=DOWNLOAD_ATTEMPTS {
        match download_attempt(client, asset, &temp, &mut downloaded, progress).await {
            Ok(()) => {
                store_progress(
                    progress,
                    true,
                    "verifying",
                    downloaded,
                    asset.size,
                    "正在校验安装包…",
                );
                return verify_downloaded_asset(asset, &temp).await;
            }
            Err(err) => {
                if !is_retryable_download_error(&err) {
                    let _ = tokio::fs::remove_file(&temp).await;
                    return Err(err);
                }
                last_error = Some(err);
                if attempt < DOWNLOAD_ATTEMPTS {
                    let delay = download_retry_delay(attempt);
                    store_progress(
                        progress,
                        true,
                        "retrying",
                        downloaded,
                        asset.size,
                        &format!(
                            "下载超时或连接中断，{} 秒后重试（第 {}/{} 次）…",
                            delay.as_secs(),
                            attempt + 1,
                            DOWNLOAD_ATTEMPTS
                        ),
                    );
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    let _ = tokio::fs::remove_file(&temp).await;
    Err(last_error
        .map(|err| err.context(format!("下载失败，已重试 {} 次", DOWNLOAD_ATTEMPTS - 1)))
        .unwrap_or_else(|| anyhow!("下载新版安装包失败")))
}

fn download_retry_delay(failed_attempt: u32) -> Duration {
    let exponent = failed_attempt.saturating_sub(1).min(4);
    let seconds = DOWNLOAD_RETRY_BASE_DELAY
        .as_secs()
        .saturating_mul(1u64 << exponent)
        .min(DOWNLOAD_RETRY_MAX_DELAY.as_secs());
    Duration::from_secs(seconds.max(1))
}

fn is_retryable_download_error(err: &anyhow::Error) -> bool {
    if let Some(reqwest_err) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<reqwest::Error>())
    {
        if reqwest_err.is_timeout()
            || reqwest_err.is_connect()
            || reqwest_err.is_body()
            || reqwest_err.is_decode()
        {
            return true;
        }
        if reqwest_err.is_status() {
            return reqwest_err
                .status()
                .map(|status| {
                    status.is_server_error()
                        || status == reqwest::StatusCode::REQUEST_TIMEOUT
                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                })
                .unwrap_or(false);
        }
        if reqwest_err.is_request() {
            return true;
        }
    }

    let message = err.to_string();
    [
        "下载连接中断",
        "下载不完整",
        "下载到的安装包为空",
        "服务器拒绝了断点续传请求",
        "请求新版安装包失败",
        "下载新版安装包失败",
        "timed out",
        "timeout",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

async fn download_attempt(
    client: &reqwest::Client,
    asset: &GhAsset,
    temp: &Path,
    downloaded: &mut u64,
    progress: &Mutex<UpdateProgress>,
) -> Result<()> {
    let mut request = client
        .get(&asset.browser_download_url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    if *downloaded > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={}-", *downloaded));
    }
    let response = request.send().await.context("请求新版安装包失败")?;

    if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        if asset.size > 0 && *downloaded == asset.size {
            return Ok(());
        }
        *downloaded = 0;
        remove_if_exists(temp).await?;
        return Err(anyhow!("服务器拒绝了断点续传请求"));
    }
    let response = response
        .error_for_status()
        .context("下载新版安装包失败")?;

    let mut resume = *downloaded > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if resume {
        if let Some(start) = content_range_start(response.headers()) {
            if start != *downloaded {
                *downloaded = 0;
                resume = false;
            }
        } else {
            *downloaded = 0;
            resume = false;
        }
    } else {
        // 服务器不支持 Range 或返回了完整内容时，必须从头覆盖，不能把
        // 新响应追加到旧片段后面。
        *downloaded = 0;
    }

    if let Some(len) = response.content_length() {
        let expected = asset.size.saturating_sub(*downloaded);
        if len > MAX_DOWNLOAD_BYTES || (asset.size > 0 && len > expected) {
            return Err(anyhow!("新版安装包异常过大，已中止下载"));
        }
    }

    let mut file = if resume {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(temp)
            .await
            .with_context(|| format!("打开下载临时文件失败：{}", temp.display()))?;
        // 上次中断时可能已经写入了一部分数据但还没来得及更新计数；
        // 续传前按已确认的偏移截断，避免重复字节导致校验失败。
        file.set_len(*downloaded)
            .await
            .with_context(|| format!("截断下载临时文件失败：{}", temp.display()))?;
        file.seek(SeekFrom::Start(*downloaded))
            .await
            .with_context(|| format!("定位下载临时文件失败：{}", temp.display()))?;
        file
    } else {
        tokio::fs::File::create(temp)
            .await
            .with_context(|| format!("创建下载临时文件失败：{}", temp.display()))?
    };

    store_progress(
        progress,
        true,
        "downloading",
        *downloaded,
        asset.size,
        "正在下载新版安装包…",
    );
    let mut last_report = Instant::now();
    let mut response = response;
    loop {
        let chunk = match response.chunk().await {
            Ok(chunk) => chunk,
            Err(err) => {
                let _ = file.flush().await;
                return Err(anyhow::Error::new(err).context("下载连接中断"));
            }
        };
        let Some(chunk) = chunk else {
            break;
        };
        if *downloaded + chunk.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(anyhow!("新版安装包异常过大，已中止下载"));
        }
        file.write_all(&chunk)
            .await
            .context("写入下载临时文件失败")?;
        *downloaded += chunk.len() as u64;
        if last_report.elapsed() >= DOWNLOAD_PROGRESS_INTERVAL {
            store_progress(
                progress,
                true,
                "downloading",
                *downloaded,
                asset.size,
                "正在下载新版安装包…",
            );
            last_report = Instant::now();
        }
    }
    file.flush().await.context("刷新下载临时文件失败")?;
    store_progress(
        progress,
        true,
        "downloading",
        *downloaded,
        asset.size,
        "正在下载新版安装包…",
    );

    if asset.size > 0 && *downloaded != asset.size {
        return Err(anyhow!(
            "下载不完整（已下载 {} / {} 字节）",
            *downloaded,
            asset.size
        ));
    }
    if *downloaded == 0 {
        return Err(anyhow!("下载到的安装包为空"));
    }
    Ok(())
}

async fn verify_downloaded_asset(asset: &GhAsset, path: &Path) -> Result<String> {
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("读取下载文件信息失败：{}", path.display()))?;
    let len = meta.len();
    if asset.size > 0 && len != asset.size {
        return Err(anyhow!("新版安装包大小不一致（期望 {}，实际 {}）", asset.size, len));
    }
    let mut file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("打开下载文件失败：{}", path.display()))?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)
        .await
        .context("读取下载文件头失败")?;
    if &magic != b"MZ" {
        return Err(anyhow!("下载内容不是 Windows 可执行文件"));
    }
    drop(file);

    let actual = sha256_file(path).await?;
    if let Some(digest) = asset.digest.as_deref() {
        if let Some(expected) = digest.strip_prefix("sha256:") {
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(anyhow!("新版安装包 SHA-256 校验失败"));
            }
        }
    }
    Ok(actual)
}

async fn sha256_file(path: &Path) -> Result<String> {
    let mut file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("打开下载文件失败：{}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .context("读取下载文件失败")?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn content_range_start(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
    let (unit, range) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, _) = range.split_once('-')?;
    start.trim().parse().ok()
}

async fn remove_if_exists(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(anyhow!("删除旧文件失败（{}）：{err}", path.display())),
    }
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
    // Client 内部有连接池和 TLS 配置，构建一次即可复用；检查更新可能被
    // 连续点击，没必要每次都重新建连。
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .context("创建更新网络客户端失败")?;
    let _ = CLIENT.set(client.clone());
    Ok(client)
}

fn download_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        .http1_only()
        .build()
        .context("创建安装包下载客户端失败")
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

fn download_file_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(TARGET_EXE_NAME);
    target.with_file_name(format!("{name}.download"))
}

fn backup_file_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(TARGET_EXE_NAME);
    target.with_file_name(format!("{name}.bak"))
}

#[cfg(windows)]
fn install_update(target: &Path, source: &Path, expected_sha256: &str) -> Result<()> {
    let workdir = target.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let backup = backup_file_path(target);

    let source_hash = sha256_file_sync(source)?;
    if !source_hash.eq_ignore_ascii_case(expected_sha256) {
        return Err(anyhow!("待更新文件 SHA-256 校验失败"));
    }

    if backup.exists() {
        std::fs::remove_file(&backup).with_context(|| {
            format!("无法清理旧版备份：{}", backup.display())
        })?;
    }

    // Windows 允许重命名正在运行的可执行文件。先让出原路径，再把已经
    // 校验过的新文件放到目标位置，整个过程不依赖 cmd.exe 或 PowerShell。
    std::fs::rename(target, &backup)
        .with_context(|| format!("无法备份旧版程序：{}", target.display()))?;

    if let Err(err) = std::fs::rename(source, target) {
        let _ = std::fs::rename(&backup, target);
        return Err(anyhow!("写入新版程序失败：{err}"));
    }

    let installed_hash = match sha256_file_sync(target) {
        Ok(hash) => hash,
        Err(err) => {
            restore_update(target, &backup);
            return Err(err.context("覆盖后读取新版程序失败"));
        }
    };
    if !installed_hash.eq_ignore_ascii_case(expected_sha256) {
        restore_update(target, &backup);
        return Err(anyhow!("覆盖后 SHA-256 校验失败"));
    }

    // 新版进程会先等待旧进程退出，再初始化 Tauri 的单实例检查，
    // 避免旧进程尚未退出时新进程被单实例逻辑直接结束。
    let spawned = Command::new(target)
        .arg("--wait-pid")
        .arg(std::process::id().to_string())
        .current_dir(&workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if let Err(err) = spawned {
        restore_update(target, &backup);
        return Err(anyhow!("启动新版程序失败：{err}"));
    }

    Ok(())
}

#[cfg(windows)]
fn restore_update(target: &Path, backup: &Path) {
    let _ = std::fs::remove_file(target);
    let _ = std::fs::rename(backup, target);
}

#[cfg(windows)]
fn sha256_file_sync(path: &Path) -> Result<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)
        .with_context(|| format!("打开文件失败：{}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("读取文件失败：{}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(not(windows))]
fn install_update(_target: &Path, _source: &Path, _expected_sha256: &str) -> Result<()> {
    Err(anyhow!("自动更新目前仅支持 Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sha256_bytes(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn mock_exe(len: usize) -> Vec<u8> {
        let mut data = vec![0u8; len];
        data[0] = b'M';
        data[1] = b'Z';
        for (index, byte) in data.iter_mut().enumerate().skip(2) {
            *byte = (index % 251) as u8;
        }
        data
    }

    async fn spawn_asset_server(
        data: Vec<u8>,
        honor_range: bool,
        truncate_first: usize,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut first = true;
            for _ in 0..6 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let read = match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let requested_start = text
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if !name.eq_ignore_ascii_case("range") {
                            return None;
                        }
                        value
                            .trim()
                            .strip_prefix("bytes=")?
                            .split('-')
                            .next()?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                let start = if honor_range {
                    requested_start.min(data.len().saturating_sub(1))
                } else {
                    0
                };
                let body = &data[start..];
                let partial = start > 0;
                let mut head = if partial {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\n",
                        body.len(),
                        start,
                        data.len() - 1,
                        data.len()
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n",
                        data.len()
                    )
                };
                head.push_str("Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n");
                socket.write_all(head.as_bytes()).await.ok();

                if first && truncate_first > 0 && !partial {
                    let cut = truncate_first.min(body.len());
                    socket.write_all(&body[..cut]).await.ok();
                    let _ = socket.shutdown().await;
                    first = false;
                    continue;
                }
                socket.write_all(body).await.ok();
                let _ = socket.shutdown().await;
                first = false;
            }
        });
        (format!("http://{addr}/xiangyu.exe"), handle)
    }

    async fn run_mock_download(honor_range: bool) {
        let data = mock_exe(2 * 1024 * 1024 + 333);
        let digest = sha256_bytes(&data);
        let total = data.len() as u64;
        let (url, server) = spawn_asset_server(data.clone(), honor_range, 700 * 1024).await;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "xiangyu-update-download-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join(TARGET_EXE_NAME);
        let asset = GhAsset {
            name: "xiangyu-test.exe".into(),
            browser_download_url: url,
            size: total,
            digest: Some(format!("sha256:{digest}")),
        };
        let progress = Mutex::new(UpdateProgress::default());
        let client = download_client().unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(20),
            download_asset(&client, &asset, &target, &progress),
        )
        .await
        .expect("mock download timed out")
        .expect("mock download failed");

        assert_eq!(result, digest);
        assert_eq!(
            tokio::fs::read(download_file_path(&target)).await.unwrap(),
            data
        );
        let snapshot = progress.lock().unwrap().clone();
        assert_eq!(snapshot.downloaded, total);
        assert_eq!(snapshot.total, total);

        server.abort();
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn version_comparison_handles_v_prefix() {
        let latest = Version::parse(&normalize_version("v1.2.3").unwrap()).unwrap();
        let current = Version::parse("1.2.2").unwrap();
        assert!(latest > current);
    }

    #[test]
    fn download_retry_delay_grows_and_caps() {
        assert_eq!(download_retry_delay(1), Duration::from_secs(2));
        assert_eq!(download_retry_delay(2), Duration::from_secs(4));
        assert_eq!(download_retry_delay(3), Duration::from_secs(8));
        assert_eq!(download_retry_delay(4), Duration::from_secs(16));
        assert_eq!(download_retry_delay(5), Duration::from_secs(20));
        assert_eq!(download_retry_delay(8), Duration::from_secs(20));
    }

    #[test]
    fn only_network_and_incomplete_downloads_are_retryable() {
        assert!(is_retryable_download_error(&anyhow!("下载连接中断")));
        assert!(is_retryable_download_error(&anyhow!("下载不完整（已下载 1 / 2 字节）")));
        assert!(!is_retryable_download_error(&anyhow!("新版安装包异常过大，已中止下载")));
        assert!(!is_retryable_download_error(&anyhow!("写入下载临时文件失败")));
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
        assert_eq!(
            download_file_path(target),
            PathBuf::from(r"D:\apps\相屿.exe.download")
        );
    }

    #[tokio::test]
    async fn download_resumes_after_interrupted_response() {
        run_mock_download(true).await;
    }

    #[tokio::test]
    async fn download_restarts_when_server_ignores_range() {
        run_mock_download(false).await;
    }

    #[test]
    fn content_range_parser_reads_start_offset() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_RANGE,
            "bytes 1048576-22496767/22496768".parse().unwrap(),
        );
        assert_eq!(content_range_start(&headers), Some(1_048_576));
    }

    #[tokio::test]
    #[ignore = "访问 GitHub 的真实网络测试"]
    async fn real_release_asset_supports_range() {
        let client = download_client().unwrap();
        let response = client
            .get("https://github.com/zero6363/webPhotoGallery/releases/download/v1.0.3/xiangyu-1.0.3.exe")
            .header(reqwest::header::RANGE, "bytes=0-65535")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        let bytes = response.bytes().await.unwrap();
        assert!(bytes.len() >= 2);
        assert_eq!(&bytes[..2], b"MZ");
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
