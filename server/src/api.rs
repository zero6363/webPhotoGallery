use crate::auth;
use crate::db::MediaItem;
use crate::scan;
use crate::state::{detect_ffmpeg, ffmpeg_version, AppState};
use crate::thumbs;
use crate::util;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tower::ServiceExt;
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

#[derive(Debug, Deserialize, Default)]
struct TreeQuery {
    library: Option<String>,
    view: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct PhotosQuery {
    source: Option<String>,
    view: Option<String>,
    folder: Option<String>,
    tree: Option<i32>,
    search: Option<String>,
    ym: Option<String>,
    date: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct ArchiveQuery {
    folder: Option<String>,
    search: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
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
}

#[derive(Debug, Deserialize, Default)]
struct FfmpegPayload {
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FavoritePayload {
    favorite: bool,
}

#[derive(Debug, Clone, Serialize)]
struct TreeNode {
    name: String,
    path: String,
    count: i64,
    children: Vec<TreeNode>,
}

struct NodeAgg {
    name: String,
    count: i64,
    children: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct SettingsView {
    host: String,
    port: u16,
    scan_roots: Vec<String>,
    scan_photos: bool,
    scan_archives: bool,
    page_size: u32,
    thumb_size: u32,
    preview_size: u32,
    thumb_quality: u8,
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
    version: &'static str,
}

#[derive(Debug, Deserialize, Default)]
struct SettingsUpdate {
    host: Option<String>,
    port: Option<u16>,
    password: Option<String>,
    scan_roots: Option<Vec<String>>,
    scan_photos: Option<bool>,
    scan_archives: Option<bool>,
    page_size: Option<u32>,
    thumb_size: Option<u32>,
    preview_size: Option<u32>,
    thumb_quality: Option<u8>,
    thumb_cache_dir: Option<String>,
    zip_cache_dir: Option<String>,
    trash_dir: Option<String>,
    favorite_dir: Option<String>,
    ffmpeg_path: Option<String>,
    autostart: Option<bool>,
    close_to_tray: Option<bool>,
    start_minimized: Option<bool>,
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
        .route("/api/months", get(months))
        .route("/api/groups", get(groups))
        .route("/api/recent", get(recent))
        .route("/api/archives", get(archives))
        .route("/api/archives/{id}", get(archive_detail))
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
            "/api/archives/{id}/progress",
            post(set_archive_progress),
        )
        .route("/api/media/{id}/thumb", get(media_thumb))
        .route("/api/media/{id}/preview", get(media_preview))
        .route("/api/media/{id}/file", get(media_file))
        .route("/api/media/{id}/favorite", post(set_media_favorite))
        .route("/api/media/{id}/delete", post(delete_media_item))
        .route("/api/scan", post(scan_start))
        .route("/api/scan/status", get(scan_status))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/ffmpeg/test", post(ffmpeg_test))
        .route("/api/cache", get(cache_info))
        .route("/api/cache/clear", post(cache_clear))
        .route("/api/app/open-browser", post(open_browser))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ));

    let app = Router::new().merge(public).merge(protected).with_state(state.clone());
    match pick_static_dir(state.base.as_ref()) {
        Some(dir) => {
            let index = dir.join("index.html");
            app.fallback_service(ServeDir::new(dir).not_found_service(ServeFile::new(index)))
        }
        None => app.fallback(embedded_static),
    }
}

async fn embedded_static(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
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
            let mut response = Response::new(Body::from(file.data.into_owned()));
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
    if auth::is_authed_with_client(
        &state.db,
        &cfg.password,
        req.headers(),
        &state.client_token,
    ) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized", "message": "请先登录"})),
        )
            .into_response()
    }
}

async fn auth_status(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let cfg = state.config();
    let required = !cfg.password.is_empty();
    Json(json!({
        "required": required,
        "authed": !required
            || auth::is_authed_with_client(
                &state.db,
                &cfg.password,
                &headers,
                &state.client_token,
            ),
        "version": state.version,
    }))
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

async fn summary(State(state): State<AppState>) -> impl IntoResponse {
    let (photos, videos, archives) = state.db.counts();
    let live = {
        let conn = state.db.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM media WHERE source='library' AND is_live = 1 AND missing = 0",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    };
    let favorites = state.db.favorite_count();
    let status = scan::status(&state);
    Json(json!({
        "photos": photos,
        "videos": videos,
        "live": live,
        "archives": archives,
        "favorites": favorites,
        "total": photos + videos,
        "scanning": status.running,
        "last_scan_at": state.db.last_scan_at(),
        "version": state.version,
    }))
}

async fn public_config(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.config();
    let ffmpeg = state.ffmpeg_path();
    Json(json!({
        "page_size": cfg.page_size,
        "thumb_size": cfg.thumb_size,
        "preview_size": cfg.preview_size,
        "thumb_quality": cfg.thumb_quality,
        "has_ffmpeg": ffmpeg.is_some(),
        "ffmpeg_path": ffmpeg.as_ref().map(|p| util::path_string(p)).unwrap_or_default(),
        "version": state.version,
    }))
}

fn photo_where(q: &PhotosQuery) -> (String, Vec<SqlValue>) {
    let mut clauses = vec!["missing = 0".to_string()];
    let mut params: Vec<SqlValue> = Vec::new();
    let source = if q.source.as_deref() == Some("favorite") {
        "favorite"
    } else {
        "library"
    };
    clauses.push("source = ?".into());
    params.push(SqlValue::Text(source.to_string()));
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
        let folder = folder.trim_end_matches(['\\', '/']).to_string();
        if q.tree.unwrap_or(0) == 1 {
            clauses.push("(folder = ? OR folder LIKE ? ESCAPE '\\')".into());
            params.push(SqlValue::Text(folder.clone()));
            params.push(SqlValue::Text(format!("{}\\%", util::escape_like(&folder))));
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
        clauses.push("substr(taken_at, 1, 7) = ?".into());
        params.push(SqlValue::Text(ym.to_string()));
    }
    if let Some(date) = q.date.as_deref().filter(|s| !s.is_empty()) {
        clauses.push("substr(taken_at, 1, 10) = ?".into());
        params.push(SqlValue::Text(date.to_string()));
    }
    (clauses.join(" AND "), params)
}

fn photo_order(q: &PhotosQuery) -> String {
    if q.view.as_deref() == Some("timeline") {
        return "(taken_at IS NULL), taken_at DESC, id DESC".into();
    }
    let dir = if q.dir.as_deref() == Some("asc") {
        "ASC"
    } else {
        "DESC"
    };
    let col = match q.sort.as_deref().unwrap_or("mtime") {
        "name" => "name COLLATE NOCASE",
        "size" => "size",
        "taken_at" => "taken_at",
        _ => "mtime",
    };
    format!("{} {}, id DESC", col, dir)
}

async fn photos(
    State(state): State<AppState>,
    Query(q): Query<PhotosQuery>,
) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let limit = q.limit.unwrap_or(cfg.page_size as i64).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let (where_sql, params) = photo_where(&q);
    let order = photo_order(&q);
    let conn = state.db.conn();
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM media WHERE {}", where_sql),
        params_from_iter(params.clone()),
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT id, name, folder, kind, is_live, width, height, size, mtime, taken_at, duration, COALESCE(thumb_key,''),
                EXISTS (SELECT 1 FROM collection_items ci
                        JOIN collections c ON c.id = ci.collection_id
                        WHERE c.kind = 'favorite'
                          AND ci.item_key = 'media:' || media.path) AS is_favorite
         FROM media WHERE {} ORDER BY {} LIMIT ? OFFSET ?",
        where_sql, order
    );
    let mut all = params;
    all.push(SqlValue::Integer(limit));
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
            taken_at: r.get(9)?,
            duration: r.get(10)?,
            thumb_key: r.get(11)?,
            is_favorite: r.get::<_, i64>(12)? != 0,
        })
    })?;
    let items: Vec<MediaItem> = rows.collect::<Result<Vec<_>, _>>()?;
    let has_more = offset + (items.len() as i64) < total;
    Ok(Json(json!({
        "items": items,
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
    })))
}

async fn tree(
    State(state): State<AppState>,
    Query(q): Query<TreeQuery>,
) -> ApiResult<Json<JsonValue>> {
    let cfg = state.config();
    let roots: Vec<String> = cfg.scan_roots.clone();
    let (folders, total) = if q.library.as_deref() == Some("archives") {
        let conn = state.db.conn();
        let mut stmt = conn.prepare("SELECT path FROM archives WHERE missing = 0")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut map: HashMap<String, i64> = HashMap::new();
        for row in rows {
            let path = row?;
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
        let conn = state.db.conn();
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
    Ok(Json(json!({ "tree": tree, "total": total })))
}

fn build_tree(folders: Vec<(String, i64)>, roots: &[String]) -> Vec<TreeNode> {
    let mut agg: HashMap<String, NodeAgg> = HashMap::new();
    agg.insert(
        String::new(),
        NodeAgg {
            name: "全部".into(),
            count: 0,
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
    let conn = state.db.conn();
    let mut stmt = conn.prepare(
        "SELECT substr(taken_at,1,7) AS ym, COUNT(*) FROM media
         WHERE source='library' AND missing = 0 AND taken_at IS NOT NULL AND taken_at <> ''
         GROUP BY ym ORDER BY ym DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(json!({"ym": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?}))
    })?;
    let items: Vec<JsonValue> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"items": items})))
}

async fn groups() -> impl IntoResponse {
    Json(json!([]))
}

async fn recent() -> impl IntoResponse {
    Json(json!([]))
}

async fn archives(
    State(state): State<AppState>,
    Query(q): Query<ArchiveQuery>,
) -> ApiResult<Json<JsonValue>> {
    let mut clauses = vec!["missing = 0".to_string()];
    let mut params: Vec<SqlValue> = Vec::new();
    if let Some(folder) = q.folder.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("path LIKE ? ESCAPE '\\'".into());
        params.push(SqlValue::Text(format!(
            "{}\\%",
            util::escape_like(folder.trim_end_matches(['\\', '/']))
        )));
    }
    if let Some(search) = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("name LIKE ? ESCAPE '\\'".into());
        params.push(SqlValue::Text(format!("%{}%", util::escape_like(search))));
    }
    let order = match q.sort.as_deref().unwrap_or("name") {
        "size" => "size",
        "mtime" => "mtime",
        _ => "name COLLATE NOCASE",
    };
    let dir = if q.dir.as_deref() == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    let conn = state.db.conn();
    let where_sql = clauses.join(" AND ");
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM archives WHERE {}", where_sql),
        params_from_iter(params.clone()),
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT id, name, path, size, mtime, entry_count, image_count, fingerprint
         FROM archives WHERE {} ORDER BY {} {}, id DESC",
        where_sql, order, dir
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params), |r| {
        let path: String = r.get(2)?;
        let image_count: i64 = r.get(6)?;
        let id: i64 = r.get(0)?;
        Ok(json!({
            "id": id,
            "name": r.get::<_, String>(1)?,
            "path": path,
            "folder": Path::new(&path).parent().map(|p| util::path_string(p)).unwrap_or_default(),
            "size": r.get::<_, i64>(3)?,
            "mtime": r.get::<_, i64>(4)?,
            "entry_count": r.get::<_, i64>(5)?,
            "image_count": image_count,
            "fingerprint": r.get::<_, String>(7)?,
            "cover": if image_count > 0 { json!(format!("/api/archives/{}/cover", id)) } else { json!(null) },
        }))
    })?;
    let items: Vec<JsonValue> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"items": items, "total": total})))
}

async fn archive_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
    let Some(archive) = state.db.archive_by_id(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    let entries = state.db.archive_entries(id, true);
    let progress = state.db.progress_for(id);
    state.db.touch_recent(&format!("archive:{}", id));

    let ext = Path::new(&archive.name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let supported = matches!(ext.as_str(), "zip" | "cbz");
    let message = if !supported {
        "当前版本先支持 zip / cbz；rar / 7z 需要额外后端"
    } else if entries.is_empty() {
        "这个压缩包里没有发现可浏览的图片"
    } else {
        ""
    };

    Ok(Json(json!({
        "id": archive.id,
        "name": archive.name,
        "path": archive.path,
        "size": archive.size,
        "mtime": archive.mtime,
        "entry_count": archive.entry_count,
        "image_count": archive.image_count,
        "fingerprint": archive.fingerprint,
        "cover": if archive.image_count > 0 { json!(format!("/api/archives/{}/cover", id)) } else { json!(null) },
        "entries": entries,
        "progress": progress.map(|(last_index, updated_at)| json!({
            "last_index": last_index,
            "updated_at": updated_at,
        })),
        "message": message,
    })))
}

async fn archive_cover(State(state): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let Some(archive) = state.db.archive_by_id(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };
    let cover = archive
        .cover_entry
        .or_else(|| state.db.archive_entries(id, true).first().map(|e| e.index));
    let Some(idx) = cover else {
        return (StatusCode::NOT_FOUND, "没有封面图").into_response();
    };
    let Some(entry) = state.db.archive_entry(id, idx) else {
        return (StatusCode::NOT_FOUND, "条目不存在").into_response();
    };
    let st = state.clone();
    let path = archive.path.clone();
    let fingerprint = archive.fingerprint.clone();
    let name = entry.name.clone();
    let _permit = state.archive_thumb_limit.acquire().await.ok();
    let result = tokio::task::spawn_blocking(move || {
        thumbs::ensure_archive_thumb(&st, id, &path, &fingerprint, idx, &name)
    })
    .await;
    match result {
        Ok(Ok(thumb)) => match tokio::fs::read(&thumb.path).await {
            Ok(bytes) => {
                let mut response = Response::new(Body::from(bytes));
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=86400"),
                );
                response
            }
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        },
        Ok(Err(err)) => (StatusCode::NOT_FOUND, err.to_string()).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn archive_entry_thumb(
    State(state): State<AppState>,
    AxumPath((id, idx)): AxumPath<(i64, i64)>,
) -> Response {
    let Some(archive) = state.db.archive_by_id(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };
    let Some(entry) = state.db.archive_entry(id, idx) else {
        return (StatusCode::NOT_FOUND, "条目不存在").into_response();
    };
    if !entry.is_image {
        return (StatusCode::NOT_FOUND, "不是图片条目").into_response();
    }
    let key = thumbs::archive_thumb_key(&archive.fingerprint, idx, &entry.name);
    let st = state.clone();
    let path = archive.path.clone();
    let fingerprint = archive.fingerprint.clone();
    let name = entry.name.clone();
    let _permit = state.archive_thumb_limit.acquire().await.ok();
    let result = tokio::task::spawn_blocking(move || {
        thumbs::ensure_archive_thumb(&st, id, &path, &fingerprint, idx, &name)
    })
    .await;
    match result {
        Ok(Ok(thumb)) => match tokio::fs::read(&thumb.path).await {
            Ok(bytes) => {
                let mut response = Response::new(Body::from(bytes));
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=31536000, immutable"),
                );
                if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", key)) {
                    response.headers_mut().insert(header::ETAG, etag);
                }
                response
            }
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        },
        Ok(Err(err)) => (StatusCode::NOT_FOUND, err.to_string()).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn archive_entry_file(
    State(state): State<AppState>,
    AxumPath((id, idx)): AxumPath<(i64, i64)>,
    Query(q): Query<FileQuery>,
) -> Response {
    let Some(archive) = state.db.archive_by_id(id) else {
        return (StatusCode::NOT_FOUND, "压缩包不存在").into_response();
    };
    let Some(entry) = state.db.archive_entry(id, idx) else {
        return (StatusCode::NOT_FOUND, "条目不存在").into_response();
    };
    if !entry.is_image {
        return (StatusCode::NOT_FOUND, "不是图片条目").into_response();
    }
    let path = archive.path.clone();
    let name = entry.name.clone();
    let result =
        tokio::task::spawn_blocking(move || thumbs::read_zip_entry(&path, idx)).await;
    let bytes = match result {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return (StatusCode::NOT_FOUND, err.to_string()).into_response(),
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    };
    let mime = mime_guess::from_path(&name)
        .first_or_octet_stream()
        .to_string();
    let mut response = Response::new(Body::from(bytes));
    if let Ok(value) = HeaderValue::from_str(&mime) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    if q.dl.unwrap_or(0) == 1 {
        let ascii: String = name
            .chars()
            .map(|c| if c.is_ascii() && c != '"' { c } else { '_' })
            .collect();
        let disp = format!(
            "attachment; filename=\"{}\"; filename*=UTF-8''{}",
            ascii,
            util::percent_encode(&name)
        );
        if let Ok(value) = HeaderValue::from_str(&disp) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
    }
    response
}

async fn set_archive_progress(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<ProgressPayload>,
) -> ApiResult<Json<JsonValue>> {
    let Some(_archive) = state.db.archive_by_id(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "压缩包不存在"));
    };
    state.db.set_progress(id, payload.index.max(0))?;
    state.db.touch_recent(&format!("archive:{}", id));
    Ok(Json(json!({"ok": true, "last_index": payload.index.max(0)})))
}

async fn media_thumb(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    serve_thumb(state, id, false).await
}

async fn media_preview(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    serve_thumb(state, id, true).await
}

async fn serve_thumb(state: AppState, id: i64, preview: bool) -> Response {
    let Some(item) = state.db.media_by_id(id) else {
        return (StatusCode::NOT_FOUND, "媒体不存在").into_response();
    };
    let kind = if preview { "preview" } else { "grid" };
    let st = state.clone();
    let item2 = item.clone();
    let result = tokio::task::spawn_blocking(move || thumbs::ensure_thumb(&st, &item2, kind)).await;
    let path = match result {
        Ok(Ok(path)) => path,
        Ok(Err(err)) => {
            return (StatusCode::NOT_FOUND, err.to_string()).into_response();
        }
        Err(err) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
        }
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
            if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", item.thumb_key)) {
                response.headers_mut().insert(header::ETAG, etag);
            }
            response
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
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
    let path = PathBuf::from(&item.path);
    if !path.is_file() {
        return (StatusCode::NOT_FOUND, "文件不存在").into_response();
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
    if q.dl.unwrap_or(0) == 1 {
        let ascii: String = item
            .name
            .chars()
            .map(|c| if c.is_ascii() && c != '"' { c } else { '_' })
            .collect();
        let disp = format!(
            "attachment; filename=\"{}\"; filename*=UTF-8''{}",
            ascii,
            util::percent_encode(&item.name)
        );
        if let Ok(value) = HeaderValue::from_str(&disp) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
    }
    response
}

fn media_item_key(path: &str) -> String {
    format!("media:{}", path)
}

fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let name = Path::new(name)
        .file_name()
        .map(|v| v.to_string_lossy().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "image".to_string());
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(&name);
    let stem = path
        .file_stem()
        .map(|v| v.to_string_lossy().to_string())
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

async fn set_media_favorite(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<FavoritePayload>,
) -> ApiResult<Json<JsonValue>> {
    let Some(item) = state.db.media_by_id(id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "媒体不存在"));
    };
    if item.source == "favorite" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "收藏目录里的文件不能再收藏",
        ));
    }
    let key = media_item_key(&item.path);
    if !payload.favorite {
        state.db.set_favorite(&key, false)?;
        return Ok(Json(json!({"ok": true, "favorite": false})));
    }
    if state.db.is_favorite(&key) {
        return Ok(Json(json!({"ok": true, "favorite": true, "copy": null})));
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
    if let Err(err) = state.db.set_favorite(&key, true) {
        let _ = std::fs::remove_file(&copy);
        return Err(err.into());
    }
    Ok(Json(json!({
        "ok": true,
        "favorite": true,
        "copy": util::path_string(&copy),
    })))
}

async fn delete_media_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<JsonValue>> {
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
    let moved = tokio::task::spawn_blocking(move || move_to_dir(&src, &dir, &name))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let key = media_item_key(&item.path);
    state.db.delete_media(id)?;
    state.db.remove_collection_items(&key)?;
    thumbs::drop_cache_for_key(&state, &item.thumb_key);
    state.refresh_scan_counts();
    Ok(Json(json!({
        "ok": true,
        "trash": util::path_string(&moved),
    })))
}

async fn scan_start(State(state): State<AppState>) -> impl IntoResponse {
    let started = scan::start_scan(&state);
    Json(json!({"started": started, "status": scan::status(&state)}))
}

async fn scan_status(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!(scan::status(&state)))
}

fn settings_view(state: &AppState) -> SettingsView {
    let cfg = state.config();
    let ffmpeg = state.ffmpeg_path();
    let version = ffmpeg.as_ref().and_then(|p| ffmpeg_version(p));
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
    SettingsView {
        host: cfg.host,
        port: cfg.port,
        scan_roots: cfg.scan_roots,
        scan_photos: cfg.scan_photos,
        scan_archives: cfg.scan_archives,
        page_size: cfg.page_size,
        thumb_size: cfg.thumb_size,
        preview_size: cfg.preview_size,
        thumb_quality: cfg.thumb_quality,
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
        version: state.version,
    }
}

async fn get_settings(State(state): State<AppState>) -> impl IntoResponse {
    Json(settings_view(&state))
}

async fn put_settings(
    State(state): State<AppState>,
    Json(payload): Json<SettingsUpdate>,
) -> ApiResult<Json<JsonValue>> {
    let mut cfg = state.config();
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
    if let Some(roots) = payload.scan_roots {
        let mut cleaned = Vec::new();
        for root in roots {
            let trimmed = root.trim().to_string();
            if trimmed.is_empty() {
                continue;
            }
            let p = Path::new(&trimmed);
            if !p.is_dir() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("目录不存在或不可访问: {}", trimmed),
                ));
            }
            if !cleaned.iter().any(|r: &String| r.eq_ignore_ascii_case(&trimmed)) {
                cleaned.push(trimmed);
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
    if let Some(v) = payload.page_size {
        cfg.page_size = v.clamp(10, 500);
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

    cfg.ensure_dirs(&state.base)?;
    cfg.save(&state.base)?;
    let detected = detect_ffmpeg(&cfg);
    *state.config.write().unwrap() = cfg.clone();
    *state.ffmpeg.write().unwrap() = detected;
    let _ = (old_host, old_port, old_password);
    Ok(Json(json!({
        "ok": true,
        "restart_required": restart,
        "password_changed": password_changed,
        "settings": settings_view(&state),
    })))
}

async fn ffmpeg_test(
    State(state): State<AppState>,
    Json(payload): Json<FfmpegPayload>,
) -> ApiResult<Json<JsonValue>> {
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
    let version = ffmpeg_version(&path);
    Ok(Json(json!({
        "ok": version.is_some(),
        "message": version.as_deref().unwrap_or("无法执行 ffmpeg -version"),
        "path": util::path_string(&path),
        "version": version,
    })))
}

async fn cache_info(State(state): State<AppState>) -> impl IntoResponse {
    let st = state.clone();
    let bytes = tokio::task::spawn_blocking(move || thumbs::cache_size_bytes(&st))
        .await
        .unwrap_or(0);
    Json(json!({
        "thumb_bytes": bytes,
        "thumb_mb": (bytes as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0,
    }))
}

async fn cache_clear(State(state): State<AppState>) -> ApiResult<Json<JsonValue>> {
    let st = state.clone();
    let freed = tokio::task::spawn_blocking(move || thumbs::clear_cache(&st))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({"ok": true, "freed_bytes": freed})))
}

async fn open_browser(State(state): State<AppState>) -> impl IntoResponse {
    let url = format!("http://127.0.0.1:{}", state.config().port);
    crate::open_in_browser(&url);
    Json(json!({"ok": true, "url": url}))
}
