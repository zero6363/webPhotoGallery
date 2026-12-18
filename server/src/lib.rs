pub mod api;
pub mod archive_cache;
pub mod auth;
pub mod auto_scan;
pub mod config;
pub mod db;
pub mod disk;
#[cfg(windows)]
pub mod heic;
pub mod live;
pub mod media;
pub mod migrate;
pub mod scan;
pub mod state;
pub mod thumbs;
pub mod update;
pub mod util;
pub mod watch;
pub(crate) mod zip_read;

use anyhow::{Context, Result};
use config::Config;
use state::{AppState, ServerAccess};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, ToSocketAddrs};
use std::path::PathBuf;

pub struct StartOptions {
    pub base: PathBuf,
    pub port: Option<u16>,
    pub open_browser: bool,
}

pub struct RunningServer {
    pub base: PathBuf,
    pub config: Config,
    pub state: AppState,
    pub listeners: Vec<TcpListener>,
    pub addr: SocketAddr,
    pub local_url_text: String,
    pub lan_url_text: Option<String>,
    pub fallback_used: bool,
}

/// 启动后在后台补齐“索引里还有封面条目、缓存文件却没了”的压缩包封面。
/// 封面浏览时只读缓存，缓存被清理、随缓存目录迁移或旧版本遗留丢失后不会
/// 自愈，以前只能整库重扫；这里逐个重建，扫描运行期间自动让路。
#[cfg(not(test))]
fn spawn_cover_repair(state: AppState) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let ids = state.db.archives_with_cover_entry(5000);
        let mut repaired = 0usize;
        let mut attempted = 0usize;
        for id in ids {
            while state.scan.lock().map(|s| s.running).unwrap_or(false) {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            let Some(archive) = state.db.archive_by_id_read(id) else {
                continue;
            };
            let Some(idx) = archive.cover_entry else {
                continue;
            };
            if idx < 0 {
                continue;
            }
            let cover_path = thumbs::archive_cover_path(&state, &archive.fingerprint, idx);
            if cover_path.is_file() {
                // 文件还在、数据库标记却被写成 0（浏览时 404 的历史遗留），
                // 直接校准回来，否则列表永远不会再下发封面地址。
                if archive.cover_ready <= 0 {
                    let _ = state.db.set_archive_cover_ready(id, true);
                    repaired += 1;
                }
                continue;
            }
            if !std::path::Path::new(&archive.path).is_file() {
                continue;
            }
            attempted += 1;
            match thumbs::ensure_archive_cover(&state, &archive.path, &archive.fingerprint, idx) {
                Ok(_) => {
                    let _ = state.db.set_archive_cover_ready(id, true);
                    repaired += 1;
                }
                Err(_) => {
                    let _ = state.db.set_archive_cover_ready(id, false);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        if attempted > 0 || repaired > 0 {
            println!("封面自检：恢复 {repaired} 个压缩包封面（缺失 {attempted} 个）");
        }
    });
}

struct BoundServer {
    listeners: Vec<TcpListener>,
    primary_addr: SocketAddr,
    local_url: String,
    lan_url: Option<String>,
    fallback_used: bool,
    bound_hosts: Vec<String>,
}

impl RunningServer {
    pub fn start(options: StartOptions) -> Result<Self> {
        std::fs::create_dir_all(&options.base)
            .with_context(|| format!("创建数据目录失败: {}", options.base.display()))?;
        let mut cfg = Config::load_or_create(&options.base)?;
        if let Some(port) = options.port {
            cfg.port = port;
        }
        let state = AppState::new(options.base.clone(), cfg.clone())?;
        // 升级或异常退出后，旧索引可能还留着已关闭扫描类型的文件；
        // 启动时按当前目录选项对齐一次，避免用户必须再保存一次设置才消失。
        let (pruned_media, pruned_archives) = scan::purge_scope_changes(&state, &cfg, &cfg);
        if pruned_media > 0 || pruned_archives > 0 {
            println!(
                "已按扫描内容移除失效索引：照片/视频 {}，压缩包 {}",
                pruned_media, pruned_archives
            );
        }
        // 缩略图缓存按渲染参数分版本。启动时先对齐一次，覆盖旧版本升级、
        // 手工拷贝缓存目录等“数据库标记已更新但磁盘仍是旧图”的情况。
        let render_spec = thumbs::render_spec(&cfg);
        if thumbs::cache_render_spec(&state).as_deref() != Some(render_spec.as_str()) {
            match thumbs::clear_image_cache(&state) {
                Ok(freed) => {
                    let _ = state.db.set_meta("thumb_render_spec", &render_spec);
                    // 缩略图缓存刚刚被整体清空，同步失效旧的占用统计。
                    let _ = state.db.set_meta("cache_image_bytes", "0");
                    let _ = state
                        .db
                        .set_meta("cache_measured_at", &crate::util::now_local_string());
                    if freed > 0 {
                        println!("已清理旧版本缩略图缓存（{} 字节）", freed);
                    }
                }
                Err(err) => eprintln!("警告: 清理旧缩略图缓存失败（{err}），将继续使用现有缓存"),
            }
        } else if state.db.get_meta("thumb_render_spec").as_deref() != Some(render_spec.as_str()) {
            // 目录标记已经与当前参数一致时，数据库 meta 可能因迁移、手工拷贝
            // 或旧版本升级而落后；这里顺手对齐，避免下一次整库扫描误清缓存。
            let _ = state.db.set_meta("thumb_render_spec", &render_spec);
        }
        let bound = bind_server(&cfg.host, cfg.port)?;
        state.set_server_access(ServerAccess {
            local_url: bound.local_url.clone(),
            lan_url: bound.lan_url.clone(),
            access_url: bound
                .lan_url
                .clone()
                .unwrap_or_else(|| bound.local_url.clone()),
            fallback_used: bound.fallback_used,
            bound_hosts: bound.bound_hosts.clone(),
        });
        #[cfg(not(test))]
        spawn_cover_repair(state.clone());
        // 自动扫描调度：间隔 / 定时 / 文件变化三类触发统一在这里排队。
        #[cfg(not(test))]
        auto_scan::spawn(state.clone());
        // 监听对齐与变化收集独立成慢循环：调度器按阶梯降频后，
        // 建立/重建监听仍然保持一分钟一次的节奏。
        #[cfg(not(test))]
        watch::spawn_reconciler(state.clone());
        Ok(Self {
            base: options.base,
            config: cfg,
            state,
            listeners: bound.listeners,
            addr: bound.primary_addr,
            local_url_text: bound.local_url,
            lan_url_text: bound.lan_url,
            fallback_used: bound.fallback_used,
        })
    }

    pub fn local_url(&self) -> String {
        self.local_url_text.clone()
    }

    pub fn lan_url(&self) -> Option<String> {
        self.lan_url_text.clone()
    }

    pub async fn serve(self, open_browser: bool) -> Result<()> {
        let state = self.state;
        let base = self.base;
        let config = self.config;
        let listeners = self.listeners;
        let local_url = self.local_url_text;
        let lan_url = self.lan_url_text;
        let fallback_used = self.fallback_used;
        let app = api::router(state.clone());
        let mut tokio_listeners = Vec::with_capacity(listeners.len());
        for listener in listeners {
            tokio_listeners.push(
                tokio::net::TcpListener::from_std(listener)
                    .context("转换为异步监听器失败")?,
            );
        }

        println!("gallery-server {} 已启动", state.version);
        println!("本机访问: {}", local_url);
        if let Some(url) = lan_url {
            println!("局域网访问: {}", url);
        }
        if fallback_used {
            eprintln!(
                "提示: 已保留回环保底，请检查配置中的监听地址 {}:{}",
                config.host, config.port
            );
        }
        println!("数据目录: {}", base.display());
        if !config.password.is_empty() {
            println!("已启用访问密码");
        }

        if open_browser {
            let url = local_url;
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                open_in_browser(&url);
            });
        }

        let mut tasks = tokio::task::JoinSet::new();
        for listener in tokio_listeners {
            let app = app.clone();
            tasks.spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown_signal())
                    .await
            });
        }
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(err)) => return Err(err).context("HTTP 服务异常退出"),
                Err(err) => return Err(err).context("HTTP 服务任务异常退出"),
            }
        }
        Ok(())
    }
}

pub async fn run(options: StartOptions) -> Result<()> {
    let open_browser = options.open_browser;
    let server = RunningServer::start(options)?;
    server.serve(open_browser).await
}

fn bind_server(host: &str, port: u16) -> Result<BoundServer> {
    let raw_host = host.trim();
    let host = bare_host(raw_host);

    if raw_host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        let listener = bind_listener(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
        return build_bound(
            vec![listener],
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            loopback_url(port),
            None,
            false,
        );
    }

    if host == "0.0.0.0" {
        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let listener = bind_listener(addr)?;
        let lan_url = local_ip().map(|ip| format!("http://{}:{}", ip, port));
        return build_bound(vec![listener], addr, loopback_url(port), lan_url, false);
    }

    if host == "::" {
        let addr = SocketAddr::from(([0u16; 8], port));
        let listener = bind_listener(addr)?;
        let mut listeners = vec![listener];
        // Windows 上 IPv6 监听可能是 v6-only，额外补一个 IPv4 回环。
        // 双栈监听时这个绑定会失败，回环已由 [::] 覆盖，忽略即可。
        if let Ok(loopback) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            let _ = loopback.set_nonblocking(true);
            listeners.push(loopback);
        }
        let lan_url = local_ip().map(|ip| format!("http://{}:{}", ip, port));
        return build_bound(listeners, addr, loopback_url(port), lan_url, false);
    }

    if let Ok(ip) = host.parse::<IpAddr>() {
        if ip.is_loopback() {
            match bind_listener(SocketAddr::new(ip, port)) {
                Ok(listener) => {
                    return build_bound(
                        vec![listener],
                        SocketAddr::new(ip, port),
                        display_url(host, port),
                        None,
                        false,
                    );
                }
                Err(err) if ip.is_ipv6() => {
                    eprintln!("警告: IPv6 回环地址无法监听（{err:#}），改用 127.0.0.1");
                }
                Err(err) => return Err(err),
            }
        }
    }

    let loopback = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok();
    let mut configured = None;
    let mut configured_error = None;
    for addr in resolve_host(host, port) {
        match bind_listener(addr) {
            Ok(listener) => {
                configured = Some((listener, addr));
                break;
            }
            Err(err) => configured_error = Some(err),
        }
    }

    match (loopback, configured) {
        (Some(loopback), Some((listener, addr))) => {
            let _ = loopback.set_nonblocking(true);
            build_bound(
                vec![loopback, listener],
                addr,
                loopback_url(port),
                Some(display_url(raw_host, port)),
                false,
            )
        }
        (Some(loopback), None) => {
            let _ = loopback.set_nonblocking(true);
            let reason = configured_error
                .map(|err| format!("{err:#}"))
                .unwrap_or_else(|| "地址无法解析".to_string());
            eprintln!("警告: 监听地址 {raw_host}:{port} 不可用（{reason}），保留 127.0.0.1 回环");
            build_bound(
                vec![loopback],
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                loopback_url(port),
                None,
                true,
            )
        }
        (None, Some((listener, addr))) => {
            eprintln!("警告: 127.0.0.1:{port} 无法绑定，仅使用 {addr}");
            build_bound(
                vec![listener],
                addr,
                display_url(raw_host, port),
                Some(display_url(raw_host, port)),
                false,
            )
        }
        (None, None) => {
            let reason = configured_error
                .map(|err| format!("{err:#}"))
                .unwrap_or_else(|| "地址无法解析".to_string());
            Err(anyhow::anyhow!(
                "无法绑定监听地址 {raw_host}:{port}：{reason}；127.0.0.1 回环也不可用"
            ))
        }
    }
}

fn bind_listener(addr: SocketAddr) -> Result<TcpListener> {
    let listener = TcpListener::bind(addr).with_context(|| format!("无法监听 {addr}"))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn build_bound(
    listeners: Vec<TcpListener>,
    primary_addr: SocketAddr,
    local_url: String,
    lan_url: Option<String>,
    fallback_used: bool,
) -> Result<BoundServer> {
    let mut bound_hosts = Vec::with_capacity(listeners.len());
    for listener in &listeners {
        bound_hosts.push(listener.local_addr()?.to_string());
    }
    Ok(BoundServer {
        listeners,
        primary_addr,
        local_url,
        lan_url,
        fallback_used,
        bound_hosts,
    })
}

fn resolve_host(host: &str, port: u16) -> Vec<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.collect())
        .unwrap_or_default()
}

fn bare_host(host: &str) -> &str {
    let host = host.trim();
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        &host[1..host.len() - 1]
    } else {
        host
    }
}

fn loopback_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn display_url(host: &str, port: u16) -> String {
    let host = bare_host(host);
    if host.contains(':') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    }
}

pub fn local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

/// 本机客户端应访问的地址。
///
/// 监听地址可能被设置为某一块具体的网卡地址，此时只访问 127.0.0.1
/// 会被系统拒绝连接；桌面端应跟随实际监听地址。通配地址仍然回落到
/// 回环地址，IPv6 字面量会自动补上方括号。
pub fn local_url_for(host: &str, port: u16) -> String {
    let host = host.trim();
    let local_host = if host.is_empty()
        || host == "0.0.0.0"
        || host == "::"
        || host == "[::]"
        || host.eq_ignore_ascii_case("localhost")
    {
        "127.0.0.1".to_string()
    } else if host.contains(':') && !host.starts_with('[') {
        format!("[{}]", host)
    } else {
        host.to_string()
    };
    format!("http://{}:{}", local_host, port)
}

pub fn open_in_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::ffi::{OsStr, c_void};
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show: i32,
            ) -> *mut c_void;
        }

        let wide = |value: &str| -> Vec<u16> {
            OsStr::new(value)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let operation = wide("open");
        let file = wide(url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(windows)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::windows::ctrl_shutdown() {
            let _ = s.recv().await;
        }
        std::future::pending::<()>().await;
    };
    #[cfg(not(windows))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    println!("\n正在退出…");
}

#[cfg(test)]
mod tests {
    use super::{bind_server, local_url_for};
    use std::net::TcpListener;

    #[test]
    fn invalid_listen_host_falls_back_to_loopback() {
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let bound = bind_server("203.0.113.55", port).unwrap();
        assert!(bound.fallback_used);
        assert!(bound.lan_url.is_none());
        assert_eq!(bound.local_url, format!("http://127.0.0.1:{port}"));
        assert_eq!(bound.bound_hosts, vec![format!("127.0.0.1:{port}")]);
    }

    #[test]
    fn local_url_follows_concrete_listen_address() {
        assert_eq!(
            local_url_for("192.168.1.23", 55000),
            "http://192.168.1.23:55000"
        );
        assert_eq!(local_url_for("10.0.0.8", 8080), "http://10.0.0.8:8080");
    }

    #[test]
    fn local_url_uses_loopback_for_wildcards() {
        assert_eq!(local_url_for("0.0.0.0", 55000), "http://127.0.0.1:55000");
        assert_eq!(local_url_for("::", 55000), "http://127.0.0.1:55000");
        assert_eq!(local_url_for("[::]", 55000), "http://127.0.0.1:55000");
        assert_eq!(local_url_for("localhost", 55000), "http://127.0.0.1:55000");
        assert_eq!(local_url_for("127.0.0.1", 55000), "http://127.0.0.1:55000");
    }

    #[test]
    fn local_url_brackets_ipv6_literals() {
        assert_eq!(local_url_for("::1", 55000), "http://[::1]:55000");
        assert_eq!(local_url_for("[::1]", 55000), "http://[::1]:55000");
    }
}
