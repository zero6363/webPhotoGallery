mod api;
mod auth;
mod config;
mod db;
mod media;
mod scan;
mod state;
mod thumbs;
mod util;

use anyhow::Context;
use config::Config;
use state::AppState;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let mut base: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut no_open = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base" => {
                if let Some(v) = args.next() {
                    base = Some(PathBuf::from(v));
                }
            }
            "--port" => {
                if let Some(v) = args.next() {
                    port_override = v.parse().ok();
                }
            }
            "--no-open" => no_open = true,
            _ => {}
        }
    }

    let base = base.unwrap_or_else(config::resolve_base_dir);
    std::fs::create_dir_all(&base)
        .with_context(|| format!("创建数据目录失败: {}", base.display()))?;
    let mut cfg = Config::load_or_create(&base)?;
    if let Some(port) = port_override {
        cfg.port = port;
    }
    let cfg_for_state = cfg.clone();
    let state = AppState::new(base.clone(), cfg_for_state)?;
    let app = api::router(state.clone());

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .with_context(|| format!("无效的监听地址: {}:{}", cfg.host, cfg.port))?;
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("端口被占用或无权限监听: {}", addr))?;

    let local = format!("http://127.0.0.1:{}", cfg.port);
    println!("gallery-server {} 已启动", state.version);
    println!("本机访问: {}", local);
    if let Some(ip) = local_ip() {
        println!("局域网访问: http://{}:{}", ip, cfg.port);
    }
    println!("数据目录: {}", base.display());
    if !cfg.password.is_empty() {
        println!("已启用访问密码");
    }

    if !no_open {
        let url = local.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            open_browser(&url);
        });
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP 服务异常退出")?;
    Ok(())
}

fn local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x08000000)
            .spawn();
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
