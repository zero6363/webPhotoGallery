use crate::archive_cache;
use crate::auth;
use crate::config::ScanRootOption;
use crate::db::MediaItem;
use crate::db::MediaFull;
use crate::db::{ArchiveEntryRow, ArchiveFull, DbStats};
use crate::migrate;
use crate::scan;
use crate::state::{detect_ffmpeg, ffmpeg_cached_version, AppState};
use crate::thumbs;
use crate::util;
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::params_from_iter;
use rusqlite::OptionalExtension;
use rusqlite::types::Value as SqlValue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tower::ServiceExt;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"error": self.message, "message": self.message})),
        )
            .into_response()
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(value: rusqlite::Error) -> Self {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, value.to_string())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, value.to_string())
    }
}

impl From<std::io::Error> for ApiError {
    fn from(value: std::io::Error) -> Self {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, value.to_string())
    }
}

type ApiResult<T> = Result<T, ApiError>;

/// 把同步的 DB/FS 操作从 tokio 的 async worker 挪到 blocking 池。
/// 低配机器上这些调用会在写锁或读池上等待，直接放在 async handler 里
/// 会把整个 runtime 的少数几个 worker 卡住，连静态资源请求都排队。
async fn run_db_blocking<T, F>(state: AppState, f: F) -> ApiResult<T>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> ApiResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(move || f(&state))
        .await
        .map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("数据库任务失败：{}", err),
            )
        })?
}

#[derive(Debug, Deserialize, Default)]
struct TreeQuery {
    library: Option<String>,
    view: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct PhotosQuery {
    source: Option<String>,
    view: Option<String>,
    mode: Option<String>,
    folder: Option<String>,
    tree: Option<i32>,
    search: Option<String>,
    ym: Option<String>,
    date: Option<String>,
    from: Option<String>,
    to: Option<String>,
    exclude: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    /// 时间线继续下拉时使用 keyset 游标，避免深 offset 扫描前面所有行。
    cursor_mtime: Option<i64>,
    /// 网格/收藏等列表的通用 keyset 游标值（按当前排序字段）。
    cursor_value: Option<String>,
    cursor_id: Option<i64>,
    /// 1=返回精确 total；0=不 count，total 返回 -1。翻页时只需要 has_more。
    count: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct SummaryQuery {
    folder: Option<String>,
    tree: Option<i32>,
}

#[derive(Debug, Deserialize, Default)]
struct ArchiveQuery {
    folder: Option<String>,
    tree: Option<i32>,
    search: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    /// 压缩包列表触底追加时的 keyset 游标（按当前排序字段）。
    cursor_value: Option<String>,
    cursor_id: Option<i64>,
    /// 0=不重复统计总数，翻页时只返回当前页和 has_more。
    count: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct ArchiveDetailQuery {
    sort: Option<String>,
    dir: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ArchiveEntriesQuery {
    search: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    /// 首页需要总数，后续翻页传 0 可跳过 COUNT(*)，由前端保留首页 total。
    count: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct TimelineQuery {
    view: Option<String>,
    folder: Option<String>,
    tree: Option<i32>,
    search: Option<String>,
    hour: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ProgressPayload {
    index: i64,
}

#[derive(Debug, Deserialize)]
struct LoginPayload {
    password: String,
}

#[derive(Debug, Deserialize, Default)]
struct FileQuery {
    dl: Option<i32>,
    /// 源文件版本；有值时说明 URL 已版本化，可安全长缓存。
    v: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ThumbQuery {
    /// 网格图请求宽度；缺省使用配置里的 thumb_size。
    w: Option<u32>,
}

#[derive(Debug, Deserialize, Default)]
struct FsListQuery {
    path: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct FfmpegPayload {
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FavoritePayload {
    favorite: bool,
}

#[derive(Debug, Deserialize)]
struct MoveArchivePayload {
    /// 目标目录（扫描根下已存在的文件夹）
    path: String,
}

#[derive(Debug, Deserialize)]
struct MigratePreviewPayload {
    source: String,
    thumb_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MigrateStartPayload {
    source: String,
    thumb_dir: Option<String>,
    target: Option<String>,
    #[serde(alias = "copy_thumbnails")]
    move_thumbnails: Option<bool>,
    keep_missing: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct TreeNode {
    name: String,
    path: String,
    count: i64,
    direct_count: i64,
    children: Vec<TreeNode>,
}

struct NodeAgg {
    name: String,
    count: i64,
    direct_count: i64,
    children: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct SettingsView {
    host: String,
    port: u16,
    scan_roots: Vec<String>,
    scan_root_options: Vec<ScanRootOption>,
    scan_photos: bool,
    scan_archives: bool,
    page_size: u32,
    sort_key: String,
    sort_dir: String,
    gallery_image_mode: String,
    image_layout: String,
    grid_gap: u32,
    grid_radius: u32,
    slideshow_interval_ms: u32,
    slideshow_animation: String,
    thumb_size: u32,
    preview_size: u32,
    thumb_quality: u8,
    detail_show_original: bool,
    scan_threads: u32,
    thumb_cache_dir: String,
    zip_cache_dir: String,
    trash_dir: String,
    favorite_dir: String,
    ffmpeg_path: String,
    ffmpeg_version: Option<String>,
    has_ffmpeg: bool,
    password_required: bool,
    autostart: bool,
    close_to_tray: bool,
    start_minimized: bool,
    update_check: String,
    show_file_name: bool,
    show_file_size: bool,
    show_dimensions: bool,
    show_taken_at: bool,
    show_folder: bool,
    lightbox_show_file_name: bool,
    lightbox_show_file_size: bool,
    lightbox_show_dimensions: bool,
    lightbox_show_taken_at: bool,
    lightbox_show_created_at: bool,
    lightbox_show_folder: bool,
    scan_time_policy: crate::config::ScanTimePolicy,
    scan_disk_threshold: u32,
    watch_quiet_secs: u32,
    min_media_size_kb: u32,
    version: &'static str,
}

#[derive(Debug, Deserialize, Default)]
struct SettingsUpdate {
    host: Option<String>,
    port: Option<u16>,
    password: Option<String>,
    scan_roots: Option<Vec<String>>,
    scan_root_options: Option<Vec<ScanRootOption>>,
    scan_photos: Option<bool>,
    scan_archives: Option<bool>,
    page_size: Option<u32>,
    sort_key: Option<String>,
    sort_dir: Option<String>,
    gallery_image_mode: Option<String>,
    image_layout: Option<String>,
    grid_gap: Option<u32>,
    grid_radius: Option<u32>,
    slideshow_interval_ms: Option<u32>,
    slideshow_animation: Option<String>,
    thumb_size: Option<u32>,
    preview_size: Option<u32>,
    thumb_quality: Option<u8>,
    detail_show_original: Option<bool>,
    scan_threads: Option<u32>,
    thumb_cache_dir: Option<String>,
    zip_cache_dir: Option<String>,
    trash_dir: Option<String>,
    favorite_dir: Option<String>,
    ffmpeg_path: Option<String>,
    autostart: Option<bool>,
    close_to_tray: Option<bool>,
    start_minimized: Option<bool>,
    update_check: Option<String>,
    show_file_name: Option<bool>,
    show_file_size: Option<bool>,
    show_dimensions: Option<bool>,
    show_taken_at: Option<bool>,
    show_folder: Option<bool>,
    lightbox_show_file_name: Option<bool>,
    lightbox_show_file_size: Option<bool>,
    lightbox_show_dimensions: Option<bool>,
    lightbox_show_taken_at: Option<bool>,
    lightbox_show_created_at: Option<bool>,
    lightbox_show_folder: Option<bool>,
    /// 全局自动扫描时段策略。
    scan_time_policy: Option<crate::config::ScanTimePolicy>,
    /// 磁盘繁忙阈值（百分比）。
    scan_disk_threshold: Option<u32>,
    /// 文件变化监听的静默时长（秒）。
    watch_quiet_secs: Option<u32>,
    /// 扫描时跳过小于该体积的媒体文件（KB），0 关闭。
    min_media_size_kb: Option<u32>,
}

#[derive(rust_embed::RustEmbed)]
#[folder = "../web/.output/public"]
struct EmbeddedAssets;

pub fn router(state: AppState) -> Router {
    let public = Router::new()
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout));

    let protected = Router::new()
        .route("/api/summary", get(summary))
        .route("/api/libraries/summary", get(summary))
        .route("/api/config", get(public_config))
        .route("/api/tree", get(tree))
        .route("/api/photos", get(photos))
        .route("/api/timeline", get(timeline_buckets))
        .route("/api/months", get(months))
        .route("/api/groups", get(groups))
        .route("/api/recent", get(recent))
        .route("/api/archives", get(archives))
        .route("/api/archives/{id}", get(archive_detail))
        .route("/api/archives/{id}/entries", get(archive_entries_page))
        .route("/api/archives/{id}/listing", get(archive_listing))
        .route("/api/archives/{id}/cache/status", get(archive_cache_status))
        .route("/api/archives/{id}/cover", get(archive_cover))
        .route(
            "/api/archives/{id}/entries/{idx}/thumb",
            get(archive_entry_thumb),
        )
        .route(
            "/api/archives/{id}/entries/{idx}/file",
            get(archive_entry_file),
        )
        .route(
            "/api/archives/{id}/entries/{idx}/favorite",
            post(set_archive_entry_favorite),
        )
        .route(
            "/api/archives/{id}/progress",
            post(set_archive_progress),
        )
        .route("/api/archives/{id}/move", post(move_archive_item))
        .route("/api/archives/{id}/delete", post(delete_archive_item))
        .route(
            "/api/archives/{id}/cache/drop",
            post(archive_cache_drop),
        )
        .route(
            "/api/archives/{id}/reindex",
            post(archive_reindex),
        )
        .route("/api/cache/archives/clear", post(archive_cache_clear))
        .route("/api/cache/images/clear", post(cache_image_clear))
        .route("/api/cache/orphans/clear", post(cache_orphan_clear))
        .route("/api/server", get(server_info))
        .route("/api/media/{id}/thumb", get(media_thumb))
        .route("/api/media/{id}/preview", get(media_preview))
        .route("/api/media/{id}/file", get(media_file))
        .route("/api/media/{id}/live-video", get(media_live_video))
        .route("/api/media/{id}/favorite", post(set_media_favorite))
        .route("/api/media/{id}/delete", post(delete_media_item))
        .route("/api/media/batch", post(batch_media))
        .route("/api/scan", post(scan_start))
        .route("/api/scan/status", get(scan_status))
        .route("/api/scan/summary", get(scan_summary))
        .route("/api/scan/cancel", post(scan_cancel))
        .route("/api/scan/cancel-all", post(scan_cancel_all))
        .route("/api/scan/queue/clear", post(scan_queue_clear))
        .route("/api/scan/queue/{id}", axum::routing::delete(scan_queue_remove))
        .route("/api/auto-scan/state", get(auto_scan_state))
        .route("/api/migrate/preview", post(migrate_preview))
        .route("/api/migrate/start", post(migrate_start))
        .route("/api/migrate/status", get(migrate_status))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/update/check", get(update_check))
        .route("/api/update/progress", get(update_progress_status))
        .route("/api/update/apply", post(update_apply))
        .route("/api/fs/list", get(fs_list))
        .route("/api/ffmpeg/test", post(ffmpeg_test))
        .route("/api/cache", get(cache_info))
        .route("/api/cache/measure", post(cache_measure))
        .route("/api/cache/clear", post(cache_clear))
        .route("/api/db/optimize", post(db_optimize))
        .route("/api/db/normalize-paths", post(db_normalize_paths))
        .route("/api/app/open-browser", post(open_browser))
        .route("/api/app/restart", post(restart_client))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ));

    let app = Router::new().merge(public).merge(protected).with_state(state.clone());
    let app = match pick_static_dir(state.base.as_ref()) {
        Some(dir) => {
            let index = dir.join("index.html");
            let service = ServeDir::new(dir).fallback(tower::service_fn(move |req: Request| {
                let index = index.clone();
                async move { spa_fallback(index, req).await }
            }));
            app.fallback_service(service)
        }
        None => app.fallback(embedded_static),
    };
    // 列表/时间线/设置等 JSON 在局域网和移动端会明显受益；图片本身
    // 已是压缩格式，CompressionLayer 的默认谓词不会重复压缩。
    app.layer(CompressionLayer::new())
}

fn is_spa_route(path: &str) -> bool {
    let api_path = path == "/api" || path.starts_with("/api/");
    !api_path && Path::new(path).extension().is_none()
}

async fn spa_fallback(index: PathBuf, req: Request) -> Result<Response, Infallible> {
    if !is_spa_route(req.uri().path()) {
        return Ok((StatusCode::NOT_FOUND, "Not Found").into_response());
    }
    match tokio::fs::read(&index).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            Ok(response)
        }
        Err(_) => Ok((
            StatusCode::NOT_FOUND,
            "前端资源未找到，请重新构建 web/ 后再编译服务端。",
        )
            .into_response()),
    }
}

async fn embedded_static(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    if raw == "api" || raw.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !raw.is_empty()
        && Path::new(raw).extension().is_some()
        && EmbeddedAssets::get(raw).is_none()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut candidates: Vec<String> = Vec::new();
    if raw.is_empty() {
        candidates.push("index.html".into());
    } else {
        candidates.push(raw.to_string());
        if raw.ends_with('/') {
            candidates.push(format!("{}index.html", raw));
        } else {
            candidates.push(format!("{}/index.html", raw));
        }
        candidates.push("200.html".into());
        candidates.push("index.html".into());
    }

    for candidate in candidates {
        if let Some(file) = EmbeddedAssets::get(&candidate) {
            let mime = mime_guess::from_path(&candidate)
                .first_or_octet_stream()
                .to_string();
            // rust-embed 对内嵌资源返回 Cow::Borrowed；直接转成静态 Bytes，
            // 避免每个请求都把整块 JS/CSS 复制到堆上。
            let body = match file.data {
                std::borrow::Cow::Borrowed(bytes) => Body::from(Bytes::from_static(bytes)),
                std::borrow::Cow::Owned(bytes) => Body::from(bytes),
            };
            let mut response = Response::new(body);
            if let Ok(value) = HeaderValue::from_str(&mime) {
                response.headers_mut().insert(header::CONTENT_TYPE, value);
            }
            let cache = if candidate.starts_with("_nuxt/") {
                "public, max-age=31536000, immutable"
            } else if candidate.ends_with(".html") {
                "no-cache"
            } else {
                "public, max-age=3600"
            };
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            return response;
        }
    }

    (
        StatusCode::NOT_FOUND,
        "前端资源未找到，请重新构建 web/ 后再编译服务端。",
    )
        .into_response()
}

fn pick_static_dir(base: &Path) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = vec![base.to_path_buf()];
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            if let Some(parent) = dir.parent() {
                roots.push(parent.to_path_buf());
            }
        }
    }
    if let Some(project) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        roots.push(project.to_path_buf());
    }
    for root in roots {
        for rel in ["web/.output/public", "web/dist", "web"] {
            let dir = root.join(rel);
            if dir.join("index.html").is_file() {
                return Some(dir);
            }
        }
    }
    None
}

async fn require_auth(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let cfg = state.config();
    let cookie_authed = auth::is_authed(&state.db, &cfg.password, req.headers());
    let client_authed = auth::is_client_request(req.headers(), &state.client_token);
    if cookie_authed || client_authed {
        let response = next.run(req).await;
        if cookie_authed {
            return with_refreshed_cookie(response, &state, &cfg.password);
        }
        return response;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized", "message": "请先登录"})),
    )
        .into_response()
}

fn with_refreshed_cookie(mut response: Response, state: &AppState, password: &str) -> Response {
    if password.is_empty() {
        return response;
    }
    let key = auth::auth_key(&state.db, password);
    if let Ok(value) = HeaderValue::from_str(&auth::set_cookie_header(&key)) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn auth_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let cfg = state.config();
    let required = !cfg.password.is_empty();
    let cookie_authed = auth::is_authed(&state.db, &cfg.password, &headers);
    let client_authed = auth::is_client_request(&headers, &state.client_token);
    let authed = !required || cookie_authed || client_authed;
    let response = Json(json!({
        "required": required,
        "authed": authed,
        "version": state.version,
    }))
    .into_response();
    if cookie_authed {
        with_refreshed_cookie(response, &state, &cfg.password)
    } else {
        response
    }
}

async fn login(State(state): State<AppState>, Json(payload): Json<LoginPayload>) -> Response {
    let cfg = state.config();
    if cfg.password.is_empty() {
        return Json(json!({"ok": true})).into_response();
    }
    if !util::constant_time_eq(&cfg.password, &payload.password) {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "bad_password", "message": "密码不正确"})),
        )
            .into_response();
    }
    let key = auth::auth_key(&state.db, &cfg.password);
    let cookie = auth::set_cookie_header(&key);
    let mut response = Json(json!({"ok": true})).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn logout() -> Response {
    let mut response = Json(json!({"ok": true})).into_response();
    if let Ok(value) = HeaderValue::from_str(&auth::clear_cookie_header()) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn summary(
    State(state): State<AppState>,
    Query(q): Query<SummaryQuery>,
) -> ApiResult<Json<JsonValue>> {
    // 计数缓存未命中时会扫 media 索引；低配机上不能让它占用 async worker。
    let data = tokio::task::spawn_blocking(move || summary_blocking(&state, &q))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    Ok(Json(data))
}

fn summary_blocking(state: &AppState, q: &SummaryQuery) -> JsonValue {
    let counts = state.library_counts(std::time::Duration::from_secs(2));
    let (photos, videos, archives) = (counts.photos, counts.videos, counts.archives);
    let live = counts.live;
    let folder_counts = q
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|folder| {
            let folder = normalize_folder_path(folder);
            let conn = state.db.read();
            let tree = q.tree.unwrap_or(1) == 1;
            let (filter, filter_params) = if tree {
                folder_tree_filter(&folder)
            } else {
                ("folder = ?1".to_string(), vec![SqlValue::Text(folder)])
            };
            let sql = format!(
                "SELECT
                    SUM(CASE WHEN kind='image' AND is_live=0 THEN 1 ELSE 0 END),
                    SUM(CASE WHEN kind='video' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN is_live=1 THEN 1 ELSE 0 END),
                    COUNT(*)
                 FROM media
                 WHERE source='library' AND missing=0 AND {filter}"
            );
            let mut stmt = conn.prepare(&sql).ok()?;
            let row = stmt
                .query_row(params_from_iter(filter_params), |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        row.get::<_, i64>(3)?,
                    ))
                })
                .ok()?;
            Some(json!({
                "photos": row.0,
                "videos": row.1,
                "live": row.2,
                "total": row.3
            }))
        });
    let favorites = counts.favorites;
    let status = scan::status(state);
    json!({
        "photos": photos,
        "videos": videos,
        "live": live,
        "archives": archives,
        "favorites": favorites,
        "total": photos + videos,
        "folder_counts": folder_counts,
        "scanning": status.running,
        "last_scan_at": state.db.last_scan_at(),
        "version": state.version,
    })
}

async fn public_config(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.config();
    let ffmpeg = state.ffmpeg_path();
    Json(json!({
        "page_size": cfg.page_size,
        "sort_key": cfg.sort_key,
        "sort_dir": cfg.sort_dir,
        "gallery_image_mode": cfg.gallery_image_mode,
        "image_layout": cfg.image_layout,
        "grid_gap": cfg.grid_gap,
        "grid_radius": cfg.grid_radius,
        "slideshow_interval_ms": cfg.slideshow_interval_ms,
        "slideshow_animation": cfg.slideshow_animation,
        "thumb_size": cfg.thumb_size,
        "preview_size": cfg.preview_size,
        "thumb_quality": cfg.thumb_quality,
        "thumb_render_version": thumbs::render_spec(&cfg),
        "detail_show_original": cfg.detail_show_original,
        "has_ffmpeg": ffmpeg.is_some(),
        "ffmpeg_path": ffmpeg.as_ref().map(|p| util::path_string(p)).unwrap_or_default(),
        // 是否启用访问密码：只从配置读取，客户端不需要额外探测认证接口。
        "password_enabled": !cfg.password.is_empty(),
        "show_file_name": cfg.show_file_name,
        "show_file_size": cfg.show_file_size,
        "show_dimensions": cfg.show_dimensions,
        "show_taken_at": cfg.show_taken_at,
        "show_folder": cfg.show_folder,
        "lightbox_show_file_name": cfg.lightbox_show_file_name,
        "lightbox_show_file_size": cfg.lightbox_show_file_size,
        "lightbox_show_dimensions": cfg.lightbox_show_dimensions,
        "lightbox_show_taken_at": cfg.lightbox_show_taken_at,
        "lightbox_show_created_at": cfg.lightbox_show_created_at,
        "lightbox_show_folder": cfg.lightbox_show_folder,
        "version": state.version,
    }))
}

/// 时间线、年月筛选和日期筛选统一使用文件修改时间。
/// 拍摄时间（EXIF）已下线，时间维度只剩创建时间与修改时间。
fn timeline_timestamp_expr() -> &'static str {
    "replace(datetime(mtime, 'unixepoch', 'localtime'), ' ', 'T')"
}

fn local_unix(naive: NaiveDateTime) -> Option<i64> {
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.timestamp())
}

/// 解析前端传来的本地时间字符串，并转成 Unix 秒。
/// 这样时间过滤可以直接比较 mtime，命中 (source, missing, mtime, id) 索引，
/// 不再对每一行做 datetime(...) 后再比较字符串。
fn parse_local_unix(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S") {
        return local_unix(naive);
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        return local_unix(naive);
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .and_then(local_unix)
}

fn local_day_bounds(date: NaiveDate) -> Option<(i64, i64)> {
    let start = date.and_hms_opt(0, 0, 0)?;
    let end = date.succ_opt()?.and_hms_opt(0, 0, 0)?;
    Some((local_unix(start)?, local_unix(end)?))
}

fn local_month_bounds(raw: &str) -> Option<(i64, i64)> {
    let (year, month) = raw.trim().split_once('-')?;
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let start = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let start = start.and_hms_opt(0, 0, 0)?;
    let end = next.and_hms_opt(0, 0, 0)?;
    Some((local_unix(start)?, local_unix(end)?))
}

fn normalize_folder_path(raw: &str) -> String {
    let mut folder = raw.trim().to_string();
    while let Some(last) = folder.chars().last() {
        if last != '\\' && last != '/' {
            break;
        }
        // 保留盘符根目录（D:\）和 Unix 根目录（/），其余尾部斜杠去掉。
        let drive_root = folder.len() == 3
            && folder.as_bytes().get(1) == Some(&b':')
            && folder.as_bytes().get(2) == Some(&(last as u8));
        if drive_root || folder.len() <= 1 {
            break;
        }
        folder.pop();
    }
    folder
}

/// 目录树筛选既包含目录本身，也包含其所有子目录。
/// 单独写 `(folder = ? OR folder LIKE ?)` 会让 SQLite 放弃 folder 索引范围，
/// 退化成扫描整个 source 后逐行过滤；这里先用可由索引下推的前缀范围
/// 缩小候选，再用等值/LIKE 做残差过滤，保证不会误收 `Photos2` 这类兄弟目录。
fn folder_tree_filter(folder: &str) -> (String, Vec<SqlValue>) {
    let sep = if folder.contains('\\') { '\\' } else { '/' };
    let prefix = if folder.ends_with(sep) {
        folder.to_string()
    } else {
        format!("{folder}{sep}")
    };
    let upper = format!("{prefix}\u{10ffff}");
    let like = format!("{}%", util::escape_like(&prefix));
    (
        "(folder >= ? AND folder < ? AND (folder = ? OR folder LIKE ? ESCAPE '\\'))".into(),
        vec![
            SqlValue::Text(folder.to_string()),
            SqlValue::Text(upper),
            SqlValue::Text(folder.to_string()),
            SqlValue::Text(like),
        ],
    )
}

fn photo_where(q: &PhotosQuery) -> (String, Vec<SqlValue>) {
    let mut clauses = vec!["missing = 0".to_string()];
    let mut params: Vec<SqlValue> = Vec::new();
    let timeline_ts = timeline_timestamp_expr();
    let source = if q.source.as_deref() == Some("favorite") {
        "favorite"
    } else {
        "library"
    };
    clauses.push("source = ?".into());
    params.push(SqlValue::Text(source.to_string()));
    if source == "favorite" {
        // 历史收藏可能被重复复制：同一名称、同一大小的副本只展示一条，
        // 并优先选择绝对路径（相对路径记录在旧版本中可能无法解析）。
        clauses.push(
            "id = (SELECT m2.id FROM media m2
                   WHERE m2.source = 'favorite' AND m2.missing = 0
                     AND m2.size = media.size AND m2.width = media.width
                     AND m2.height = media.height AND m2.mtime = media.mtime
                   ORDER BY length(m2.path) DESC, m2.id LIMIT 1)"
                .into(),
        );
    }
    match q.view.as_deref().unwrap_or("all") {
        "image" => clauses.push("kind = 'image' AND is_live = 0".into()),
        "video" => clauses.push("kind = 'video'".into()),
        "live" => clauses.push("is_live = 1".into()),
        "favorite" => clauses.push(
            "EXISTS (SELECT 1 FROM collection_items ci
                      JOIN collections c ON c.id = ci.collection_id
                      WHERE c.kind = 'favorite'
                        AND ci.item_key = 'media:' || media.path)"
                .into(),
        ),
        "groups" => clauses.push("1 = 0".into()),
        _ => {}
    }
    if let Some(folder) = q.folder.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let folder = normalize_folder_path(folder);
        if q.tree.unwrap_or(0) == 1 {
            let (clause, mut folder_params) = folder_tree_filter(&folder);
            clauses.push(clause);
            params.append(&mut folder_params);
        } else {
            clauses.push("folder = ?".into());
            params.push(SqlValue::Text(folder));
        }
    }
    if let Some(search) = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("name LIKE ? ESCAPE '\\'".into());
        params.push(SqlValue::Text(format!("%{}%", util::escape_like(search))));
    }
    if let Some(ym) = q.ym.as_deref().filter(|s| !s.is_empty()) {
        if let Some((start, end)) = local_month_bounds(ym) {
            clauses.push("mtime >= ? AND mtime < ?".into());
            params.push(SqlValue::Integer(start));
            params.push(SqlValue::Integer(end));
        } else {
            clauses.push(format!("substr({timeline_ts}, 1, 7) = ?"));
            params.push(SqlValue::Text(ym.to_string()));
        }
    }
    if let Some(date) = q.date.as_deref().filter(|s| !s.is_empty()) {
        if let Ok(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d") {
            if let Some((start, end)) = local_day_bounds(day) {
                clauses.push("mtime >= ? AND mtime < ?".into());
                params.push(SqlValue::Integer(start));
                params.push(SqlValue::Integer(end));
            } else {
                clauses.push(format!("substr({timeline_ts}, 1, 10) = ?"));
                params.push(SqlValue::Text(date.to_string()));
            }
        } else {
            clauses.push(format!("substr({timeline_ts}, 1, 10) = ?"));
            params.push(SqlValue::Text(date.to_string()));
        }
    }
    if let Some(from) = q.from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(start) = parse_local_unix(from) {
            clauses.push("mtime >= ?".into());
            params.push(SqlValue::Integer(start));
        } else {
            clauses.push(format!("{timeline_ts} >= ?"));
            params.push(SqlValue::Text(from.to_string()));
        }
    }
    if let Some(to) = q.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(end) = parse_local_unix(to) {
            clauses.push("mtime < ?".into());
            params.push(SqlValue::Integer(end));
        } else {
            clauses.push(format!("{timeline_ts} < ?"));
            params.push(SqlValue::Text(to.to_string()));
        }
    }
    if let Some(raw) = q.exclude.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // 时间线折叠：客户端传入“开始,结束|开始,结束”的排除区间。
        // 在 SQL 层直接过滤，避免折叠组继续占用分页 offset 或被加载到内存。
        for range in raw.split('|').take(64) {
            let mut ends = range.splitn(2, ',');
            let (Some(start), Some(end)) = (ends.next(), ends.next()) else {
                continue;
            };
            let start = start.trim();
            let end = end.trim();
            if start.is_empty() || end.is_empty() {
                continue;
            }
            match (parse_local_unix(start), parse_local_unix(end)) {
                (Some(start), Some(end)) if start < end => {
                    // 用可命中索引的区间外条件，替代 datetime() 字符串比较。
                    clauses.push("(mtime < ? OR mtime >= ?)".into());
                    params.push(SqlValue::Integer(start));
                    params.push(SqlValue::Integer(end));
                }
                _ => {
                    clauses.push(format!(
                        "NOT ({timeline_ts} >= ? AND {timeline_ts} < ?)"
                    ));
                    params.push(SqlValue::Text(start.to_string()));
                    params.push(SqlValue::Text(end.to_string()));
                }
            }
        }
    }
    if is_timeline_query(q) {
        if let (Some(mtime), Some(id)) = (q.cursor_mtime, q.cursor_id) {
            // 行值比较等价于 (mtime < ? OR (mtime = ? AND id < ?))，
            // 但 SQLite 能把 (mtime, id) < (?, ?) 直接下推成 mtime 索引范围；
            // 用 OR 写法时参数化查询可能退化成扫描整段 source/missing。
            clauses.push("(mtime, id) < (?, ?)".into());
            params.push(SqlValue::Integer(mtime));
            params.push(SqlValue::Integer(id));
        }
    } else if let (Some(value), Some(id)) = (q.cursor_value.as_deref(), q.cursor_id) {
        // 网格列表的通用 keyset：按当前排序字段和同一方向追加，不再深 offset。
        let col = photo_sort_column(q);
        let op = if q.dir.as_deref() == Some("asc") {
            ">"
        } else {
            "<"
        };
        let numeric = q.sort.as_deref() != Some("name");
        if numeric {
            if let Ok(value) = value.parse::<i64>() {
                clauses.push(format!("({col}, id) {op} (?, ?)"));
                params.push(SqlValue::Integer(value));
                params.push(SqlValue::Integer(id));
            }
        } else {
            // 文件名带 COLLATE NOCASE，行值比较不会下推到索引范围；
            // 这里用等价的 OR 条件，SQLite 才能用 (source, missing, name) 索引。
            clauses.push(format!(
                "({col} {op} ? OR ({col} = ? AND id {op} ?))"
            ));
            params.push(SqlValue::Text(value.to_string()));
            params.push(SqlValue::Text(value.to_string()));
            params.push(SqlValue::Integer(id));
        }
    }
    (clauses.join(" AND "), params)
}

fn is_timeline_query(q: &PhotosQuery) -> bool {
    q.mode.as_deref() == Some("timeline") || q.view.as_deref() == Some("timeline")
}

fn has_keyset_cursor(q: &PhotosQuery) -> bool {
    if q.cursor_id.is_none() {
        return false;
    }
    if is_timeline_query(q) {
        return q.cursor_mtime.is_some();
    }
    match q.cursor_value.as_deref() {
        Some(value) => q.sort.as_deref() == Some("name") || value.parse::<i64>().is_ok(),
        None => false,
    }
}

/// 收藏副本视图在没有任何筛选时，去重后的总数就是 `favorite_count()` 的
/// 分组数。此时没必要对全部收藏行执行逐行去重子查询；只有带目录、搜索、
/// 时间范围或媒体类型筛选时才回退到通用 COUNT。
/// 主图库的「收藏」筛选视图在没有任何附加筛选时，可以用收藏键反向统计，
/// 不必对全库逐行跑 EXISTS。带目录、搜索、时间范围或游标时仍走通用 COUNT。
fn is_plain_favorite_view(q: &PhotosQuery) -> bool {
    let empty = |value: Option<&str>| value.map(str::trim).unwrap_or("").is_empty();
    q.source.as_deref() != Some("favorite")
        && matches!(q.view.as_deref(), Some("favorite"))
        && !has_keyset_cursor(q)
        && empty(q.folder.as_deref())
        && empty(q.search.as_deref())
        && empty(q.ym.as_deref())
        && empty(q.date.as_deref())
        && empty(q.from.as_deref())
        && empty(q.to.as_deref())
        && empty(q.exclude.as_deref())
}

fn is_plain_favorite_query(q: &PhotosQuery) -> bool {
    let empty = |value: Option<&str>| value.map(str::trim).unwrap_or("").is_empty();
    q.source.as_deref() == Some("favorite")
        && matches!(q.view.as_deref().unwrap_or("all"), "all")
        && empty(q.folder.as_deref())
        && empty(q.search.as_deref())
        && empty(q.ym.as_deref())
        && empty(q.date.as_deref())
        && empty(q.from.as_deref())
        && empty(q.to.as_deref())
        && empty(q.exclude.as_deref())
}

fn photo_sort_column(q: &PhotosQuery) -> &'static str {
    match q.sort.as_deref().unwrap_or("mtime") {
        "name" => "name COLLATE NOCASE",
        "size" => "size",
        "created_at" => "created_at",
        // 旧前端仍可能传 taken_at，统一回落到修改时间。
        "taken_at" => "mtime",
        _ => "mtime",
    }
}

fn photo_order(q: &PhotosQuery) -> String {
    if is_timeline_query(q) {
        // 本地时间格式是 mtime 的单调变换，直接按原始 mtime 排序即可，
        // 这样能命中 idx_media_source_mtime，不必每页建临时 B-Tree。
        return "mtime DESC, id DESC".into();
    }
    let dir = if q.dir.as_deref() == Some("asc") {
        "ASC"
    } else {
        "DESC"
    };
    format!("{} {}, id {}", photo_sort_column(q), dir, dir)
}

async fn photos(
    State(state): State<AppState>,
    Query(q): Query<PhotosQuery>,
) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let limit = q.limit.unwrap_or(cfg.page_size as i64).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let want_count = q.count.unwrap_or(1) != 0;
    // SQLite 查询是同步阻塞的：放进 blocking 池，避免 count/深 offset 卡住
    // 同一 runtime 上的缩略图、配置和扫描状态请求。
    let data = tokio::task::spawn_blocking(move || {
        photos_blocking(&state, &q, limit, offset, want_count)
    })
    .await
    .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn photos_blocking(
    state: &AppState,
    q: &PhotosQuery,
    limit: i64,
    mut offset: i64,
    want_count: bool,
) -> ApiResult<JsonValue> {
    if has_keyset_cursor(q) {
        // keyset 游标已经定位到上一页末尾，不能再叠加 offset。
        offset = 0;
    }
    let (where_sql, params) = photo_where(q);
    let order = photo_order(q);
    // 先算总数，避免持有列表连接时再向池里申请第二条连接（并发高时会
    // 出现所有请求各占一条、又都在等第二条的死锁）。
    let total: i64 = if !want_count {
        -1
    } else if is_plain_favorite_query(q) {
        // 与列表的去重口径一致：每个 size/width/height/mtime 分组只算一条。
        // favorite_count 走覆盖索引，避免逐行相关子查询。
        state.db.favorite_count()
    } else if is_plain_favorite_view(q) {
        // 与 EXISTS 口径一致：命中的 media 行数（同一路径只算一次）。
        state.favorite_view_count()
    } else {
        let conn = state.db.read();
        conn.query_row(
            &format!("SELECT COUNT(*) FROM media WHERE {}", where_sql),
            params_from_iter(params.clone()),
            |r| r.get(0),
        )?
    };
    let conn = state.db.read();
    // 多取一条只用于判断 has_more，避免每次翻页都执行 COUNT(*)。
    let fetch_limit = limit.saturating_add(1);
    let sql = format!(
        "SELECT id, name, folder, kind, is_live, width, height, size, mtime, created_at, duration, COALESCE(thumb_key,''),
                (media.source = 'favorite' OR EXISTS (SELECT 1 FROM collection_items ci
                        JOIN collections c ON c.id = ci.collection_id
                        WHERE c.kind = 'favorite'
                          AND ci.item_key = 'media:' || media.path)) AS is_favorite
         FROM media WHERE {} ORDER BY {} LIMIT ? OFFSET ?",
        where_sql, order
    );
    let mut all = params;
    all.push(SqlValue::Integer(fetch_limit));
    all.push(SqlValue::Integer(offset));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(all), |r| {
        let is_live: i64 = r.get(4)?;
        Ok(MediaItem {
            id: r.get(0)?,
            name: r.get(1)?,
            folder: r.get(2)?,
            kind: r.get(3)?,
            is_live: is_live != 0,
            width: r.get::<_, i64>(5)? as u32,
            height: r.get::<_, i64>(6)? as u32,
            size: r.get(7)?,
            mtime: r.get(8)?,
            created_at: r.get(9)?,
            duration: r.get(10)?,
            thumb_key: r.get(11)?,
            is_favorite: r.get::<_, i64>(12)? != 0,
        })
    })?;
    let mut items: Vec<MediaItem> = rows.collect::<Result<Vec<_>, _>>()?;
    let mut has_more = items.len() as i64 > limit;
    if has_more {
        items.truncate(limit as usize);
    }
    if want_count {
        has_more = has_more || offset + (items.len() as i64) < total;
    }
    Ok(json!({
        "items": items,
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
    }))
}

async fn timeline_buckets(
    State(state): State<AppState>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<JsonValue>> {
    // 聚合要扫描整段时间线；放进 blocking 池，避免大图库刷新导航时
    // 占用 async worker，拖慢同一时刻的列表和原图请求。
    let data = tokio::task::spawn_blocking(move || timeline_buckets_blocking(&state, &q))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn timeline_buckets_blocking(state: &AppState, q: &TimelineQuery) -> ApiResult<JsonValue> {
    let hour_detail = q.hour.unwrap_or(0) == 1;
    let cache_key = format!(
        "{}|{}|{}|{}|{}|{}",
        q.view.as_deref().unwrap_or(""),
        q.folder.as_deref().unwrap_or(""),
        q.tree.unwrap_or(1),
        q.search.as_deref().unwrap_or(""),
        hour_detail,
        state.db.last_scan_at().unwrap_or_default(),
    );
    if let Ok(mut cache) = state.timeline_cache.lock() {
        if let Some(data) = cache.get(&cache_key, Duration::from_secs(5)) {
            return Ok(data);
        }
    }
    let pq = PhotosQuery {
        view: q.view.clone(),
        folder: q.folder.clone(),
        tree: q.tree,
        search: q.search.clone(),
        ..Default::default()
    };
    let (where_sql, params) = photo_where(&pq);
    // 本地日期已经由写入阶段维护在 local_day/local_hour 中。直接分组这两列，
    // 避免对每行执行 datetime(...)，也能走 (source, missing, local_day) 覆盖索引。
    let conn = state.db.read();
    let mut buckets: HashMap<String, i64> = HashMap::new();
    if hour_detail {
        let today: String =
            conn.query_row("SELECT date('now', 'localtime')", [], |r| r.get(0))?;
        // 今天按小时，历史仍按天。拆成两个窄查询：历史只扫 local_day 索引，
        // 今天只扫当天行；不再用 CASE 让 SQLite 全表算一遍再分组。
        {
            let sql = format!(
                "SELECT local_day AS bucket, COUNT(*) AS count
                 FROM media WHERE {where_sql} AND local_day <> '' AND local_day <> ?
                 GROUP BY local_day"
            );
            let mut day_params = params.clone();
            day_params.push(SqlValue::Text(today.clone()));
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(day_params), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (key, count) = row?;
                *buckets.entry(key).or_insert(0) += count;
            }
        }
        {
            let sql = format!(
                "SELECT substr(local_hour, 1, 13) AS bucket, COUNT(*) AS count
                 FROM media WHERE {where_sql} AND local_day = ?
                 GROUP BY local_hour"
            );
            let mut hour_params = params;
            hour_params.push(SqlValue::Text(today));
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(hour_params), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (key, count) = row?;
                *buckets.entry(key).or_insert(0) += count;
            }
        }
    } else {
        let sql = format!(
            "SELECT local_day AS bucket, COUNT(*) AS count
             FROM media WHERE {where_sql} AND local_day <> ''
             GROUP BY local_day"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (key, count) = row?;
            *buckets.entry(key).or_insert(0) += count;
        }
    }
    let mut buckets: Vec<(String, i64)> = buckets.into_iter().collect();
    buckets.sort_by(|a, b| b.0.cmp(&a.0));
    let total: i64 = buckets.iter().map(|(_, count)| *count).sum();
    let oldest = buckets
        .last()
        .map(|(key, _)| JsonValue::String(key.clone()))
        .unwrap_or(JsonValue::Null);
    let newest = buckets
        .first()
        .map(|(key, _)| JsonValue::String(key.clone()))
        .unwrap_or(JsonValue::Null);
    let items: Vec<JsonValue> = buckets
        .into_iter()
        .map(|(key, count)| json!({ "key": key, "count": count }))
        .collect();
    let data = json!({
        "items": items,
        "total": total,
        "oldest": oldest,
        "newest": newest,
    });
    if let Ok(mut cache) = state.timeline_cache.lock() {
        cache.set(cache_key, data.clone());
    }
    Ok(data)
}

async fn tree(
    State(state): State<AppState>,
    Query(q): Query<TreeQuery>,
) -> ApiResult<Json<JsonValue>> {
    let data = tokio::task::spawn_blocking(move || tree_blocking(&state, &q))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn tree_blocking(state: &AppState, q: &TreeQuery) -> ApiResult<JsonValue> {
    let cfg = state.config();
    let archives_library = q.library.as_deref() == Some("archives");
    // 缓存 key 带上“各扫描根的压缩包开关”：保存设置改了某个根是否扫压缩包后，
    // 即使没有重新扫描（last_scan_at 不变），目录树也要立即跟着变。
    let archive_roots_key = cfg
        .scan_roots
        .iter()
        .map(|root| {
            format!(
                "{}:{}",
                root,
                cfg.scan_options_for(Path::new(root)).archives
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let cache_key = format!(
        "{}|{}|{}|{}",
        q.library.as_deref().unwrap_or("photos"),
        q.view.as_deref().unwrap_or("all"),
        state.db.last_scan_at().unwrap_or_default(),
        if archives_library {
            archive_roots_key.as_str()
        } else {
            ""
        },
    );
    if let Ok(mut cache) = state.tree_cache.lock()
        && let Some(data) = cache.get(&cache_key, Duration::from_secs(10))
    {
        return Ok(data);
    }
    // 压缩包目录树只列出“开启了压缩包扫描”的根：没开压缩包的扫描路径
    // 不该出现在书架目录里（build_tree 会把 roots 里每个根都建成节点）。
    let roots: Vec<String> = if archives_library {
        cfg.scan_roots
            .iter()
            .filter(|root| cfg.scan_options_for(Path::new(root)).archives)
            .cloned()
            .collect()
    } else {
        cfg.scan_roots.clone()
    };
    let (folders, total) = if archives_library {
        let conn = state.db.read();
        let mut stmt = conn.prepare("SELECT path FROM archives WHERE missing = 0")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut map: HashMap<String, i64> = HashMap::new();
        for row in rows {
            let path = row?;
            // 只统计落在“开启了压缩包扫描”的根下的压缩包。关闭某根后即使
            // 尚未重扫、旧记录还在，也不该让该路径出现在书架目录里。
            let archives_enabled = cfg
                .scan_option_for_scope(Path::new(&path))
                .map(|opt| opt.archives)
                .unwrap_or(false);
            if !archives_enabled {
                continue;
            }
            let folder = Path::new(&path)
                .parent()
                .map(|p| util::path_string(p))
                .unwrap_or_default();
            *map.entry(folder).or_insert(0) += 1;
        }
        let folders: Vec<(String, i64)> = map.into_iter().collect();
        let total: i64 = folders.iter().map(|(_, c)| *c).sum();
        (folders, total)
    } else {
        let pq = PhotosQuery {
            view: q.view.clone(),
            ..Default::default()
        };
        let (where_sql, params) = photo_where(&pq);
        let conn = state.db.read();
        let mut stmt = conn.prepare(&format!(
            "SELECT folder, COUNT(*) FROM media WHERE {} GROUP BY folder",
            where_sql
        ))?;
        let rows = stmt.query_map(params_from_iter(params), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let folders: Vec<(String, i64)> = rows.collect::<Result<Vec<_>, _>>()?;
        let total: i64 = folders.iter().map(|(_, c)| *c).sum();
        (folders, total)
    };
    let tree = build_tree(folders, &roots);
    let data = json!({ "tree": tree, "total": total });
    if let Ok(mut cache) = state.tree_cache.lock() {
        cache.set(cache_key, data.clone());
    }
    Ok(data)
}

fn build_tree(folders: Vec<(String, i64)>, roots: &[String]) -> Vec<TreeNode> {
    let mut agg: HashMap<String, NodeAgg> = HashMap::new();
    agg.insert(
        String::new(),
        NodeAgg {
            name: "全部".into(),
            count: 0,
            direct_count: 0,
            children: Vec::new(),
        },
    );
    let root_paths: Vec<String> = {
        let mut v: Vec<String> = roots
            .iter()
            .map(|r| r.trim_end_matches(['\\', '/']).to_string())
            .filter(|r| !r.is_empty())
            .collect();
        v.sort_by_key(|p| p.len());
        v
    };
    for root in &root_paths {
        ensure_child(&mut agg, "", root, root_name(root));
    }
    for (folder, count) in folders {
        let folder = folder.trim_end_matches(['\\', '/']).to_string();
        let matched = root_paths
            .iter()
            .filter(|r| is_child_or_same(&folder, r))
            .max_by_key(|r| r.len())
            .cloned();
        let (base, rel) = match matched {
            Some(root) => {
                let rel = if folder.eq_ignore_ascii_case(&root) {
                    String::new()
                } else {
                    folder[root.len()..]
                        .trim_start_matches(['\\', '/'])
                        .to_string()
                };
                (root, rel)
            }
            None => (folder.clone(), String::new()),
        };
        if !base.is_empty() {
            let name = root_name(&base);
            ensure_child(&mut agg, "", &base, name);
        }
        let mut current = base.clone();
        if !rel.is_empty() {
            for part in rel.split(['\\', '/']) {
                if part.is_empty() {
                    continue;
                }
                let child = join_path(&current, part);
                ensure_child(&mut agg, &current, &child, part.to_string());
                current = child;
            }
        }
        if let Some(node) = agg.get_mut(&current) {
            node.direct_count += count;
        }
        let mut cur = Some(current);
        while let Some(path) = cur {
            if let Some(node) = agg.get_mut(&path) {
                node.count += count;
            }
            if path.is_empty() {
                break;
            }
            cur = parent_path(&path);
            if cur.as_deref() == Some("") {
                if let Some(node) = agg.get_mut("") {
                    node.count += count;
                }
                break;
            }
        }
    }
    let mut out: Vec<TreeNode> = agg
        .get("")
        .map(|n| n.children.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| node_from_agg(&agg, &p))
        .collect();
    sort_nodes(&mut out);
    out
}

fn node_from_agg(agg: &HashMap<String, NodeAgg>, path: &str) -> Option<TreeNode> {
    let node = agg.get(path)?;
    let mut children: Vec<TreeNode> = node
        .children
        .iter()
        .filter_map(|p| node_from_agg(agg, p))
        .collect();
    sort_nodes(&mut children);
    Some(TreeNode {
        name: node.name.clone(),
        path: path.to_string(),
        count: node.count,
        direct_count: node.direct_count,
        children,
    })
}

fn sort_nodes(nodes: &mut [TreeNode]) {
    nodes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
}

fn ensure_child(agg: &mut HashMap<String, NodeAgg>, parent: &str, child: &str, name: String) {
    if !agg.contains_key(child) {
        agg.insert(
            child.to_string(),
            NodeAgg {
                name,
                count: 0,
                direct_count: 0,
                children: Vec::new(),
            },
        );
    }
    if let Some(p) = agg.get_mut(parent) {
        if !p.children.iter().any(|c| c == child) {
            p.children.push(child.to_string());
        }
    }
}

fn root_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

fn join_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else if parent.ends_with('\\') || parent.ends_with('/') {
        format!("{}{}", parent, name)
    } else {
        format!("{}\\{}", parent, name)
    }
}

fn parent_path(path: &str) -> Option<String> {
    let idx = path.rfind(['\\', '/'])?;
    if idx == 0 {
        Some(String::new())
    } else {
        Some(path[..idx].to_string())
    }
}

fn is_child_or_same(child: &str, parent: &str) -> bool {
    let c = child.to_ascii_lowercase();
    let p = parent.to_ascii_lowercase();
    c == p || c.starts_with(&(p + "\\"))
}

async fn months(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    let data = tokio::task::spawn_blocking(move || months_blocking(&state))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn months_blocking(state: &AppState) -> ApiResult<JsonValue> {
    let conn = state.db.read();
    // 先按 local_day 分组：索引本身按 (source, missing, local_day) 有序，
    // 不需要为 substr(local_day,1,7) 建临时 B-Tree；再在 Rust 里合并成月。
    let mut stmt = conn.prepare(
        "SELECT local_day, COUNT(*)
         FROM media
         WHERE source='library' AND missing = 0 AND local_day <> ''
         GROUP BY local_day",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut buckets: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for row in rows {
        let (day, count) = row?;
        // local_day 正常是 SQLite date() 生成的 ASCII；用 get 防止历史脏数据
        // 命中非字符边界导致 panic。
        if let Some(ym) = day.get(..7) {
            *buckets.entry(ym.to_string()).or_insert(0) += count;
        }
    }
    let items: Vec<JsonValue> = buckets
        .iter()
        .rev()
        .map(|(ym, count)| json!({"ym": ym, "count": count}))
        .collect();
    Ok(json!({"items": items}))
}

async fn groups() -> impl IntoResponse {
    Json(json!([]))
}

async fn recent() -> impl IntoResponse {
    Json(json!([]))
}

fn cached_archive_cover(state: &AppState, archive: &ArchiveFull) -> Option<PathBuf> {
    let idx = archive.cover_entry.filter(|idx| *idx >= 0)?;
    let path = thumbs::archive_cover_path(state, &archive.fingerprint, idx);
    // metadata 一次调用同时判断存在、类型和大小；不要先 is_file 再 metadata。
    std::fs::metadata(&path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
        .then_some(path)
}

fn cached_archive_cover_at(
    zip_root: &Path,
    render_spec: &str,
    archive: &ArchiveFull,
) -> Option<PathBuf> {
    let idx = archive.cover_entry.filter(|idx| *idx >= 0)?;
    let path = thumbs::archive_cover_path_at(zip_root, render_spec, &archive.fingerprint, idx);
    std::fs::metadata(&path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
        .then_some(path)
}

#[derive(Clone, Copy)]
struct ArchiveCardStatus {
    cache_ready: bool,
    cover_ready: bool,
}

/// 书架卡片的缓存/封面状态优先读数据库。旧库第一次访问时每张卡只校准
/// 一次，并批量写回；之后翻页不再对每个压缩包做 `.ready` 读取和封面 stat。
fn archive_card_statuses(
    state: &AppState,
    archives: &[&ArchiveFull],
    zip_root: &Path,
    render_spec: &str,
) -> HashMap<i64, ArchiveCardStatus> {
    let mut out = HashMap::with_capacity(archives.len());
    let mut pending: Vec<&&ArchiveFull> = Vec::new();
    for archive in archives {
        if archive.cache_ready >= 0 && archive.cover_ready >= 0 {
            out.insert(
                archive.id,
                ArchiveCardStatus {
                    cache_ready: archive.cache_ready > 0,
                    cover_ready: archive.cover_ready > 0,
                },
            );
        } else {
            pending.push(archive);
        }
    }
    if pending.is_empty() {
        return out;
    }

    // 整个缓存根只列一次。没有对应目录的压缩包直接判定未缓存，
    // 不再为它打开一个必然不存在的 .ready 文件。
    let existing_dirs: HashSet<std::ffi::OsString> = std::fs::read_dir(zip_root)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
                .map(|entry| entry.file_name())
                .collect()
        })
        .unwrap_or_default();
    let mut updates = Vec::with_capacity(pending.len());
    for archive in pending {
        let dir = archive_cache::cache_dir_at(zip_root, archive);
        let dir_exists = dir
            .file_name()
            .map(|name| existing_dirs.contains(name))
            .unwrap_or(false);
        let cache_ready = if archive.cache_ready >= 0 {
            archive.cache_ready > 0
        } else if dir_exists {
            archive_cache::is_ready(&dir)
        } else {
            false
        };
        let cover_ready = if archive.cover_ready >= 0 {
            archive.cover_ready > 0
        } else {
            cached_archive_cover_at(zip_root, render_spec, archive).is_some()
        };
        out.insert(
            archive.id,
            ArchiveCardStatus {
                cache_ready,
                cover_ready,
            },
        );
        updates.push((
            archive.id,
            (archive.cache_ready < 0).then_some(cache_ready),
            (archive.cover_ready < 0).then_some(cover_ready),
        ));
    }
    state.db.update_archive_card_flags(&updates);
    out
}

fn archive_item_json(
    state: &AppState,
    archive: &ArchiveFull,
    status: ArchiveCardStatus,
    cover_version: &str,
    extras: Option<&crate::db::ArchiveCardExtras>,
) -> JsonValue {
    let cache_ready = status.cache_ready;
    // extras 已经是整页批量查询的结果。若里面没有进度/封面尺寸，就表示
    // 该压缩包确实没有这些信息，不能再逐卡回查数据库，否则 50 张卡又会
    // 退化成几十次单条查询。
    let progress = match extras {
        Some(extras) => extras.progress.clone(),
        None => state.db.progress_for(archive.id),
    };
    // 卡片只需要最多 8 个预览条目；不要再把整包条目读出来。
    let preview = extras
        .map(|extras| extras.preview.clone())
        .unwrap_or_else(|| state.db.archive_preview_entries(archive.id, 8));
    let preview_entries: Vec<i64> = preview.iter().map(|entry| entry.index).collect();
    let cover_meta = match extras {
        Some(extras) => extras
            .cover_size
            .or_else(|| preview.first().map(|entry| (entry.width, entry.height))),
        None => archive
            .cover_entry
            .and_then(|index| state.db.archive_entry_dimensions(archive.id, index))
            .or_else(|| preview.first().map(|entry| (entry.width, entry.height))),
    };
    let cover_url = archive
        .cover_entry
        .filter(|idx| *idx >= 0)
        .filter(|_| status.cover_ready)
        .map(|_| format!("/api/archives/{}/cover?v={}", archive.id, cover_version));
    json!({
        "id": archive.id,
        "name": archive.name,
        "path": archive.path,
        "folder": Path::new(&archive.path).parent().map(|p| util::path_string(p)).unwrap_or_default(),
        "size": archive.size,
        "mtime": archive.mtime,
        "entry_count": archive.entry_count,
        "image_count": archive.image_count,
        "indexed": archive.indexed,
        "fingerprint": archive.fingerprint,
        "cover": cover_url,
        "cover_width": cover_meta.map(|entry| entry.0).unwrap_or(0),
        "cover_height": cover_meta.map(|entry| entry.1).unwrap_or(0),
        "preview_entries": preview_entries,
        "cache_ready": cache_ready,
        "progress": progress.map(|(last_index, updated_at)| json!({
            "last_index": last_index,
            "updated_at": updated_at,
        })),
    })
}

async fn archives(
    State(state): State<AppState>,
    Query(q): Query<ArchiveQuery>,
) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let limit = q.limit.unwrap_or(cfg.page_size as i64).clamp(1, 500);
    let requested_offset = q.offset.unwrap_or(0).max(0);
    let sort_key = match q.sort.as_deref().unwrap_or("name") {
        "size" => "size",
        "mtime" => "mtime",
        _ => "name",
    };
    let dir = if q.dir.as_deref() == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    let cursor_value = q
        .cursor_value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let has_cursor = q.cursor_id.is_some()
        && cursor_value.is_some()
        && (sort_key == "name" || cursor_value.and_then(|v| v.parse::<i64>().ok()).is_some());
    let offset = if has_cursor { 0 } else { requested_offset };
    let want_count = q.count.unwrap_or(1) != 0;
    let recent_archive_id = state.db.most_recent_archive_id();

    // 特殊卡片只在第 1 页展示，但它对应的压缩包必须始终从普通网格和
    // total 中排除，否则翻到第 2 页会重复出现。缓存校准的写库只在
    // 第 1 页做，后续页只读探测。
    let first_page = requested_offset == 0 && !has_cursor;
    let list_scope = q.search.as_deref().map(str::trim).unwrap_or("").is_empty()
        && q.folder.as_deref().map(str::trim).unwrap_or("").is_empty();
    let featured_id = list_scope
        .then(|| {
            recent_archive_id
                .and_then(|id| state.db.archive_by_id_read(id))
                .filter(|archive| {
                    if archive.cache_ready >= 0 {
                        return archive.cache_ready > 0;
                    }
                    let ready = archive_cache::is_cached(&state, archive);
                    if first_page {
                        let _ = state.db.set_archive_cache_ready(archive.id, ready);
                    }
                    ready
                })
                .map(|archive| archive.id)
        })
        .flatten();
    let featured = if first_page { featured_id } else { None };

    let mut clauses = vec!["missing = 0".to_string()];
    let mut params: Vec<SqlValue> = Vec::new();
    if let Some(folder) = q.folder.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let folder = folder.trim_end_matches(['\\', '/']).to_string();
        let under = format!("{}\\\\%", util::escape_like(&folder));
        clauses.push("path LIKE ? ESCAPE '\\'".into());
        params.push(SqlValue::Text(under));
        if q.tree.unwrap_or(1) == 0 {
            // 只保留直接位于该目录下的压缩包；排除再深一层的子目录内容。
            clauses.push("path NOT LIKE ? ESCAPE '\\'".into());
            params.push(SqlValue::Text(format!(
                "{}\\\\%\\\\%",
                util::escape_like(&folder)
            )));
        }
    }
    if let Some(search) = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("name LIKE ? ESCAPE '\\'".into());
        params.push(SqlValue::Text(format!("%{}%", util::escape_like(search))));
    }
    let base_clauses = clauses.clone();
    let base_params = params.clone();
    if has_cursor {
        let value = cursor_value.expect("checked above");
        let id = q.cursor_id.expect("checked above");
        let op = if dir == "ASC" { ">" } else { "<" };
        if sort_key == "name" {
            // 文件名带 COLLATE NOCASE，OR 写法才能下推到 (name, id) 索引范围。
            clauses.push(format!(
                "(name COLLATE NOCASE {op} ? OR (name COLLATE NOCASE = ? AND id {op} ?))"
            ));
            params.push(SqlValue::Text(value.to_string()));
            params.push(SqlValue::Text(value.to_string()));
            params.push(SqlValue::Integer(id));
        } else if let Ok(value) = value.parse::<i64>() {
            clauses.push(format!("({sort_key}, id) {op} (?, ?)"));
            params.push(SqlValue::Integer(value));
            params.push(SqlValue::Integer(id));
        }
    }
    if let Some(featured_id) = featured_id {
        clauses.push("id != ?".into());
        params.push(SqlValue::Integer(featured_id));
    }
    let order = match sort_key {
        "size" => format!("size {dir}, id {dir}"),
        // 0 表示旧记录没有 mtime；直接按数值排序，0 会自然落在降序末尾。
        "mtime" => format!("mtime {dir}, id {dir}"),
        _ => format!("name COLLATE NOCASE {dir}, id {dir}"),
    };
    let (total, regular_total, mut archives) = {
        let conn = state.db.read();
        let base_where_sql = base_clauses.join(" AND ");
        let total: i64 = if want_count {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM archives WHERE {}", base_where_sql),
                params_from_iter(base_params),
                |r| r.get(0),
            )?
        } else {
            -1
        };
        let where_sql = clauses.join(" AND ");
        // featured 只是从同一个结果集里排除的一条普通压缩包，直接由 total 推导，
        // 不再为 regular_total 重复扫一遍 COUNT(*)。
        let regular_total = if want_count {
            (total - i64::from(featured_id.is_some())).max(0)
        } else {
            -1
        };
        let sql = format!(
            "SELECT id, name, path, size, mtime, entry_count, image_count, fingerprint, cover_entry, cover_checked_at,
                    indexed_at IS NOT NULL, cache_ready, cover_ready
             FROM archives WHERE {} ORDER BY {} LIMIT ? OFFSET ?",
            where_sql, order
        );
        let mut all = params;
        all.push(SqlValue::Integer(limit.saturating_add(1)));
        all.push(SqlValue::Integer(offset));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(all), |r| {
            Ok(ArchiveFull {
                id: r.get(0)?,
                name: r.get(1)?,
                path: r.get(2)?,
                size: r.get(3)?,
                mtime: r.get(4)?,
                entry_count: r.get(5)?,
                image_count: r.get(6)?,
                fingerprint: r.get(7)?,
                cover_entry: r.get(8)?,
                cover_checked_at: r.get(9)?,
                indexed: r.get(10)?,
                cache_ready: r.get(11)?,
                cover_ready: r.get(12)?,
            })
        })?;
        let archives = rows.collect::<Result<Vec<_>, _>>()?;
        (total, regular_total, archives)
    };
    let mut has_more = archives.len() as i64 > limit;
    if has_more {
        archives.truncate(limit as usize);
    }
    if want_count {
        has_more = has_more || (offset + archives.len() as i64) < regular_total;
    }
    let cfg = state.config();
    let cover_version = format!("{}-{}", cfg.thumb_size, cfg.thumb_quality);
    let zip_root = cfg.zip_cache_root(&state.base);
    let render_spec = thumbs::render_spec(&cfg);
    let featured_archive = featured.and_then(|id| state.db.archive_by_id_read(id));
    let mut card_specs: Vec<(i64, Option<i64>)> = archives
        .iter()
        .map(|archive| (archive.id, archive.cover_entry))
        .collect();
    if let Some(archive) = featured_archive.as_ref() {
        card_specs.push((archive.id, archive.cover_entry));
    }
    let card_extras = state.db.archive_card_extras(&card_specs);
    let mut all_archives: Vec<&ArchiveFull> = archives.iter().collect();
    if let Some(archive) = featured_archive.as_ref() {
        all_archives.push(archive);
    }
    let statuses = archive_card_statuses(&state, &all_archives, &zip_root, &render_spec);
    let items: Vec<JsonValue> = archives
        .iter()
        .map(|archive| {
            let status = statuses.get(&archive.id).copied().unwrap_or(ArchiveCardStatus {
                cache_ready: archive.cache_ready > 0,
                cover_ready: archive.cover_ready > 0,
            });
            archive_item_json(
                &state,
                archive,
                status,
                &cover_version,
                card_extras.get(&archive.id),
            )
        })
        .collect();
    let featured_json = featured_archive.as_ref().map(|archive| {
        let status = statuses.get(&archive.id).copied().unwrap_or(ArchiveCardStatus {
            cache_ready: archive.cache_ready > 0,
            cover_ready: archive.cover_ready > 0,
        });
        archive_item_json(
            &state,
            archive,
            status,
            &cover_version,
            card_extras.get(&archive.id),
        )
    });
    Ok(Json(json!({
        "featured": featured_json,
        "items": items,
        "total": total,
        "regular_total": regular_total,
        "offset": requested_offset,
        "limit": limit,
        "has_more": has_more,
        "recent_archive_id": recent_archive_id,
    })))
}

async fn archive_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(q): Query<ArchiveDetailQuery>,
) -> ApiResult<Json<JsonValue>> {
    let sort = q.sort.clone();
    let dir = q.dir.clone();
    let st = state.clone();
    // 详情页的读库、首次索引、进度与续读位置一次放进 blocking 池：扫描
    // 占用写锁时，同步等待会卡住 tokio 的 async worker，连静态资源都排队。
    let (archive, progress, resume_position) = run_db_blocking(st, move |state| {
        let Some(mut archive) = state.db.archive_by_id_read(id) else {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
        };

        // 扫描阶段不读取压缩包完整条目，只尝试靠前的第一张图做封面，并从中央
        // 目录记录总条目数。用户真正打开预览时才在这里建立完整条目索引；完成后
        // 后续请求直接复用。不能用 entry_count < 0 判断，因为扫描已经填过条目数。
        let ext = Path::new(&archive.name)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "zip" | "cbz") && !archive.indexed {
            let path = PathBuf::from(&archive.path);
            if let Err(err) = crate::scan::index_zip(state, archive.id, &path) {
                let detail = crate::scan::describe_zip_error(Path::new(&archive.path), &err);
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("压缩包索引失败：{}", detail),
                ));
            }
            let Some(fresh) = state.db.archive_by_id_read(id) else {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
            };
            archive = fresh;
        }

        let progress = state.db.progress_for(id);
        let resume_position = progress
            .as_ref()
            .filter(|(last_index, _)| *last_index > 0)
            .and_then(|(last_index, _)| {
                state.db.archive_resume_position(
                    id,
                    *last_index,
                    sort.as_deref(),
                    dir.as_deref(),
                )
            });
        Ok((archive, progress, resume_position))
    })
    .await?;

    let ext = Path::new(&archive.name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let supported = matches!(ext.as_str(), "zip" | "cbz");
    // 最近打开属于旁路信息；不要因为扫描正在写库而把详情页响应卡在写锁上。
    let recent_state = state.clone();
    let recent_key = format!("archive:{}", id);
    tokio::task::spawn_blocking(move || recent_state.db.touch_recent(&recent_key));

    // 完整索引已建立，但图片仍未解压。打开详情时先把页面数据返回，
    // 解压加入全局串行队列，前端轮询 /cache/status 显示排队或解压进度。
    if supported && archive.image_count > 0 && !archive_cache::is_cached(&state, &archive) {
        archive_cache::enqueue_archive_cache(&state, &archive);
    }

    let info = archive_cache::cache_info(&state, &archive);
    let cache_json = json!({
        "ready": info.ready,
        "path": util::path_string(&info.path),
        "files": info.files,
        "bytes": info.bytes,
    });
    let cache_progress = state.archive_progress_for(id);
    let cache_error = cache_progress
        .as_ref()
        .and_then(|progress| progress.error.clone());

    let message = if !supported {
        "当前版本先支持 zip / cbz；rar / 7z 需要额外后端"
    } else if archive.image_count == 0 {
        "这个压缩包里没有发现可浏览的图片"
    } else {
        ""
    };

    let cover_version = {
        let cfg = state.config();
        format!("{}-{}", cfg.thumb_size, cfg.thumb_quality)
    };
    let cover_url = cached_archive_cover(&state, &archive)
        .map(|_| format!("/api/archives/{}/cover?v={}", id, cover_version));
    Ok(Json(json!({
        "id": archive.id,
        "name": archive.name,
        "path": archive.path,
        "folder": Path::new(&archive.path).parent().map(|p| util::path_string(p)).unwrap_or_default(),
        "size": archive.size,
        "mtime": archive.mtime,
        "entry_count": archive.entry_count,
        "image_count": archive.image_count,
        "indexed": archive.indexed,
        "fingerprint": archive.fingerprint,
        "cover": cover_url,
        "cache_ready": cache_json.get("ready").and_then(|v| v.as_bool()).unwrap_or(false),
        // 条目列表由 /entries 分页加载；详情只返回小体积元信息，
        // 避免几万条压缩包条目阻塞打开详情。
        "entries": Vec::<JsonValue>::new(),
        "resume_position": resume_position,
        "cache": cache_json,
        "cache_progress": cache_progress,
        "cache_error": cache_error,
        "progress": progress.map(|(last_index, updated_at)| json!({
            "last_index": last_index,
            "updated_at": updated_at,
        })),
        "message": message,
    })))
}

async fn archive_entries_page(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(q): Query<ArchiveEntriesQuery>,
) -> ApiResult<Json<JsonValue>> {
    // 排序/COUNT 可能涉及数万条目；放到 blocking 池，避免低配机卡住 async worker。
    let data = tokio::task::spawn_blocking(move || archive_entries_page_blocking(&state, id, &q))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn archive_entries_page_blocking(
    state: &AppState,
    id: i64,
    q: &ArchiveEntriesQuery,
) -> ApiResult<JsonValue> {
    if state.db.archive_by_id_read(id).is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    }
    let cfg = state.config();
    let limit = q.limit.unwrap_or(cfg.page_size as i64).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let want_count = q.count.unwrap_or(1) != 0;
    let (entries, total, has_more) = state.db.archive_entries_page(
        id,
        q.search.as_deref(),
        q.sort.as_deref(),
        q.dir.as_deref(),
        offset,
        limit,
        want_count,
    );
    let indices: Vec<i64> = entries.iter().map(|entry| entry.index).collect();
    let favorite_indices: HashSet<i64> = state
        .db
        .favorite_archive_entry_indices_subset(id, &indices)
        .into_iter()
        .collect();
    let items: Vec<JsonValue> = entries
        .iter()
        .map(|entry| {
            json!({
                "index": entry.index,
                "name": entry.name,
                "size": entry.size,
                "is_image": entry.is_image,
                "width": entry.width,
                "height": entry.height,
                "mtime": entry.mtime,
                "is_favorite": favorite_indices.contains(&entry.index),
            })
        })
        .collect();
    Ok(json!({
        "items": items,
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
    }))
}

/// 压缩包目录：只解析中央目录列出全部文件，不解压。中央目录损坏或包未下载
/// 完整时，`ZipFile` 会尽量返回已解析到的条目，这里照原样返回并附错误说明。
async fn archive_listing(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    tokio::task::spawn_blocking(move || archive_listing_blocking(&state, id))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
}

fn archive_listing_blocking(state: &AppState, id: i64) -> ApiResult<Json<JsonValue>> {
    // 大包（几万张漫画）一次全量下发会把弹窗拖死，超过上限只给前 N 条，
    // 但计数仍然扫完整张中央目录。
    const MAX_ENTRIES: usize = 20000;
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    let path = PathBuf::from(&archive.path);
    if !path.is_file() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "压缩包文件不存在，可能已被移动或删除",
        ));
    }
    let zip = crate::zip_read::ZipFile::open(&path).map_err(|err| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "读取压缩包目录失败：{}",
                crate::scan::describe_zip_error(&path, &err)
            ),
        )
    })?;
    let mut entries: Vec<JsonValue> = Vec::new();
    let mut files = 0i64;
    let mut images = 0i64;
    let mut bytes = 0i64;
    let mut truncated = false;
    for entry in zip.entries() {
        if entry.is_dir || crate::scan::zip_name_is_junk(&entry.name) {
            continue;
        }
        files += 1;
        let size = entry.size.min(i64::MAX as u64) as i64;
        bytes = bytes.saturating_add(size);
        let ext = entry
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_image = crate::util::is_image_ext(&ext);
        if is_image {
            images += 1;
        }
        if entries.len() >= MAX_ENTRIES {
            truncated = true;
            continue;
        }
        entries.push(json!({
            "index": entry.index,
            "name": entry.name,
            "size": size,
            "mtime": entry.mtime,
            "is_image": is_image,
            "encrypted": entry.is_encrypted(),
        }));
    }
    Ok(Json(json!({
        "name": archive.name,
        "path": archive.path,
        "files": files,
        "images": images,
        "bytes": bytes,
        "truncated": truncated,
        "entries": entries,
    })))
}

async fn archive_cache_status(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    // 缓存状态要读 .ready/.stats，旧缓存还可能遍历目录；放到 blocking 池。
    let data = tokio::task::spawn_blocking(move || archive_cache_status_blocking(&state, id))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(data))
}

fn archive_cache_status_blocking(state: &AppState, id: i64) -> ApiResult<JsonValue> {
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    let info = archive_cache::cache_info(state, &archive);
    let progress = state.archive_progress_for(id);
    let error = progress
        .as_ref()
        .and_then(|progress| progress.error.clone());
    Ok(json!({
        "ready": info.ready,
        "cache": {
            "ready": info.ready,
            "path": util::path_string(&info.path),
            "files": info.files,
            "bytes": info.bytes,
        },
        "progress": progress,
        "error": error,
    }))
}

async fn archive_cover(State(state): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };

    // 封面只从预扫描/索引阶段写好的缓存读取。缓存缺失时直接返回 404，
    // 不在这里解压压缩包或重新生成封面，避免滚动书架时产生文件读取卡顿。
    let Some(cached) = cached_archive_cover(&state, &archive) else {
        // 只在状态可能为“已就绪/未知”时回写；已经是 0 就不必让每个
        // 缺失封面的 GET 都去抢写锁。
        if archive.cover_ready != 0 {
            let _ = state.db.set_archive_cover_ready(id, false);
        }
        let mut response = (StatusCode::NOT_FOUND, "封面缓存尚未生成").into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    };

    if let Ok(bytes) = tokio::fs::read(&cached).await {
        let mut response = Response::new(Body::from(bytes));
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400"),
        );
        return response;
    }

    let mut response = (StatusCode::NOT_FOUND, "封面缓存读取失败").into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn serve_archive_entry(
    state: &AppState,
    archive: &ArchiveFull,
    entry: &ArchiveEntryRow,
    download: bool,
    cache_control: &'static str,
) -> Response {
    let cached = archive_cache::entry_path(
        &archive_cache::cache_dir(state, archive),
        entry.idx,
        &entry.name,
    );
    let bytes = match tokio::fs::read(&cached).await {
        Ok(bytes) => Ok(bytes),
        Err(_) => {
            let path = archive.path.clone();
            let idx = entry.idx;
            match tokio::task::spawn_blocking(move || thumbs::read_zip_entry(&path, idx)).await {
                Ok(result) => result,
                Err(err) => Err(anyhow::anyhow!(err.to_string())),
            }
        }
    };
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(err) => return (StatusCode::NOT_FOUND, err.to_string()).into_response(),
    };
    let mime = mime_guess::from_path(&entry.name)
        .first_or_octet_stream()
        .to_string();
    let mut response = Response::new(Body::from(bytes));
    if let Ok(value) = HeaderValue::from_str(&mime) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control));
    if download {
        if let Ok(value) = HeaderValue::from_str(&util::content_disposition(&entry.name)) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
    }
    response
}

async fn archive_entry_thumb(
    State(state): State<AppState>,
    AxumPath((id, idx)): AxumPath<(i64, i64)>,
) -> Response {
    // 保留旧 URL 以免历史页面 404；新版本不再生成压缩包内页缩略图，
    // 这里直接返回原图，前端网格使用 /file 做懒加载。
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };
    let Some(entry) = state.db.archive_entry(id, idx) else {
        return (StatusCode::NOT_FOUND, "条目不存在").into_response();
    };
    if !entry.is_image {
        return (StatusCode::NOT_FOUND, "不是图片条目").into_response();
    }
    serve_archive_entry(&state, &archive, &entry, false, "private, max-age=3600").await
}

async fn archive_entry_file(
    State(state): State<AppState>,
    AxumPath((id, idx)): AxumPath<(i64, i64)>,
    Query(q): Query<FileQuery>,
) -> Response {
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };
    let Some(entry) = state.db.archive_entry(id, idx) else {
        return (StatusCode::NOT_FOUND, "条目不存在").into_response();
    };
    if !entry.is_image {
        return (StatusCode::NOT_FOUND, "不是图片条目").into_response();
    }
    serve_archive_entry(
        &state,
        &archive,
        &entry,
        q.dl.unwrap_or(0) == 1,
        "private, max-age=3600",
    )
    .await
}

fn archive_item_key(archive_id: i64, idx: i64) -> String {
    format!("archive:{}:{}", archive_id, idx)
}

fn remove_archive_favorite_copy(state: &AppState, path: &str) {
    if let Some(item) = state.db.media_by_path(path) {
        thumbs::drop_cache_for_key(state, &item.thumb_key);
    }
    let _ = state.db.remove_media_by_path(path);
    let _ = state.db.remove_media_name_alias(path);
    let _ = state.db.remove_favorite_original(path);
    let _ = std::fs::remove_file(path);
}

async fn set_archive_entry_favorite(
    State(state): State<AppState>,
    AxumPath((id, idx)): AxumPath<(i64, i64)>,
    Json(payload): Json<FavoritePayload>,
) -> ApiResult<Json<JsonValue>> {
    let st = state.clone();
    let (archive, entry, already_favorite) = run_db_blocking(st, move |state| {
        let Some(archive) = state.db.archive_by_id_read(id) else {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
        };
        let Some(entry) = state.db.archive_entry(id, idx) else {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "条目不存在"));
        };
        Ok((
            archive,
            entry,
            state.db.is_favorite(&archive_item_key(id, idx)),
        ))
    })
    .await?;
    if !entry.is_image {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "只有图片可以收藏"));
    }

    let key = archive_item_key(id, idx);
    if !payload.favorite {
        let key_for_remove = key.clone();
        run_db_blocking(state.clone(), move |state| {
            state.db.set_favorite(&key_for_remove, false)?;
            for copy_path in state.db.favorite_paths_for_original(&key_for_remove) {
                remove_archive_favorite_copy(state, &copy_path);
            }
            state.refresh_scan_counts();
            Ok(())
        })
        .await?;
        return Ok(Json(json!({"ok": true, "favorite": false})));
    }
    if already_favorite {
        return Ok(Json(json!({"ok": true, "favorite": true})));
    }

    let cfg = state.config();
    let folder = if cfg.favorite_dir.trim().is_empty() {
        "收藏".to_string()
    } else {
        cfg.favorite_dir.clone()
    };
    let dir = cfg.path(&state.base, &folder);
    let archive_path = archive.path.clone();
    let entry_idx = entry.idx;
    // 打开压缩包阅读页时通常已经把条目解压到缓存；收藏优先直接复制缓存，
    // 避免再从 ZIP 解压一遍大图，也避免和后台解压任务争抢同一个压缩包。
    let cached_path = archive_cache::entry_path(
        &archive_cache::cache_dir(&state, &archive),
        entry_idx,
        &entry.name,
    );
    let display_name = Path::new(&entry.name)
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| util::file_name(Path::new(&entry.name)));
    let favorite_name = display_name.clone();
    let st = state.clone();
    let copy = tokio::task::spawn_blocking(move || -> anyhow::Result<PathBuf> {
        std::fs::create_dir_all(&dir)?;
        let dest = unique_target(&dir, &favorite_name);
        let tmp = dest.with_extension(format!("{}.part", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let cached_ok = cached_path.is_file()
            && std::fs::metadata(&cached_path)
                .map(|meta| meta.len() > 0)
                .unwrap_or(false)
            && std::fs::copy(&cached_path, &tmp).is_ok();
        if !cached_ok {
            thumbs::extract_zip_entry(&archive_path, entry_idx, &tmp)?;
        }
        if let Err(err) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        let copy_path = util::path_string(&dest);
        if let Err(err) = st.db.set_media_name_alias(&copy_path, &favorite_name) {
            let _ = std::fs::remove_file(&dest);
            return Err(err);
        }
        if let Err(err) = scan::index_media_file(&st, &dest, "image", "favorite") {
            let _ = st.db.remove_media_name_alias(&copy_path);
            let _ = std::fs::remove_file(&dest);
            return Err(err);
        }
        Ok(dest)
    })
    .await
    .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
    .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    let copy_path = util::path_string(&copy);
    let key_for_db = key.clone();
    let copy_for_db = copy_path.clone();
    run_db_blocking(state, move |state| {
        if let Err(err) = state.db.set_favorite(&key_for_db, true) {
            remove_archive_favorite_copy(state, &copy_for_db);
            return Err(err.into());
        }
        if let Err(err) = state.db.set_favorite_original(&copy_for_db, &key_for_db) {
            let _ = state.db.set_favorite(&key_for_db, false);
            remove_archive_favorite_copy(state, &copy_for_db);
            return Err(err.into());
        }
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;

    Ok(Json(json!({
        "ok": true,
        "favorite": true,
        "copy": copy_path,
    })))
}

async fn move_archive_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<MoveArchivePayload>,
) -> ApiResult<Json<JsonValue>> {
    let st = state.clone();
    let archive = run_db_blocking(st, move |state| {
        state
            .db
            .archive_by_id_read(id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"))
    })
    .await?;

    let src = PathBuf::from(&archive.path);
    if !src.is_file() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "压缩包源文件不存在，无法移动",
        ));
    }

    // 目标可以是任意已存在的目录（不必在扫描根下）。移到扫描根外后，
    // 该压缩包下次整库扫描时会因不在扫描范围内而从书架移除，但文件本身保留。
    let target_dir = cfg_target_dir(&state, payload.path.trim())?;

    let name = archive.name.clone();
    let src_for_move = src.clone();
    // 程序自己移动压缩包：抑制源根与目标根的 watch，操作前后各一次覆盖跨盘 copy。
    let suppress_after = [src.clone(), target_dir.clone()];
    crate::watch::suppress_paths(&state, &suppress_after);
    let moved = tokio::task::spawn_blocking(move || move_into_dir(&src_for_move, &target_dir, &name))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
    crate::watch::suppress_paths(&state, &suppress_after);
    let new_path = util::path_string(&moved);
    let new_name = util::file_name(&moved);
    // 指纹里带路径，移动后按新路径重算，并把封面文件、解压缓存目录一起改名。
    // 这样索引、封面、阅读进度都原样保留，下一次扫描也不会把它当成“文件变了”
    // 而删封面、重置索引再重建一遍。
    let new_fingerprint = match std::fs::metadata(&moved) {
        Ok(meta) => {
            let size = meta.len() as i64;
            let (mtime, _) = crate::scan::file_mtime(&meta);
            util::sha256_hex(&format!("{}|{}|{}", new_path, size, mtime))
        }
        Err(err) => {
            eprintln!("警告: 移动后读取压缩包信息失败（{err}），将沿用旧指纹");
            archive.fingerprint.clone()
        }
    };

    let st = state.clone();
    let old_fingerprint = archive.fingerprint.clone();
    let old_name = archive.name.clone();
    let cover_entry = archive.cover_entry;
    let new_fingerprint_for_cache = new_fingerprint.clone();
    let new_name_for_cache = new_name.clone();
    let cache_migrated = tokio::task::spawn_blocking(move || {
        // 封面缓存路径是 covers/<key前两位>/<key>_cover.jpg，key 依赖指纹。
        if let Some(idx) = cover_entry.filter(|idx| *idx >= 0) {
            let old_cover = thumbs::archive_cover_path(&st, &old_fingerprint, idx);
            let new_cover = thumbs::archive_cover_path(&st, &new_fingerprint_for_cache, idx);
            if old_cover != new_cover && old_cover.is_file() {
                if let Some(parent) = new_cover.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::rename(&old_cover, &new_cover).is_ok() {
                    if let Some(parent) = old_cover.parent() {
                        let _ = std::fs::remove_dir(parent);
                    }
                }
            }
        }
        // 解压缓存目录名是「压缩包名称_指纹前8」，名称或指纹变了都要改名。
        let zip_root = st.config().zip_cache_root(&st.base);
        let old_dir = zip_root.join(crate::archive_cache::cache_dir_name(
            &old_name,
            &old_fingerprint,
        ));
        let new_dir = zip_root.join(crate::archive_cache::cache_dir_name(
            &new_name_for_cache,
            &new_fingerprint_for_cache,
        ));
        if old_dir != new_dir && old_dir.is_dir() {
            if let Some(parent) = new_dir.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(err) = std::fs::rename(&old_dir, &new_dir) {
                eprintln!("警告: 迁移压缩包解压缓存失败（{err}），下一次扫描会重新生成");
            }
        }
    })
    .await;
    if let Err(err) = cache_migrated {
        eprintln!("警告: 迁移压缩包缓存任务失败（{err}），下一次扫描会重新生成");
    }

    let st = state.clone();
    let new_path_for_db = new_path.clone();
    let new_name_for_db = new_name.clone();
    let new_fingerprint_for_db = new_fingerprint.clone();
    run_db_blocking(st, move |state| {
        state.db.set_archive_path(
            id,
            &new_path_for_db,
            &new_name_for_db,
            &new_fingerprint_for_db,
        )?;
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;

    Ok(Json(json!({
        "ok": true,
        "path": new_path,
        "name": new_name,
    })))
}

/// 把选择器返回的目标目录（绝对路径或以 base 开头的相对路径）解析为实际目录。
fn cfg_target_dir(state: &AppState, raw: &str) -> ApiResult<PathBuf> {
    if raw.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请选择目标目录"));
    }
    let path = state.config().path(state.base.as_ref(), raw);
    if !path.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "目标目录不存在或无法访问",
        ));
    }
    // 统一成系统规范的绝对路径，避免选择器返回的“/”与拼接的“\”混用，
    // 让 DB 里的 path 与扫描器写入的其它路径格式一致。
    let normalized = std::fs::canonicalize(&path).unwrap_or(path);
    #[cfg(windows)]
    {
        // canonicalize 在 Windows 上会加 \\?\ 前缀；scan_path_key 不认这个
        // 前缀，会导致扫描根归属判断失败。这里去掉它，保留普通绝对路径。
        let raw = util::path_string(&normalized);
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(normalized)
}

/// 把文件移动到目标目录；同名则自动加 (1)(2) 后缀，不覆盖已有文件。
fn move_into_dir(src: &Path, dir: &Path, name: &str) -> std::result::Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建目标目录失败: {e}"))?;
    let dest = unique_target(dir, name);
    if src == dest {
        return Err("目标位置与源文件相同".into());
    }
    if std::fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    // 跨盘符 rename 会失败，回退到复制 + 删除。
    std::fs::copy(src, &dest).map_err(|e| format!("移动文件失败: {e}"))?;
    std::fs::remove_file(src).map_err(|e| format!("移动后删除源文件失败: {e}"))?;
    Ok(dest)
}

async fn delete_archive_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };

    // 如果它正在解压缓存，先中止并等解压线程退出：否则删除目录与解压写入
    // 会互相重建，留下孤儿缓存；源压缩包也会因为句柄未释放而移动失败。
    let st = state.clone();
    let stop_id = id;
    let stopped = tokio::task::spawn_blocking(move || {
        archive_cache::cancel_pending_job(&st, stop_id, std::time::Duration::from_secs(20))
    })
    .await
    .map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("停止压缩包解压任务失败: {err}"),
        )
    })?;
    if !stopped {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "这个压缩包正在解压，暂时无法删除，请稍后再试",
        ));
    }

    let result = delete_archive_files(state.clone(), id, archive).await;
    // 删除流程结束（成功或失败）都要撤掉“禁止再排队”标记；
    // 失败时压缩包还在，下一次打开必须能重新解压。
    state.clear_archive_cache_cancel(id);
    result
}

/// 删除压缩包的缓存与索引：清缓存目录、源文件移到删除目录、移除数据库记录。
async fn delete_archive_files(
    state: AppState,
    id: i64,
    archive: ArchiveFull,
) -> ApiResult<Json<JsonValue>> {
    let st = state.clone();
    let cache_archive = archive.clone();
    let cache_bytes = tokio::task::spawn_blocking(move || {
        archive_cache::drop_archive_cache(&st, &cache_archive)
    })
    .await
    .map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("清理压缩包缓存失败: {err}"),
        )
    })?
    .map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("清理压缩包缓存失败: {err}"),
        )
    })?;

    let mut trash: Option<String> = None;
    let src = PathBuf::from(&archive.path);
    if src.is_file() {
        let cfg = state.config();
        let folder = if cfg.trash_dir.trim().is_empty() {
            "trash".to_string()
        } else {
            cfg.trash_dir.clone()
        };
        let dir = cfg.path(&state.base, &folder);
        let name = archive.name.clone();
        // 程序自己删除压缩包：抑制源根 watch，操作前后各一次覆盖跨盘 copy。
        let suppress_after = [src.clone()];
        crate::watch::suppress_paths(&state, &suppress_after);
        let moved = tokio::task::spawn_blocking(move || move_to_dir(&src, &dir, &name))
            .await
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err))?;
        crate::watch::suppress_paths(&state, &suppress_after);
        trash = Some(util::path_string(&moved));
    }

    let prefix = format!("archive:{}:", id);
    run_db_blocking(state.clone(), move |state| {
        state.db.delete_archive(id)?;
        state.db.remove_collection_items_prefix(&prefix)?;
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;
    // 解压任务的进度记录也一起丢掉，避免 id 复用时设置页显示旧状态。
    state.remove_archive_progress(id);
    Ok(Json(json!({"ok": true, "trash": trash, "cache_bytes": cache_bytes})))
}

async fn set_archive_progress(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<ProgressPayload>,
) -> ApiResult<Json<JsonValue>> {
    let index = payload.index.max(0);
    run_db_blocking(state, move |state| {
        if state.db.archive_by_id_read(id).is_none() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
        }
        state.db.set_progress(id, index)?;
        state.db.touch_recent(&format!("archive:{}", id));
        Ok(())
    })
    .await?;
    Ok(Json(json!({"ok": true, "last_index": index})))
}

fn ensure_cache_idle(state: &AppState) -> Result<(), ApiError> {
    let busy = state
        .scan
        .lock()
        .map(|status| status.running || status.queued > 0)
        .unwrap_or(true);
    if busy {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "扫描正在进行，请等扫描结束后再清理缓存",
        ));
    }
    Ok(())
}

/// 针对单个压缩包：它自己正在解压/排队时不能删它的缓存目录。
fn ensure_archive_cache_target_idle(state: &AppState, id: i64) -> Result<(), ApiError> {
    if state.archive_cache_active_id() == Some(id)
        || state
            .archive_progress_for(id)
            .is_some_and(|progress| progress.running || progress.queued)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "这个压缩包正在解压缓存，请等任务结束后再操作",
        ));
    }
    Ok(())
}

/// 针对整个压缩包缓存目录：还有解压任务在跑时不能整体清空。
fn ensure_archive_cache_all_idle(state: &AppState) -> Result<(), ApiError> {
    if state.archive_cache_active_id().is_some()
        || state
            .archive_cache_worker_running
            .load(std::sync::atomic::Ordering::Acquire)
        || state
            .archive_cache_queue
            .lock()
            .map(|queue| !queue.is_empty())
            .unwrap_or(true)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "压缩包正在解压缓存，请等任务结束后再清理",
        ));
    }
    Ok(())
}

fn ensure_db_idle(state: &AppState) -> Result<(), ApiError> {
    let busy = state
        .scan
        .lock()
        .map(|status| status.running || status.queued > 0)
        .unwrap_or(true);
    if busy {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "扫描正在进行，请等扫描结束后再优化数据库",
        ));
    }
    Ok(())
}

async fn archive_cache_drop(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    ensure_archive_cache_target_idle(&state, id)?;
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    let st = state.clone();
    let freed = tokio::task::spawn_blocking(move || archive_cache::drop_archive_cache(&st, &archive))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({
        "ok": true,
        "freed_bytes": freed,
    })))
}

/// 详情页读取失败或没有识别到图片时使用：删掉旧解压缓存和旧索引，
/// 下一次打开详情会重新读取压缩包目录并建立索引、重新解压。
async fn archive_reindex(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    let Some(archive) = state.db.archive_by_id_read(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    if state.archive_cache_active_id() == Some(id)
        || state
            .archive_progress_for(id)
            .is_some_and(|progress| progress.running || progress.queued)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "这个压缩包正在解压，请等待当前任务结束后再重新识别",
        ));
    }
    // 避免旧排队任务在重置索引后继续写入缓存。
    if let Ok(mut queue) = state.archive_cache_queue.lock() {
        queue.retain(|queued| *queued != id);
    }
    if let Ok(mut progress) = state.archive_progress.lock() {
        progress.remove(&id);
    }

    let st = state.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<u64> {
        let freed = archive_cache::drop_archive_cache(&st, &archive)?;
        st.db.reset_archive_index(id)?;
        Ok(freed)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let freed = result.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("重新识别压缩包失败：{e}"),
        )
    })?;
    Ok(Json(json!({
        "ok": true,
        "freed_bytes": freed,
    })))
}

async fn archive_cache_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    ensure_archive_cache_all_idle(&state)?;
    let st = state.clone();
    let freed = tokio::task::spawn_blocking(move || archive_cache::clear_all(&st))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let image = cached_cache_bytes(&state, CACHE_IMAGE_BYTES_META);
    store_cache_sizes(&state, image, 0);
    Ok(Json(json!({"ok": true, "freed_bytes": freed})))
}

async fn media_thumb(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(q): Query<ThumbQuery>,
    req: Request,
) -> Response {
    let width = q.w.map(|value| value.clamp(64, 2048));
    serve_thumb(state, id, false, width, req).await
}

async fn media_preview(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    req: Request,
) -> Response {
    serve_thumb(state, id, true, None, req).await
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value.split(',').any(|part| {
                let part = part.trim();
                part == "*" || part == etag || part.strip_prefix("W/") == Some(etag)
            })
        })
        .unwrap_or(false)
}

fn resolve_media_path(state: &AppState, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        return path;
    }
    let direct = state.base.join(&path);
    if direct.is_file() {
        return direct;
    }
    // 旧版本曾把收藏目录记录成 output\收藏\xxx 这样的相对路径；
    // 按配置里的实际目录名找到后缀，再拼到当前配置目录下。
    let cfg = state.config();
    for configured in [&cfg.favorite_dir, &cfg.groups_dir, &cfg.trash_dir] {
        if configured.trim().is_empty() {
            continue;
        }
        let dir = Path::new(configured);
        let Some(name) = dir.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let marker = format!("{name}\\");
        if let Some(index) = path.to_string_lossy().find(&marker) {
            let tail = &path.to_string_lossy()[index + marker.len()..];
            let candidate = dir.join(tail);
            if candidate.is_file() {
                return candidate;
            }
        }
        let marker = format!("{name}/");
        if let Some(index) = path.to_string_lossy().find(&marker) {
            let tail = &path.to_string_lossy()[index + marker.len()..];
            let candidate = dir.join(tail);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    direct
}

async fn serve_thumb(
    state: AppState,
    id: i64,
    preview: bool,
    width: Option<u32>,
    req: Request,
) -> Response {
    let Some(item) = state.db.media_by_id(id) else {
        return (StatusCode::NOT_FOUND, "媒体不存在").into_response();
    };
    let base_kind = if preview { "preview" } else { "grid" };
    // URL 参数可能被手改或来自旧前端；限制在合理范围，避免用超大尺寸命中错误缓存。
    let width = width.map(|value| value.clamp(64, 4096));
    let cfg = state.config();

    // 浏览期只读扫描期生成的缓存：命中即返回，未命中直接回退原图。
    // 这里刻意不调用 ensure_thumb —— 缩略图只允许在扫描阶段后台生成，
    // 避免滚动时解码原图阻塞请求、拖慢浏览。
    // 扫描期生成的是基础档（无宽度）；前端 srcset 会请求 320/640/1024，
    // 精确档缺失时退到基础档缩略图（仍远小于原图），避免浏览退化成加载原图。
    let path = thumbs::cached_thumb_path(&cfg, &state.base, &item, base_kind, width)
        .or_else(|| thumbs::cached_thumb_path(&cfg, &state.base, &item, base_kind, None));
    let Some(path) = path else {
        return serve_original_for_thumb(&state, &item, req).await;
    };

    let kind = match width {
        Some(value) => format!("{base_kind}-{value}"),
        None => base_kind.to_string(),
    };
    // 缓存键只包含源文件信息；渲染参数必须单独进入 ETag，否则改了缩略图
    // 宽度/预览宽度/JPEG 质量后，浏览器会继续用旧 ETag 命中旧图。
    let render_spec = thumbs::render_spec(&cfg);
    let etag = format!("\"{}-{}-{}\"", item.thumb_key, kind, render_spec);
    // 前端 URL 已带 thumb_key + render_spec；内容变化一定会换 URL，
    // 因此可以 immutable 长缓存，避免每次滚动都发条件请求。
    let cache_control = HeaderValue::from_static("private, max-age=31536000, immutable");
    let etag_value = HeaderValue::from_str(&etag).ok();

    if etag_matches(req.headers(), &etag) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, cache_control);
        if let Some(value) = etag_value {
            response.headers_mut().insert(header::ETAG, value);
        }
        return response;
    }

    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, cache_control);
            if let Some(value) = etag_value {
                response.headers_mut().insert(header::ETAG, value);
            }
            response
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

/// 缩略图未命中时的兜底：直接返回原图，保持浏览可用。
/// 复用 ServeFile 以支持 Range / MIME 类型，但不加 immutable 长缓存，
/// 避免扫描补齐缩略图后浏览器仍长期使用这份原图。
async fn serve_original_for_thumb(state: &AppState, item: &crate::db::MediaFull, req: Request) -> Response {
    let path = resolve_media_path(state, &item.path);
    if !path.is_file() {
        return (StatusCode::NOT_FOUND, "缩略图与原图均不存在").into_response();
    }
    let service = ServeFile::new(path);
    let resp = service
        .oneshot(req)
        .await
        .expect("ServeFile 不会失败");
    let mut response = resp.map(Body::new);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    response
}

async fn media_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(q): Query<FileQuery>,
    req: Request,
) -> Response {
    let Some(item) = state.db.media_by_id(id) else {
        return (StatusCode::NOT_FOUND, "媒体不存在").into_response();
    };
    let path = resolve_media_path(&state, &item.path);
    if !path.is_file() {
        return (StatusCode::NOT_FOUND, "文件不存在").into_response();
    }
    let service = ServeFile::new(path);
    let resp = service
        .oneshot(req)
        .await
        .expect("ServeFile 不会失败");
    let mut response = resp.map(Body::new);
    let download = q.dl.unwrap_or(0) == 1;
    let cache_control = if download {
        HeaderValue::from_static("private, no-store")
    } else if q.v.as_deref().is_some_and(|value| !value.is_empty()) {
        // 前端把 thumb_key 放进 URL；源文件变化时 URL 会变，可安全长缓存。
        HeaderValue::from_static("private, max-age=604800, immutable")
    } else {
        HeaderValue::from_static("private, max-age=3600")
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, cache_control);
    if download {
        if let Ok(value) = HeaderValue::from_str(&util::content_disposition(&item.name)) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
    }
    response
}

/// 返回实况图的视频：内嵌方案按 offset 从源文件切出，sidecar 方案直接读独立视频文件。
/// 视频通常几 MB，一次性返回即可；浏览器视频元素可正常播放。
async fn media_live_video(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let Some(info) = state.db.media_live_info(id) else {
        return (StatusCode::NOT_FOUND, "不是实况图").into_response();
    };

    // 独立文件方案（Apple / vivo 双文件）：视频路径已单独存库。
    if let Some(video_path) = info.video_path.as_ref() {
        let video_file = PathBuf::from(video_path);
        if !video_file.is_file() {
            return (StatusCode::NOT_FOUND, "实况视频文件不存在或已被移动").into_response();
        }
        let bytes = match tokio::fs::read(&video_file).await {
            Ok(bytes) => bytes,
            Err(err) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
            }
        };
        let mut response = Response::new(Body::from(bytes));
        let content_type = if video_file
            .extension()
            .map(|e| e.eq_ignore_ascii_case("mov"))
            .unwrap_or(false)
        {
            "video/quicktime"
        } else {
            "video/mp4"
        };
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type),
        );
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=604800, immutable"),
        );
        return response;
    }

    // 内嵌方案：从源文件偏移处切出视频字节。
    let full_path = resolve_media_path(&state, &info.path);
    let offset = info.video_offset;
    let len = info.video_len;
    let bytes = match tokio::task::spawn_blocking(move || {
        crate::live::read_video(&full_path, offset, len)
    })
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("video/mp4"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=604800, immutable"),
    );
    response
}

fn media_item_key(path: &str) -> String {
    format!("media:{}", path)
}

fn favorite_original_key_for_copy(state: &AppState, item: &MediaFull) -> Option<String> {
    if let Some(key) = state.db.favorite_original_key(&item.path) {
        return Some(key);
    }
    let conn = state.db.read();
    conn.query_row(
        "SELECT 'media:' || path FROM media
         WHERE source != 'favorite' AND name = ?1
         ORDER BY CASE WHEN path = ?2 THEN 0 ELSE 1 END, id
         LIMIT 1",
        rusqlite::params![item.name, item.path],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let safe = util::safe_file_name(name);
    let first = dir.join(&safe);
    if !first.exists() {
        return first;
    }
    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .map(|v| v.to_string_lossy().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "image".to_string());
    let ext = path
        .extension()
        .map(|v| format!(".{}", v.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..10000 {
        let candidate = dir.join(format!("{} ({}){}", stem, i, ext));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

fn copy_to_dir(src: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    if src.parent() == Some(dir) {
        return Ok(src.to_path_buf());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("创建收藏目录失败: {e}"))?;
    let dest = unique_target(dir, name);
    std::fs::copy(src, &dest).map_err(|e| format!("复制到收藏目录失败: {e}"))?;
    Ok(dest)
}

fn move_to_dir(src: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建删除目录失败: {e}"))?;
    let dest = unique_target(dir, name);
    if std::fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    std::fs::copy(src, &dest).map_err(|e| format!("移动到删除目录失败: {e}"))?;
    std::fs::remove_file(src).map_err(|e| format!("删除原文件失败: {e}"))?;
    Ok(dest)
}

/// 收藏/取消收藏的核心逻辑，供单条路由与批量端点共用（单一真相源）。
async fn apply_favorite(state: AppState, id: i64, favorite: bool) -> ApiResult<JsonValue> {
    let st = state.clone();
    let item = run_db_blocking(st, move |state| {
        state
            .db
            .media_by_id(id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "媒体不存在"))
    })
    .await?;
    if item.source == "favorite" {
        if favorite {
            return Ok(json!({"ok": true, "favorite": true}));
        }
        let item_for_remove = item.clone();
        run_db_blocking(state.clone(), move |state| {
            if let Some(original_key) = favorite_original_key_for_copy(state, &item_for_remove) {
                state.db.set_favorite(&original_key, false)?;
            }
            thumbs::drop_cache_for_key(state, &item_for_remove.thumb_key);
            let _ = state.db.remove_favorite_original(&item_for_remove.path);
            let _ = state.db.remove_media_name_alias(&item_for_remove.path);
            let _ = state.db.remove_media_by_path(&item_for_remove.path);
            let _ = std::fs::remove_file(&item_for_remove.path);
            state.refresh_scan_counts();
            Ok(())
        })
        .await?;
        return Ok(json!({"ok": true, "favorite": false}));
    }
    let key = media_item_key(&item.path);
    if !favorite {
        let key_for_remove = key.clone();
        run_db_blocking(state.clone(), move |state| {
            state.db.set_favorite(&key_for_remove, false)?;
            for copy_path in state.db.favorite_paths_for_original(&key_for_remove) {
                let _ = state.db.remove_media_name_alias(&copy_path);
                let _ = state.db.remove_media_by_path(&copy_path);
                let _ = state.db.remove_favorite_original(&copy_path);
                let _ = std::fs::remove_file(&copy_path);
            }
            state.refresh_scan_counts();
            Ok(())
        })
        .await?;
        return Ok(json!({"ok": true, "favorite": false}));
    }
    let key_for_check = key.clone();
    let favorite_exists = run_db_blocking(state.clone(), move |state| {
        Ok(state.db.is_favorite(&key_for_check))
    })
    .await?;
    if favorite_exists {
        return Ok(json!({"ok": true, "favorite": true, "copy": null}));
    }
    let src = PathBuf::from(&item.path);
    if !src.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "文件不存在"));
    }
    let cfg = state.config();
    let folder = if cfg.favorite_dir.trim().is_empty() {
        "收藏".to_string()
    } else {
        cfg.favorite_dir.clone()
    };
    let dir = cfg.path(&state.base, &folder);
    let name = item.name.clone();
    let copy = tokio::task::spawn_blocking(move || copy_to_dir(&src, &dir, &name))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let copy_path = util::path_string(&copy);
    let display_name = item.name.clone();
    let item_path = item.path.clone();
    let item_kind = item.kind.clone();
    let key_for_db = key.clone();
    let copy_for_db = copy.clone();
    let copy_path_for_db = copy_path.clone();
    run_db_blocking(state, move |state| -> ApiResult<()> {
        let cleanup_copy = |path: &str| {
            if path != item_path {
                let _ = std::fs::remove_file(&copy_for_db);
            }
        };
        if let Err(err) = state
            .db
            .set_media_name_alias(&copy_path_for_db, &display_name)
            .and_then(|_| state.db.update_media_name_by_path(&copy_path_for_db, &display_name))
        {
            cleanup_copy(&copy_path_for_db);
            let _ = state.db.remove_media_name_alias(&copy_path_for_db);
            return Err(err.into());
        }
        // 文件夹收藏和压缩包收藏一样，复制后立即进入媒体索引，收藏目录无需等下一次扫描。
        if let Err(err) = scan::index_media_file(state, &copy_for_db, &item_kind, "favorite") {
            cleanup_copy(&copy_path_for_db);
            let _ = state.db.remove_media_name_alias(&copy_path_for_db);
            let _ = state.db.remove_media_by_path(&copy_path_for_db);
            return Err(err.into());
        }
        if let Err(err) = state.db.set_favorite(&key_for_db, true) {
            cleanup_copy(&copy_path_for_db);
            let _ = state.db.remove_media_name_alias(&copy_path_for_db);
            let _ = state.db.remove_media_by_path(&copy_path_for_db);
            return Err(err.into());
        }
        if let Err(err) = state.db.set_favorite_original(&copy_path_for_db, &key_for_db) {
            let _ = state.db.set_favorite(&key_for_db, false);
            cleanup_copy(&copy_path_for_db);
            let _ = state.db.remove_media_name_alias(&copy_path_for_db);
            let _ = state.db.remove_media_by_path(&copy_path_for_db);
            return Err(err.into());
        }
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;
    Ok(json!({
        "ok": true,
        "favorite": true,
        "copy": copy_path,
    }))
}

async fn set_media_favorite(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<FavoritePayload>,
) -> ApiResult<Json<JsonValue>> {
    Ok(Json(apply_favorite(state, id, payload.favorite).await?))
}

/// 删除媒体（移动到删除目录）的核心逻辑，单条与批量共用。
async fn apply_delete(state: AppState, id: i64) -> ApiResult<JsonValue> {
    let Some(item) = state.db.media_by_id(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "媒体不存在"));
    };
    let src = PathBuf::from(&item.path);
    if !src.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "文件不存在"));
    }
    let cfg = state.config();
    let folder = if cfg.trash_dir.trim().is_empty() {
        "trash".to_string()
    } else {
        cfg.trash_dir.clone()
    };
    let dir = cfg.path(&state.base, &folder);
    let name = item.name.clone();
    // 程序自己删文件：抑制源根 watch，避免触发无谓的自动扫描。
    let suppress_after = [src.clone()];
    crate::watch::suppress_paths(&state, &suppress_after);
    let moved = tokio::task::spawn_blocking(move || move_to_dir(&src, &dir, &name))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    crate::watch::suppress_paths(&state, &suppress_after);
    let key = media_item_key(&item.path);
    let thumb_key = item.thumb_key.clone();
    run_db_blocking(state, move |state| {
        state.db.delete_media(id)?;
        state.db.remove_collection_items(&key)?;
        thumbs::drop_cache_for_key(state, &thumb_key);
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;
    Ok(json!({
        "ok": true,
        "trash": util::path_string(&moved),
    }))
}

async fn delete_media_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    Ok(Json(apply_delete(state, id).await?))
}

/// 移动媒体到指定目录的核心逻辑，只动主文件；实况的 companion 视频在缓存目录，
/// 扫描阶段会重建，不需要单独处理。
async fn apply_move(state: AppState, id: i64, target_raw: &str) -> ApiResult<JsonValue> {
    let item = state
        .db
        .media_by_id(id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "媒体不存在"))?;
    let src = PathBuf::from(&item.path);
    if !src.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "源文件不存在，无法移动"));
    }
    let target_dir = cfg_target_dir(&state, target_raw.trim())?;
    let name = item.name.clone();
    let name_for_db = name.clone();
    let name_for_resp = name.clone();
    let target_for_move = target_dir.clone();
    // 程序自己移动文件：抑制源根与目标根的 watch（同盘 rename 会同时改两处）。
    // 操作前后各抑制一次：跨盘 copy 大文件期间持续产生事件，收尾时再延一次窗口吞掉它们。
    let suppress_after = [src.clone(), target_dir.clone()];
    crate::watch::suppress_paths(&state, &suppress_after);
    let moved = tokio::task::spawn_blocking(move || move_to_dir(&src, &target_for_move, &name))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    crate::watch::suppress_paths(&state, &suppress_after);
    let new_path = util::path_string(&moved);
    let folder = Path::new(&new_path)
        .parent()
        .map(|p| util::path_string(p))
        .unwrap_or_default();
    let old_key = media_item_key(&item.path);
    let new_key = media_item_key(&new_path);
    let old_thumb_key = item.thumb_key.clone();
    // thumb_key 由「路径 + 大小 + 纳秒修改时间」算成，移动后必然换键。
    // 内容没变时把旧缩略图改名到新键，移动完立刻可用，不用等下一次扫描。
    let new_thumb_key = std::fs::metadata(&moved)
        .ok()
        .map(|meta| {
            let (_, mtime_ns) = crate::scan::file_mtime(&meta);
            crate::media::thumb_key(&new_path, meta.len() as i64, mtime_ns)
        })
        .unwrap_or_default();
    let st = state.clone();
    let old_thumb_for_cache = old_thumb_key.clone();
    let new_thumb_for_cache = new_thumb_key.clone();
    let thumb_key_for_db = tokio::task::spawn_blocking(move || {
        if !old_thumb_for_cache.is_empty() && old_thumb_for_cache == new_thumb_for_cache {
            return old_thumb_for_cache;
        }
        let moved_files =
            thumbs::rename_cache_for_key(&st, &old_thumb_for_cache, &new_thumb_for_cache);
        if moved_files > 0 {
            new_thumb_for_cache
        } else {
            // 没有可复用的缓存（例如原图模式从未生成，或时间戳变了）：
            // 清掉旧键并留空，交给下一次扫描重建。
            thumbs::drop_cache_for_key(&st, &old_thumb_for_cache);
            String::new()
        }
    })
    .await
    .unwrap_or_default();
    let new_path_for_db = new_path.clone();
    let folder_for_db = folder.clone();
    run_db_blocking(state, move |state| {
        state.db.set_media_path(
            id,
            &new_path_for_db,
            &folder_for_db,
            &name_for_db,
            &thumb_key_for_db,
        )?;
        state.db.rename_media_key(&old_key, &new_key)?;
        state.refresh_scan_counts();
        Ok(())
    })
    .await?;
    Ok(json!({ "ok": true, "path": new_path, "name": name_for_resp }))
}

#[derive(Debug, Deserialize)]
struct BatchMediaPayload {
    ids: Vec<i64>,
    action: String,
    #[serde(default)]
    path: Option<String>,
}

/// 批量操作：逐条复用单条核心逻辑，部分失败不回滚，返回成功数与失败明细。
async fn batch_media(
    State(state): State<AppState>,
    Json(payload): Json<BatchMediaPayload>,
) -> ApiResult<Json<JsonValue>> {
    const MAX_BATCH: usize = 500;
    if payload.ids.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "未选择任何图片"));
    }
    if payload.ids.len() > MAX_BATCH {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("一次最多处理 {MAX_BATCH} 项"),
        ));
    }
    let action = payload.action.trim();
    if !matches!(action, "favorite" | "unfavorite" | "delete" | "move") {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "不支持的批量操作"));
    }
    if action == "move" && payload.path.as_deref().unwrap_or("").trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请选择目标目录"));
    }
    let mut succeeded = 0usize;
    let mut failed: Vec<JsonValue> = Vec::new();
    for id in payload.ids {
        let result = match action {
            "favorite" => apply_favorite(state.clone(), id, true).await,
            "unfavorite" => apply_favorite(state.clone(), id, false).await,
            "delete" => apply_delete(state.clone(), id).await,
            "move" => apply_move(state.clone(), id, payload.path.as_deref().unwrap_or("")).await,
            _ => unreachable!(),
        };
        match result {
            Ok(_) => succeeded += 1,
            Err(e) => failed.push(json!({ "id": id, "message": e.message })),
        }
    }
    Ok(Json(json!({
        "ok": true,
        "succeeded": succeeded,
        "failed": failed
    })))
}

#[derive(Debug, Deserialize, Default)]
struct ScanStartPayload {
    path: Option<String>,
}

async fn scan_start(
    State(state): State<AppState>,
    Json(payload): Json<ScanStartPayload>,
) -> ApiResult<Json<JsonValue>> {
    if let Some(path) = payload.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        if !Path::new(path).is_dir() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("扫描目录不存在：{path}"),
            ));
        }
    }
    let started = scan::start_scan(&state, payload.path);
    if !started {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "扫描队列暂时不可用，请稍后重试",
        ));
    }
    Ok(Json(json!({"started": true, "status": scan::status(&state)})))
}

async fn scan_status(State(state): State<AppState>) -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (headers, Json(json!(scan::status(&state))))
}

/// 顶部扫描按钮使用：只返回进度判断字段，不包含队列和耗时明细。
async fn scan_summary(State(state): State<AppState>) -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (headers, Json(scan::summary(&state)))
}

async fn scan_cancel(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    let status = scan::status(&state);
    if status.phase == "cancelling" {
        return Ok(Json(json!({"ok": true, "status": status})));
    }
    if !scan::cancel_current(&state) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "当前没有正在运行的扫描；队列里的任务可以用「清空队列」取消",
        ));
    }
    Ok(Json(json!({"ok": true, "status": scan::status(&state)})))
}

/// 全部停止：结束当前扫描并清空队列。
async fn scan_cancel_all(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    if !scan::cancel_all(&state) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "当前没有正在运行或等待中的扫描",
        ));
    }
    Ok(Json(json!({"ok": true, "status": scan::status(&state)})))
}

async fn scan_queue_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    if !scan::clear_queue(&state) {
        return Err(ApiError::new(StatusCode::CONFLICT, "扫描队列已经是空的"));
    }
    Ok(Json(json!({"ok": true, "status": scan::status(&state)})))
}

async fn scan_queue_remove(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<u64>,
) -> ApiResult<Json<JsonValue>> {
    // 删不到不算错误：任务可能刚好被 worker 取走开始执行。
    scan::remove_queued(&state, id);
    Ok(Json(json!({"ok": true, "status": scan::status(&state)})))
}

/// 自动扫描的实时状态：每个根最近一次结果、下次尝试时间、磁盘占用、
/// 监听器情况。设置页用它解释“为什么现在还没扫”。
async fn auto_scan_state(State(state): State<AppState>) -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let mut payload = crate::auto_scan::state_snapshot(&state);
    payload["watch"] = crate::watch::snapshot(&state);
    (headers, Json(payload))
}

async fn update_check(State(state): State<AppState>) -> ApiResult<Json<crate::update::UpdateCheck>> {
    crate::update::check(&state)
        .await
        .map(Json)
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, format!("检查更新失败：{err:#}")))
}

async fn update_progress_status(
    State(state): State<AppState>,
) -> Json<crate::update::UpdateProgress> {
    Json(crate::update::progress(&state))
}

async fn update_apply(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    match crate::update::apply(&state).await {
        Ok(result) => Ok(Json(json!({
            "ok": true,
            "restarting": true,
            "version": result.version,
            "target": result.target,
        }))),
        Err(crate::update::UpdateError::Busy(message)) => {
            Err(ApiError::new(StatusCode::CONFLICT, message))
        }
        Err(crate::update::UpdateError::Unsupported(message)) => {
            Err(ApiError::new(StatusCode::BAD_REQUEST, message))
        }
        Err(crate::update::UpdateError::Failed(err)) => Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("更新失败：{err:#}"),
        )),
    }
}

async fn migrate_preview(
    State(state): State<AppState>,
    Json(payload): Json<MigratePreviewPayload>,
) -> ApiResult<Json<migrate::Preview>> {
    // 旧数据可能在外接盘/网络盘，探测数据库和缩略图目录是同步 IO。
    let preview = tokio::task::spawn_blocking(move || migrate_preview_blocking(state, payload))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))??;
    Ok(Json(preview))
}

fn migrate_preview_blocking(
    state: AppState,
    payload: MigratePreviewPayload,
) -> ApiResult<migrate::Preview> {
    let source = payload.source.trim();
    if source.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请选择旧数据文件夹或数据库文件",
        ));
    }
    let thumb_dir = payload
        .thumb_dir
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut preview = migrate::preview(Path::new(source), thumb_dir.as_deref())?;
    preview.target_base = state.base.display().to_string();
    if preview.databases.is_empty() {
        let detail = preview
            .notes
            .first()
            .map(|note| format!("；{note}"))
            .unwrap_or_default();
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("没有找到可识别的旧数据库{detail}"),
        ));
    }
    Ok(preview)
}

async fn migrate_start(
    State(state): State<AppState>,
    Json(payload): Json<MigrateStartPayload>,
) -> ApiResult<Json<migrate::Status>> {
    let source = payload.source.trim();
    if source.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请选择旧数据文件夹或数据库文件",
        ));
    }
    let path = PathBuf::from(source);
    if !path.exists() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("旧数据路径不存在: {}", path.display()),
        ));
    }
    let thumb_dir = payload
        .thumb_dir
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    if let Some(dir) = thumb_dir.as_deref() {
        if !dir.is_dir() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("旧缩略图目录不存在: {}", dir.display()),
            ));
        }
    }
    let target_base = payload
        .target
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|target| {
            if target.is_absolute() {
                target
            } else {
                state.base.as_ref().join(target)
            }
        })
        .unwrap_or_else(|| state.base.as_ref().clone());
    if target_base.exists() && !target_base.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("目标位置不是文件夹: {}", target_base.display()),
        ));
    }
    std::fs::create_dir_all(&target_base).map_err(|err| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("创建目标目录失败 {}: {err}", target_base.display()),
        )
    })?;
    {
        let status = state.migrate.lock().unwrap();
        if status.running {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "已有导入任务正在运行",
            ));
        }
    }
    let mut status = state.migrate.lock().unwrap();
    *status = migrate::Status {
        running: true,
        phase: "准备".into(),
        message: "正在准备导入…".into(),
        source: source.to_string(),
        target: target_base.display().to_string(),
        started_at: Some(util::now_local_string()),
        ..Default::default()
    };
    drop(status);

    let refresh_current = target_base == *state.base.as_ref();
    let options = migrate::Options {
        source: path,
        thumb_dir,
        keep_missing: payload.keep_missing.unwrap_or(false),
        move_thumbnails: payload.move_thumbnails.unwrap_or(true),
        merge_scan_roots: !refresh_current,
    };
    let state_for_task = state.clone();
    std::thread::spawn(move || {
        let result = migrate::run(
            &target_base,
            &options,
            &state_for_task.migrate,
        );
        let mut status = state_for_task.migrate.lock().unwrap();
        status.running = false;
        status.finished_at = Some(util::now_local_string());
        match result {
            Ok(stats) => {
                status.phase = "完成".into();
                status.message = format!(
                    "新增 {} 条，已存在 {} 条，跳过不存在 {} 条，移动缩略图 {} 张{}{}。",
                    stats.media_imported,
                    stats.media_existing,
                    stats.media_missing,
                    stats.thumbs_moved,
                    if stats.thumbs_failed > 0 {
                        format!("，缩略图失败 {} 张", stats.thumbs_failed)
                    } else {
                        String::new()
                    },
                    if stats.notes.is_empty() {
                        String::new()
                    } else {
                        format!("，{} 条提示", stats.notes.len())
                    }
                );
                status.stats = stats;
            }
            Err(err) => {
                status.phase = "失败".into();
                status.error = Some(format!("{err:#}"));
                status.message = "导入失败，请查看错误信息。".into();
            }
        }
        drop(status);
        if refresh_current {
            state_for_task.refresh_scan_counts();
        }
    });

    Ok(Json(state.migrate.lock().unwrap().clone()))
}

async fn migrate_status(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.migrate.lock().unwrap().clone())
}

fn settings_view(state: &AppState) -> SettingsView {
    let cfg = state.config();
    let ffmpeg = state.ffmpeg_path();
    let version = state.ffmpeg_version();
    let cache_root = cfg.cache_dir.trim_end_matches(['\\', '/']);
    let thumb_cache_dir = if cfg.thumb_cache_dir.trim().is_empty() {
        format!("{cache_root}/thumbs")
    } else {
        cfg.thumb_cache_dir.clone()
    };
    let zip_cache_dir = if cfg.zip_cache_dir.trim().is_empty() {
        format!("{cache_root}/archives")
    } else {
        cfg.zip_cache_dir.clone()
    };
    let scan_root_options = cfg
        .scan_roots
        .iter()
        .map(|root| {
            let option = cfg.scan_options_for(Path::new(root));
            ScanRootOption {
                path: root.clone(),
                photos: option.photos,
                archives: option.archives,
                auto: option.auto.clone(),
            }
        })
        .collect();
    SettingsView {
        host: cfg.host,
        port: cfg.port,
        scan_roots: cfg.scan_roots,
        scan_root_options,
        scan_photos: cfg.scan_photos,
        scan_archives: cfg.scan_archives,
        page_size: cfg.page_size,
        sort_key: cfg.sort_key,
        sort_dir: cfg.sort_dir,
        gallery_image_mode: cfg.gallery_image_mode,
        image_layout: cfg.image_layout,
        grid_gap: cfg.grid_gap,
        grid_radius: cfg.grid_radius,
        slideshow_interval_ms: cfg.slideshow_interval_ms,
        slideshow_animation: cfg.slideshow_animation,
        thumb_size: cfg.thumb_size,
        preview_size: cfg.preview_size,
        thumb_quality: cfg.thumb_quality,
        detail_show_original: cfg.detail_show_original,
        scan_threads: cfg.scan_threads,
        thumb_cache_dir,
        zip_cache_dir,
        trash_dir: cfg.trash_dir,
        favorite_dir: cfg.favorite_dir,
        ffmpeg_path: ffmpeg
            .as_ref()
            .map(|p| util::path_string(p))
            .unwrap_or(cfg.ffmpeg_path),
        ffmpeg_version: version,
        has_ffmpeg: ffmpeg.is_some(),
        password_required: !cfg.password.is_empty(),
        autostart: cfg.autostart,
        close_to_tray: cfg.close_to_tray,
        start_minimized: cfg.start_minimized,
        update_check: cfg.update_check,
        show_file_name: cfg.show_file_name,
        show_file_size: cfg.show_file_size,
        show_dimensions: cfg.show_dimensions,
        show_taken_at: cfg.show_taken_at,
        show_folder: cfg.show_folder,
        lightbox_show_file_name: cfg.lightbox_show_file_name,
        lightbox_show_file_size: cfg.lightbox_show_file_size,
        lightbox_show_dimensions: cfg.lightbox_show_dimensions,
        lightbox_show_taken_at: cfg.lightbox_show_taken_at,
        lightbox_show_created_at: cfg.lightbox_show_created_at,
        lightbox_show_folder: cfg.lightbox_show_folder,
        scan_time_policy: cfg.scan_time_policy.clone(),
        scan_disk_threshold: cfg.scan_disk_threshold,
        watch_quiet_secs: cfg.watch_quiet_secs,
        min_media_size_kb: cfg.min_media_size_kb,
        version: state.version,
    }
}

async fn fs_list(
    State(state): State<AppState>,
    Query(query): Query<FsListQuery>,
) -> ApiResult<Json<JsonValue>> {
    // 目录可能位于网络盘或休眠磁盘，read_dir/is_dir 会同步阻塞；
    // 放进 blocking 池，避免目录选择器把 tokio worker 卡住。
    tokio::task::spawn_blocking(move || fs_list_blocking(state, query))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
}

#[cfg(windows)]
fn windows_drive_roots() -> Vec<PathBuf> {
    // 盘符每次现查：外接盘、映射网络盘、光驱会随时插拔或挂载。
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    let mut roots = Vec::new();
    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root = PathBuf::from(format!("{}:\\", letter));
        // 未就绪的驱动器（空光驱、已拔出的 U 盘、断开的网络盘）不进快捷列表。
        if root.is_dir() {
            roots.push(root);
        }
    }
    roots
}

fn fs_list_blocking(state: AppState, query: FsListQuery) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let raw = query.path.unwrap_or_default();
    let requested = if raw.trim().is_empty() {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| state.base.as_ref().clone())
    } else {
        cfg.path(state.base.as_ref(), raw.trim())
    };
    if !requested.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "目录不存在或无法访问",
        ));
    }
    let path = requested;
    let mut dirs: Vec<JsonValue> = Vec::new();
    let reader = std::fs::read_dir(&path).map_err(|err| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("无法读取目录: {}", err),
        )
    })?;
    for entry in reader.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let child = entry.path();
        dirs.push(json!({
            "name": entry.file_name().to_string_lossy(),
            "path": util::path_string(&child),
        }));
        if dirs.len() >= 1000 {
            break;
        }
    }
    dirs.sort_by(|a, b| {
        let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        an.to_lowercase().cmp(&bn.to_lowercase())
    });

    let mut roots: Vec<(String, String)> = Vec::new();
    let mut add_root = |p: PathBuf| {
        if !p.is_dir() {
            return;
        }
        let value = util::path_string(&p);
        if roots.iter().any(|(_, existing)| existing.eq_ignore_ascii_case(&value)) {
            return;
        }
        let name = if value.len() == 3 && value.as_bytes()[1] == b':' {
            value[..2].to_string()
        } else {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| value.clone())
        };
        roots.push((name, value));
    };
    #[cfg(windows)]
    {
        for drive in windows_drive_roots() {
            add_root(drive);
        }
        if let Some(root) = path.ancestors().last() {
            add_root(root.to_path_buf());
        }
    }
    #[cfg(not(windows))]
    {
        add_root(PathBuf::from("/"));
        if let Some(root) = path.ancestors().last() {
            add_root(root.to_path_buf());
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        add_root(home);
    }
    roots.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    let root_json: Vec<JsonValue> = roots
        .into_iter()
        .map(|(name, path)| json!({ "name": name, "path": path }))
        .collect();

    Ok(Json(json!({
        "path": util::path_string(&path),
        "parent": path.parent().map(util::path_string),
        "roots": root_json,
        "dirs": dirs,
    })))
}

fn same_scan_path(a: &str, b: &str) -> bool {
    // 统一走 clean_path：既去不可见字符，也抹平尾随分隔符与大小写差异。
    crate::config::scan_path_key_for_compare(a) == crate::config::scan_path_key_for_compare(b)
}

async fn get_settings(State(state): State<AppState>) -> impl IntoResponse {
    Json(settings_view(&state))
}

async fn put_settings(
    State(state): State<AppState>,
    Json(payload): Json<SettingsUpdate>,
) -> ApiResult<Json<JsonValue>> {
    let mut cfg = state.config();
    let old_cfg = cfg.clone();
    let old_render_spec = thumbs::render_spec(&cfg);
    let old_host = cfg.host.clone();
    let old_port = cfg.port;
    let old_password = cfg.password.clone();
    let mut restart = false;
    let mut password_changed = false;

    if let Some(host) = payload.host {
        if !host.trim().is_empty() && host != cfg.host {
            cfg.host = host;
            restart = true;
        }
    }
    if let Some(port) = payload.port {
        if port > 0 && port != cfg.port {
            cfg.port = port;
            restart = true;
        }
    }
    if let Some(password) = payload.password {
        if password != cfg.password {
            cfg.password = password;
            password_changed = true;
        }
    }
    let mut invalid_roots: Vec<JsonValue> = Vec::new();
    if let Some(roots) = payload.scan_roots {
        let mut cleaned: Vec<String> = Vec::new();
        for root in roots {
            // 清洗不可见字符与尾随分隔符：地址栏复制出来的路径常带零宽空格，
            // 按字面判断会“明明存在却说不存在”。
            let trimmed = crate::config::clean_path(&root);
            if trimmed.is_empty() {
                continue;
            }
            if !cleaned
                .iter()
                .any(|r: &String| same_scan_path(r, &trimmed))
            {
                cleaned.push(trimmed.clone());
            }
            // 目录暂时不可用（移动盘未插、网络盘未连）不再阻塞保存：
            // 记入 invalid_roots 交给前端逐条标红，可用性在扫描时再判断。
            if !Path::new(&trimmed).is_dir() {
                invalid_roots.push(json!({
                    "path": trimmed,
                    "reason": "目录不存在或不可访问",
                }));
            }
        }
        cfg.scan_roots = cleaned;
    }
    if let Some(v) = payload.scan_photos {
        cfg.scan_photos = v;
    }
    if let Some(v) = payload.scan_archives {
        cfg.scan_archives = v;
    }
    let input_root_options = payload.scan_root_options.unwrap_or_default();
    if !input_root_options.is_empty() {
        for option in &input_root_options {
            if !cfg
                .scan_roots
                .iter()
                .any(|root| same_scan_path(root, &option.path))
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("扫描内容对应的目录不在扫描目录中: {}", option.path),
                ));
            }
            if !option.photos && !option.archives {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "目录至少需要保留“照片/视频”或“压缩包”中的一项: {}",
                        option.path
                    ),
                ));
            }
        }
    }
    let mut next_root_options = Vec::new();
    for root in &cfg.scan_roots {
        let supplied = input_root_options
            .iter()
            .find(|option| same_scan_path(root, &option.path));
        let existing = cfg
            .scan_root_options
            .iter()
            .find(|option| same_scan_path(root, &option.path));
        next_root_options.push(ScanRootOption {
            path: root.clone(),
            photos: supplied
                .map(|option| option.photos)
                .or_else(|| existing.map(|option| option.photos))
                .unwrap_or(cfg.scan_photos),
            archives: supplied
                .map(|option| option.archives)
                .or_else(|| existing.map(|option| option.archives))
                .unwrap_or(cfg.scan_archives),
            auto: supplied
                .map(|option| option.auto.clone())
                .or_else(|| existing.map(|option| option.auto.clone()))
                .unwrap_or_default(),
        });
    }
    cfg.scan_root_options = next_root_options;
    // 收敛前端提交：旧 daily_times 迁移到 schedules，校验周期/时刻、去重上限。
    cfg.normalize_auto_rules();
    for option in &mut cfg.scan_root_options {
        option.auto.schedules.truncate(16);
    }
    if let Some(v) = payload.page_size {
        cfg.page_size = v.clamp(10, 500);
    }
    if let Some(v) = payload.sort_key {
        let value = v.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "mtime" | "created_at" | "name" | "size") {
            cfg.sort_key = value;
        } else if value == "taken_at" {
            // 旧配置里的拍摄时间排序统一回落到修改时间。
            cfg.sort_key = "mtime".into();
        }
    }
    if let Some(v) = payload.sort_dir {
        let value = v.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "asc" | "desc") {
            cfg.sort_dir = value;
        }
    }
    if let Some(v) = payload.gallery_image_mode {
        let value = v.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "thumb" | "original") {
            cfg.gallery_image_mode = value;
        }
    }
    if let Some(v) = payload.image_layout {
        let value = v.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "masonry" | "crop" | "contain" | "justified") {
            cfg.image_layout = value;
        }
    }
    // 图片间距：上限 200px 防止误输入把布局撑坏；0 表示无间距。
    if let Some(v) = payload.grid_gap {
        cfg.grid_gap = v.min(200);
    }
    // 图片圆角：0 为直角，上限 48px 防止卡片变成胶囊。
    if let Some(v) = payload.grid_radius {
        cfg.grid_radius = v.min(48);
    }
    if let Some(v) = payload.slideshow_interval_ms {
        cfg.slideshow_interval_ms = v.clamp(300, 3_600_000);
    }
    if let Some(v) = payload.slideshow_animation {
        let value = v.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "none" | "fade") {
            cfg.slideshow_animation = value;
        }
    }
    if let Some(v) = payload.thumb_size {
        cfg.thumb_size = v.clamp(240, 2048);
    }
    if let Some(v) = payload.preview_size {
        cfg.preview_size = v.clamp(640, 4096);
    }
    if let Some(v) = payload.thumb_quality {
        cfg.thumb_quality = v.clamp(50, 95);
    }
    if let Some(v) = payload.detail_show_original {
        cfg.detail_show_original = v;
    }
    if let Some(v) = payload.scan_threads {
        cfg.scan_threads = v.clamp(1, 16);
    }
    if let Some(v) = payload.thumb_cache_dir {
        cfg.thumb_cache_dir = v.trim().to_string();
    }
    if let Some(v) = payload.zip_cache_dir {
        cfg.zip_cache_dir = v.trim().to_string();
    }
    if let Some(v) = payload.trash_dir {
        cfg.trash_dir = if v.trim().is_empty() {
            "trash".to_string()
        } else {
            v.trim().to_string()
        };
    }
    if let Some(v) = payload.favorite_dir {
        cfg.favorite_dir = if v.trim().is_empty() {
            "收藏".to_string()
        } else {
            v.trim().to_string()
        };
    }
    if let Some(v) = payload.ffmpeg_path {
        cfg.ffmpeg_path = v;
    }
    if let Some(v) = payload.autostart {
        cfg.autostart = v;
    }
    if let Some(v) = payload.close_to_tray {
        cfg.close_to_tray = v;
    }
    if let Some(v) = payload.start_minimized {
        cfg.start_minimized = v;
    }
    if let Some(v) = payload.update_check {
        let value = v.trim().to_ascii_lowercase();
        if !matches!(value.as_str(), "never" | "startup" | "daily" | "weekly") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "更新检查频率只能是 never、startup、daily 或 weekly",
            ));
        }
        cfg.update_check = value;
    }
    if let Some(v) = payload.show_file_name {
        cfg.show_file_name = v;
    }
    if let Some(v) = payload.show_file_size {
        cfg.show_file_size = v;
    }
    if let Some(v) = payload.show_dimensions {
        cfg.show_dimensions = v;
    }
    if let Some(v) = payload.show_taken_at {
        cfg.show_taken_at = v;
    }
    if let Some(v) = payload.show_folder {
        cfg.show_folder = v;
    }
    if let Some(v) = payload.lightbox_show_file_name {
        cfg.lightbox_show_file_name = v;
    }
    if let Some(v) = payload.lightbox_show_file_size {
        cfg.lightbox_show_file_size = v;
    }
    if let Some(v) = payload.lightbox_show_dimensions {
        cfg.lightbox_show_dimensions = v;
    }
    if let Some(v) = payload.lightbox_show_taken_at {
        cfg.lightbox_show_taken_at = v;
    }
    if let Some(v) = payload.lightbox_show_created_at {
        cfg.lightbox_show_created_at = v;
    }
    if let Some(v) = payload.lightbox_show_folder {
        cfg.lightbox_show_folder = v;
    }
    if let Some(mut policy) = payload.scan_time_policy {
        let normalize = |list: Vec<String>| -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for item in list {
                let value = item.trim().to_string();
                if value.is_empty() || out.contains(&value) {
                    continue;
                }
                out.push(value);
                if out.len() >= 4 {
                    break;
                }
            }
            out
        };
        policy.allow = normalize(policy.allow);
        policy.deny = normalize(policy.deny);
        let mut bad = crate::auto_scan::invalid_windows(&policy.allow);
        bad.extend(crate::auto_scan::invalid_windows(&policy.deny));
        if !bad.is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("时段格式应为 HH:MM-HH:MM：{}", bad.join("、")),
            ));
        }
        cfg.scan_time_policy = policy;
    }
    if let Some(v) = payload.scan_disk_threshold {
        cfg.scan_disk_threshold = v.clamp(0, 100);
    }
    if let Some(v) = payload.watch_quiet_secs {
        cfg.watch_quiet_secs = crate::config::clamp_watch_quiet_secs(v);
    }
    if let Some(v) = payload.min_media_size_kb {
        cfg.min_media_size_kb = crate::config::clamp_min_media_size_kb(v);
    }

    cfg.ensure_dirs(&state.base)?;
    cfg.save(&state.base)?;
    let detected = detect_ffmpeg(&cfg);
    let detected_version = detected
        .as_deref()
        .and_then(|path| ffmpeg_cached_version(&state.db, path));
    *state.config.write().unwrap() = cfg.clone();
    // 规则刚变：立刻重算每个目录的“下次尝试”，别等下一个 30 秒 tick。
    crate::auto_scan::refresh_after_config_change(&state);
    state.set_ffmpeg(detected, detected_version);

    // 逐目录扫描内容是“当前可见内容”的一部分：关闭照片/视频或压缩包扫描后，
    // 立即移除旧索引，避免设置页保存后图库仍显示已排除的文件。
    // 清理可能涉及大量文件和目录扫描，放进 blocking 池，避免卡住 async worker。
    let (scan_scope_pruned_media, scan_scope_pruned_archives) = {
        let st = state.clone();
        let old = old_cfg.clone();
        let new = cfg.clone();
        match tokio::task::spawn_blocking(move || scan::purge_scope_changes(&st, &old, &new)).await
        {
            Ok(result) => result,
            Err(err) => {
                eprintln!("警告: 清理失效索引失败: {err}");
                (0, 0)
            }
        }
    };

    let render_changed = old_render_spec != thumbs::render_spec(&cfg);
    let mut thumb_cache_cleared = false;
    let mut thumb_cache_error: Option<String> = None;
    if render_changed {
        let status = scan::status(&state);
        let scan_busy = status.running || status.queued > 0 || status.phase == "queued";
        if scan_busy {
            thumb_cache_error =
                Some("扫描正在进行，旧缩略图缓存会在下次整库扫描时自动清理".to_string());
        } else {
            let st = state.clone();
            match tokio::task::spawn_blocking(move || thumbs::clear_image_cache(&st)).await {
                Ok(Ok(_)) => {
                    let _ = state
                        .db
                        .set_meta("thumb_render_spec", &thumbs::render_spec(&state.config()));
                    let _ = state.db.set_meta("cache_image_bytes", "0");
                    let _ = state
                        .db
                        .set_meta("cache_measured_at", &util::now_local_string());
                    thumb_cache_cleared = true;
                }
                Ok(Err(err)) => thumb_cache_error = Some(err.to_string()),
                Err(err) => thumb_cache_error = Some(err.to_string()),
            }
        }
    }

    let _ = (old_host, old_port, old_password);
    Ok(Json(json!({
        "ok": true,
        "restart_required": restart,
        "password_changed": password_changed,
        "thumb_render_changed": render_changed,
        "thumb_cache_cleared": thumb_cache_cleared,
        "thumb_cache_error": thumb_cache_error,
        "scan_scope_pruned_media": scan_scope_pruned_media,
        "scan_scope_pruned_archives": scan_scope_pruned_archives,
        "invalid_roots": invalid_roots,
        "settings": settings_view(&state),
    })))
}

async fn ffmpeg_test(
    State(state): State<AppState>,
    Json(payload): Json<FfmpegPayload>,
) -> ApiResult<Json<JsonValue>> {
    // 首次校验未缓存的 ffmpeg 会执行 -version 子进程；不能直接跑在 async worker。
    tokio::task::spawn_blocking(move || ffmpeg_test_blocking(state, payload))
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
}

fn ffmpeg_test_blocking(state: AppState, payload: FfmpegPayload) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let candidate = payload
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            if cfg.ffmpeg_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(&cfg.ffmpeg_path))
            }
        })
        .or_else(|| state.ffmpeg_path())
        .or_else(|| detect_ffmpeg(&cfg));
    let Some(path) = candidate else {
        return Ok(Json(json!({
            "ok": false,
            "message": "未找到 ffmpeg，请选择 ffmpeg.exe 或安装到 PATH",
            "path": "",
            "version": null,
        })));
    };
    if !path.is_file() {
        return Ok(Json(json!({
            "ok": false,
            "message": format!("文件不存在: {}", path.display()),
            "path": util::path_string(&path),
            "version": null,
        })));
    }
    let version = ffmpeg_cached_version(&state.db, &path);
    Ok(Json(json!({
        "ok": version.is_some(),
        "message": version.as_deref().unwrap_or("无法执行 ffmpeg -version"),
        "path": util::path_string(&path),
        "version": version,
    })))
}

const CACHE_IMAGE_BYTES_META: &str = "cache_image_bytes";
const CACHE_ARCHIVE_BYTES_META: &str = "cache_archive_bytes";
const CACHE_MEASURED_AT_META: &str = "cache_measured_at";
const DB_STATS_FILE_BYTES_META: &str = "db_stats_file_bytes";
const DB_STATS_FREE_BYTES_META: &str = "db_stats_free_bytes";
const DB_STATS_PAGE_SIZE_META: &str = "db_stats_page_size";
const DB_STATS_PAGE_COUNT_META: &str = "db_stats_page_count";
const DB_STATS_FREELIST_COUNT_META: &str = "db_stats_freelist_count";
const DB_STATS_MEDIA_COUNT_META: &str = "db_stats_media_count";
const DB_STATS_MEASURED_AT_META: &str = "db_stats_measured_at";

fn meta_u64(meta: &HashMap<String, String>, key: &str) -> u64 {
    meta.get(key)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn meta_i64(meta: &HashMap<String, String>, key: &str) -> i64 {
    meta.get(key)
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

fn cached_cache_bytes(state: &AppState, key: &str) -> u64 {
    state
        .db
        .get_meta(key)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn store_cache_sizes(state: &AppState, image: u64, archive: u64) {
    let _ = state.db.set_meta(CACHE_IMAGE_BYTES_META, &image.to_string());
    let _ = state
        .db
        .set_meta(CACHE_ARCHIVE_BYTES_META, &archive.to_string());
    let _ = state
        .db
        .set_meta(CACHE_MEASURED_AT_META, &util::now_local_string());
}

fn cache_info_json(state: &AppState) -> JsonValue {
    let meta = state.db.get_meta_many(&[
        CACHE_IMAGE_BYTES_META,
        CACHE_ARCHIVE_BYTES_META,
        CACHE_MEASURED_AT_META,
        DB_STATS_FILE_BYTES_META,
        DB_STATS_FREE_BYTES_META,
        DB_STATS_PAGE_SIZE_META,
        DB_STATS_PAGE_COUNT_META,
        DB_STATS_FREELIST_COUNT_META,
        DB_STATS_MEDIA_COUNT_META,
        DB_STATS_MEASURED_AT_META,
    ]);
    let image = meta_u64(&meta, CACHE_IMAGE_BYTES_META);
    let archive = meta_u64(&meta, CACHE_ARCHIVE_BYTES_META);
    let total = image.saturating_add(archive);
    let measured_at = meta
        .get(CACHE_MEASURED_AT_META)
        .filter(|value| !value.trim().is_empty())
        .cloned();
    json!({
        "thumb_bytes": total,
        "thumb_mb": mb(total),
        "image_bytes": image,
        "image_mb": mb(image),
        "archive_bytes": archive,
        "archive_mb": mb(archive),
        // 只有统计过一次才展示数字，避免把“未统计”误显示成 0 MB。
        "known": measured_at.is_some(),
        "measured_at": measured_at,
        // 数据库大小同样不在设置页请求时实时查询，只返回上次统计值。
        "db": cached_db_stats_from_meta(&meta),
    })
}

fn cached_db_stats_from_meta(meta: &HashMap<String, String>) -> JsonValue {
    let Some(measured_at) = meta
        .get(DB_STATS_MEASURED_AT_META)
        .filter(|value| !value.trim().is_empty())
        .cloned()
    else {
        return JsonValue::Null;
    };
    let file_bytes = meta_u64(meta, DB_STATS_FILE_BYTES_META);
    let free_bytes = meta_u64(meta, DB_STATS_FREE_BYTES_META);
    json!({
        "file_bytes": file_bytes,
        "file_mb": mb(file_bytes),
        "free_bytes": free_bytes,
        "free_mb": mb(free_bytes),
        "page_size": meta_i64(meta, DB_STATS_PAGE_SIZE_META),
        "page_count": meta_i64(meta, DB_STATS_PAGE_COUNT_META),
        "freelist_count": meta_i64(meta, DB_STATS_FREELIST_COUNT_META),
        "media_count": meta_i64(meta, DB_STATS_MEDIA_COUNT_META),
        "known": true,
        "measured_at": measured_at,
    })
}
fn store_db_stats(state: &AppState, stats: &DbStats) {
    let _ = state
        .db
        .set_meta(DB_STATS_FILE_BYTES_META, &stats.file_bytes.to_string());
    let _ = state
        .db
        .set_meta(DB_STATS_FREE_BYTES_META, &stats.free_bytes.to_string());
    let _ = state
        .db
        .set_meta(DB_STATS_PAGE_SIZE_META, &stats.page_size.to_string());
    let _ = state
        .db
        .set_meta(DB_STATS_PAGE_COUNT_META, &stats.page_count.to_string());
    let _ = state.db.set_meta(
        DB_STATS_FREELIST_COUNT_META,
        &stats.freelist_count.to_string(),
    );
    let _ = state
        .db
        .set_meta(DB_STATS_MEDIA_COUNT_META, &stats.media_count.to_string());
    let _ = state
        .db
        .set_meta(DB_STATS_MEASURED_AT_META, &util::now_local_string());
}

fn cached_db_stats_json(state: &AppState) -> JsonValue {
    let meta = state.db.get_meta_many(&[
        DB_STATS_FILE_BYTES_META,
        DB_STATS_FREE_BYTES_META,
        DB_STATS_PAGE_SIZE_META,
        DB_STATS_PAGE_COUNT_META,
        DB_STATS_FREELIST_COUNT_META,
        DB_STATS_MEDIA_COUNT_META,
        DB_STATS_MEASURED_AT_META,
    ]);
    cached_db_stats_from_meta(&meta)
}

async fn cache_info(State(state): State<AppState>) -> impl IntoResponse {
    // 只返回上次统计结果，不在每次打开设置页时遍历缓存目录。
    Json(cache_info_json(&state))
}

async fn measure_db_stats(state: &AppState) -> Result<DbStats, ApiError> {
    let st = state.clone();
    let path = st.base.join("gallery.db");
    tokio::task::spawn_blocking(move || st.db.stats(&path))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库信息失败: {e}"),
            )
        })
}

async fn db_optimize(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    ensure_db_idle(&state)?;
    let before = measure_db_stats(&state).await?;
    store_db_stats(&state, &before);
    let started = Instant::now();
    let st = state.clone();
    tokio::task::spawn_blocking(move || st.db.optimize())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("优化数据库失败: {e}"),
            )
        })?;
    let after = measure_db_stats(&state).await?;
    store_db_stats(&state, &after);
    let freed = before.file_bytes.saturating_sub(after.file_bytes);
    Ok(Json(json!({
        "ok": true,
        "before_bytes": before.file_bytes,
        "before_mb": mb(before.file_bytes),
        "after_bytes": after.file_bytes,
        "after_mb": mb(after.file_bytes),
        "freed_bytes": freed,
        "freed_mb": mb(freed),
        "duration_ms": started.elapsed().as_millis() as u64,
        "db": cached_db_stats_json(&state),
    })))
}

async fn db_normalize_paths(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    let busy = state
        .scan
        .lock()
        .map(|status| status.running || status.queued > 0)
        .unwrap_or(true);
    if busy {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "扫描正在进行，请等扫描结束后再迁移旧路径",
        ));
    }
    let st = state.clone();
    let report = tokio::task::spawn_blocking(move || st.db.normalize_legacy_paths())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("迁移旧路径失败: {e}"),
            )
        })?;
    let changed = report.media_normalized
        + report.media_merged
        + report.archives_normalized
        + report.archives_merged
        + report.references;
    if changed > 0 {
        state.refresh_scan_counts();
        state.force_scan_revision();
    }
    Ok(Json(json!({
        "ok": true,
        "media_normalized": report.media_normalized,
        "media_merged": report.media_merged,
        "archives_normalized": report.archives_normalized,
        "archives_merged": report.archives_merged,
        "references": report.references,
    })))
}

#[derive(Deserialize)]
struct CacheMeasurePayload {
    target: String,
}

async fn cache_measure(
    State(state): State<AppState>,
    Json(payload): Json<CacheMeasurePayload>,
) -> ApiResult<Json<JsonValue>> {
    let target = payload.target.trim().to_ascii_lowercase();
    if target == "db" {
        ensure_db_idle(&state)?;
    } else {
        ensure_cache_idle(&state)?;
    }
    match target.as_str() {
        "images" => {
            let st = state.clone();
            let image = tokio::task::spawn_blocking(move || thumbs::image_cache_size_bytes(&st))
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let archive = cached_cache_bytes(&state, CACHE_ARCHIVE_BYTES_META);
            store_cache_sizes(&state, image, archive);
            Ok(Json(json!({
                "ok": true,
                "target": "images",
                "image_bytes": image,
                "image_mb": mb(image),
            })))
        }
        "archives" => {
            let st = state.clone();
            let archive =
                tokio::task::spawn_blocking(move || archive_cache::cache_size_bytes(&st))
                    .await
                    .map_err(|e| {
                        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                    })?;
            let image = cached_cache_bytes(&state, CACHE_IMAGE_BYTES_META);
            store_cache_sizes(&state, image, archive);
            Ok(Json(json!({
                "ok": true,
                "target": "archives",
                "archive_bytes": archive,
                "archive_mb": mb(archive),
            })))
        }
        "orphans" => {
            let st = state.clone();
            let (thumb_bytes, media_cleaned, archive_bytes, archives_cleaned) =
                tokio::task::spawn_blocking(move || {
                    let (mut thumb_bytes, media_cleaned) = thumbs::missing_source_cache_bytes(&st);
                    let (orphan_thumbs, _) = thumbs::orphan_cache_bytes(&st);
                    thumb_bytes += orphan_thumbs;
                    let (mut archive_bytes, archives_cleaned) =
                        archive_cache::missing_source_cache_bytes(&st);
                    let (orphan_archives, _) = archive_cache::orphan_cache_bytes(&st);
                    archive_bytes += orphan_archives;
                    (thumb_bytes, media_cleaned, archive_bytes, archives_cleaned)
                })
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(Json(json!({
                "ok": true,
                "target": "orphans",
                "freed_bytes": thumb_bytes.saturating_add(archive_bytes),
                "thumb_bytes": thumb_bytes,
                "thumb_mb": mb(thumb_bytes),
                "archive_bytes": archive_bytes,
                "archive_mb": mb(archive_bytes),
                "media_cleaned": media_cleaned,
                "archives_cleaned": archives_cleaned,
            })))
        }
        "db" => {
            let stats = measure_db_stats(&state).await?;
            store_db_stats(&state, &stats);
            Ok(Json(json!({
                "ok": true,
                "target": "db",
                "db": cached_db_stats_json(&state),
            })))
        }
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未知的缓存统计类型",
        )),
    }
}

async fn server_info(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.config();
    let access = state.server_access();
    let local_url = if access.local_url.is_empty() {
        crate::local_url_for(&cfg.host, cfg.port)
    } else {
        access.local_url.clone()
    };
    let lan_url = access.lan_url.clone();
    let access_url = if access.access_url.is_empty() {
        lan_url.clone().unwrap_or_else(|| local_url.clone())
    } else {
        access.access_url.clone()
    };
    Json(json!({
        "running": true,
        "host": cfg.host,
        "port": cfg.port,
        "local_url": local_url,
        "lan_url": lan_url,
        "access_url": access_url,
        "fallback_used": access.fallback_used,
        "bound_hosts": access.bound_hosts,
        "password_required": !cfg.password.is_empty(),
        "version": state.version,
    }))
}

fn mb(bytes: u64) -> f64 {
    (bytes as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0
}

async fn cache_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    let st = state.clone();
    let freed = tokio::task::spawn_blocking(move || thumbs::clear_cache(&st))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let spec = thumbs::render_spec(&state.config());
    let _ = state.db.set_meta("thumb_render_spec", &spec);
    state.db.clear_archive_card_flags();
    store_cache_sizes(&state, 0, 0);
    Ok(Json(json!({"ok": true, "freed_bytes": freed})))
}

async fn cache_image_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    let st = state.clone();
    let freed = tokio::task::spawn_blocking(move || thumbs::clear_image_cache(&st))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let spec = thumbs::render_spec(&state.config());
    let _ = state.db.set_meta("thumb_render_spec", &spec);
    let archive = cached_cache_bytes(&state, CACHE_ARCHIVE_BYTES_META);
    store_cache_sizes(&state, 0, archive);
    Ok(Json(json!({"ok": true, "freed_bytes": freed})))
}

async fn cache_orphan_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    ensure_cache_idle(&state)?;
    let st = state.clone();
    let (thumb_bytes, media_cleaned, archive_bytes, archives_cleaned) =
        tokio::task::spawn_blocking(move || {
            let (mut thumb_bytes, media_cleaned) = thumbs::drop_missing_source_caches(&st);
            let (orphan_thumbs, _) = thumbs::drop_orphan_caches(&st);
            thumb_bytes += orphan_thumbs;
            let (mut archive_bytes, archives_cleaned) =
                archive_cache::drop_missing_source_caches(&st);
            let (orphan_archives, _) = archive_cache::drop_orphan_caches(&st);
            archive_bytes += orphan_archives;
            (thumb_bytes, media_cleaned, archive_bytes, archives_cleaned)
        })
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let image = cached_cache_bytes(&state, CACHE_IMAGE_BYTES_META).saturating_sub(thumb_bytes);
    let archive =
        cached_cache_bytes(&state, CACHE_ARCHIVE_BYTES_META).saturating_sub(archive_bytes);
    store_cache_sizes(&state, image, archive);
    Ok(Json(json!({
        "ok": true,
        "freed_bytes": thumb_bytes + archive_bytes,
        "thumb_bytes": thumb_bytes,
        "archive_bytes": archive_bytes,
        "media_cleaned": media_cleaned,
        "archives_cleaned": archives_cleaned,
    })))
}

async fn open_browser(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.config();
    let access = state.server_access();
    let url = if access.local_url.is_empty() {
        crate::local_url_for(&cfg.host, cfg.port)
    } else {
        access.local_url
    };
    crate::open_in_browser(&url);
    Json(json!({"ok": true, "url": url}))
}

async fn restart_client(State(state): State<AppState>) -> impl IntoResponse {
    state
        .restart_requested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    Json(json!({"ok": true, "restarting": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_keeps_direct_and_recursive_counts() {
        let roots = vec![r"D:\Photos".to_string()];
        let folders = vec![
            (r"D:\Photos".to_string(), 1),
            (r"D:\Photos\Child".to_string(), 2),
        ];
        let tree = build_tree(folders, &roots);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].count, 3);
        assert_eq!(tree[0].direct_count, 1);
        assert_eq!(tree[0].children.len(), 1);
        assert_eq!(tree[0].children[0].count, 2);
        assert_eq!(tree[0].children[0].direct_count, 2);
    }
}
