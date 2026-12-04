pub mod api;
pub mod auth;
pub mod config;
pub mod db;
#[cfg(windows)]
pub mod heic;
pub mod media;
pub mod scan;
pub mod state;
pub mod thumbs;
pub mod util;

use anyhow::{Context, Result};
use config::Config;
use state::AppState;
use std::net::{SocketAddr, TcpListener};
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
    pub listener: TcpListener,
    pub addr: SocketAddr,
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
        let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
            .parse()
            .with_context(|| format!("无效的监听地址: {}:{}", cfg.host, cfg.port))?;
        let listener = TcpListener::bind(addr)
            .with_context(|| format!("端口被占用或无权限监听: {}", addr))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            base: options.base,
            config: cfg,
            state,
            listener,
            addr,
        })
    }

    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.config.port)
    }

    pub fn lan_url(&self) -> Option<String> {
        local_ip().map(|ip| format!("http://{}:{}", ip, self.config.port))
    }

    pub async fn serve(self, open_browser: bool) -> Result<()> {
        let state = self.state;
        let base = self.base;
        let config = self.config;
        let local_url = format!("http://127.0.0.1:{}", config.port);
        let lan_url = local_ip().map(|ip| format!("http://{}:{}", ip, config.port));
        let app = api::router(state.clone());
        let listener = tokio::net::TcpListener::from_std(self.listener)
            .context("转换为异步监听器失败")?;

        println!("gallery-server {} 已启动", state.version);
        println!("本机访问: {}", local_url);
        if let Some(url) = lan_url {
            println!("局域网访问: {}", url);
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

        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .context("HTTP 服务异常退出")?;
        Ok(())
    }
}

pub async fn run(options: StartOptions) -> Result<()> {
    let open_browser = options.open_browser;
    let server = RunningServer::start(options)?;
    server.serve(open_browser).await
}

pub fn local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

pub fn open_in_browser(url: &str) {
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
