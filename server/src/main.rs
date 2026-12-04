#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gallery_server::config;
use gallery_server::StartOptions;
use std::path::PathBuf;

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

    let options = StartOptions {
        base: base.unwrap_or_else(config::resolve_base_dir),
        port: port_override,
        open_browser: !no_open,
    };
    gallery_server::run(options).await
}
