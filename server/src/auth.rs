use crate::db::Db;
use crate::util::{constant_time_eq, hmac_sha256_hex, sha256_hex};
use axum::http::HeaderMap;

pub const COOKIE_NAME: &str = "gallery_auth";
const SESSION_DAYS: i64 = 30;

pub fn auth_key(db: &Db, password: &str) -> String {
    let secret = db.get_meta("db_secret").unwrap_or_default();
    sha256_hex(&format!("{}\0{}", secret, password))
}

pub fn make_token(key: &str) -> String {
    let exp = crate::util::now_unix() + SESSION_DAYS * 86400;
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

pub fn set_cookie_header(key: &str) -> String {
    format!(
        "{}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        COOKIE_NAME,
        make_token(key),
        SESSION_DAYS * 86400
    )
}

pub fn clear_cookie_header() -> String {
    format!("{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0", COOKIE_NAME)
}
