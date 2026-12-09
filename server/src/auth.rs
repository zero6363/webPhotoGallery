use crate::db::Db;
use crate::util::{constant_time_eq, hmac_sha256_hex, sha256_hex};
use axum::http::HeaderMap;

pub const COOKIE_NAME: &str = "gallery_auth";
pub const CLIENT_TOKEN_HEADER: &str = "x-gallery-client";
/// 浏览器密码会话：默认 24 小时，活跃请求会滚动续期。
const SESSION_SECONDS: i64 = 24 * 60 * 60;

pub fn auth_key(db: &Db, password: &str) -> String {
    let secret = db.get_meta("db_secret").unwrap_or_default();
    sha256_hex(&format!("{}\0{}", secret, password))
}

pub fn make_token(key: &str) -> String {
    let exp = crate::util::now_unix() + SESSION_SECONDS;
    let payload = format!("v1.{}", exp);
    let sig = hmac_sha256_hex(key, &payload);
    format!("{}.{}", payload, sig)
}

pub fn verify_token(key: &str, token: &str) -> bool {
    let mut parts = token.split('.');
    let ver = parts.next().unwrap_or_default();
    let exp = parts.next().unwrap_or_default();
    let sig = parts.next().unwrap_or_default();
    if ver != "v1" {
        return false;
    }
    let Ok(exp) = exp.parse::<i64>() else {
        return false;
    };
    if exp < crate::util::now_unix() {
        return false;
    }
    let expected = hmac_sha256_hex(key, &format!("v1.{}", exp));
    constant_time_eq(&expected, sig)
}

pub fn cookie_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix(&format!("{}=", COOKIE_NAME)) {
            return Some(value.to_string());
        }
    }
    None
}

pub fn is_authed(db: &Db, password: &str, headers: &HeaderMap) -> bool {
    if password.is_empty() {
        return true;
    }
    let Some(token) = cookie_token(headers) else {
        return false;
    };
    verify_token(&auth_key(db, password), &token)
}

/// 桌面客户端启动时拿到的一次性令牌，仅用于让本机设置窗口免密工作。
/// 浏览器没有这个请求头，仍然必须走密码登录。
pub fn is_client_request(headers: &HeaderMap, client_token: &str) -> bool {
    if client_token.is_empty() {
        return false;
    }
    let Some(value) = headers.get(CLIENT_TOKEN_HEADER).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    constant_time_eq(value, client_token)
}

pub fn is_authed_with_client(
    db: &Db,
    password: &str,
    headers: &HeaderMap,
    client_token: &str,
) -> bool {
    if is_client_request(headers, client_token) {
        return true;
    }
    is_authed(db, password, headers)
}

pub fn set_cookie_header(key: &str) -> String {
    format!(
        "{}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        COOKIE_NAME,
        make_token(key),
        SESSION_SECONDS
    )
}

pub fn clear_cookie_header() -> String {
    format!("{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0", COOKIE_NAME)
}
