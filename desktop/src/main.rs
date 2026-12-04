#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gallery_server::config::Config;
use gallery_server::state::AppState;
use gallery_server::{StartOptions, RunningServer};
use std::path::PathBuf;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

#[derive(Clone)]
struct AppData {
    base: PathBuf,
    url: String,
    state: AppState,
}

fn resolve_base_dir() -> PathBuf {
    if let Ok(v) = std::env::var("GALLERY_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let probe = dir.join(".gallery-write-test");
            if std::fs::write(&probe, b"ok").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return dir.to_path_buf();
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("Gallery");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn main() {
    let base = resolve_base_dir();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .setup(move |app| {
            let running = RunningServer::start(StartOptions {
                base: base.clone(),
                port: None,
                open_browser: false,
            })
            .map_err(|err| -> Box<dyn std::error::Error> { err.to_string().into() })?;

            let url = running.local_url();
            let config = running.config.clone();
            let state = running.state.clone();
            let base = running.base.clone();
            let start_minimized = std::env::args().any(|arg| arg == "--minimized")
                || config.start_minimized;

            app.manage(AppData {
                base: base.clone(),
                url: url.clone(),
                state: state.clone(),
            });

            tauri::async_runtime::spawn(async move {
                if let Err(err) = running.serve(false).await {
                    eprintln!("内置图库服务退出: {err:#}");
                }
            });

            let window = WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::External(url::Url::parse(&url)?),
            )
            .title("光影库")
            .inner_size(1280.0, 860.0)
            .min_inner_size(900.0, 600.0)
            .center()
            .visible(false)
            .build()?;

            if !start_minimized {
                let _ = window.show();
                let _ = window.set_focus();
            }

            let autolaunch = app.autolaunch();
            if config.autostart {
                let _ = autolaunch.enable();
            } else {
                let _ = autolaunch.disable();
            }

            let handle = app.handle().clone();
            let watch_base = base.clone();
            let mut last_autostart = config.autostart;
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                let Ok(cfg) = Config::load_or_create(&watch_base) else {
                    continue;
                };
                if cfg.autostart == last_autostart {
                    continue;
                }
                let manager = handle.autolaunch();
                if cfg.autostart {
                    let _ = manager.enable();
                } else {
                    let _ = manager.disable();
                }
                last_autostart = cfg.autostart;
            });

            let show_item = MenuItem::with_id(app, "show", "打开界面", true, None::<&str>)?;
            let browser_item =
                MenuItem::with_id(app, "browser", "在浏览器打开", true, None::<&str>)?;
            let scan_item = MenuItem::with_id(app, "scan", "立即扫描", true, None::<&str>)?;
            let settings_item = MenuItem::with_id(app, "settings", "设置", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &browser_item,
                    &scan_item,
                    &settings_item,
                    &quit_item,
                ],
            )?;

            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            let _tray = TrayIconBuilder::with_id("main")
                .icon(icon)
                .tooltip("光影库 · 本地图库")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main(app),
                    "browser" => {
                        if let Some(data) = app.try_state::<AppData>() {
                            gallery_server::open_in_browser(&data.url);
                        }
                    }
                    "scan" => {
                        if let Some(data) = app.try_state::<AppData>() {
                            gallery_server::scan::start_scan(&data.state);
                        }
                    }
                    "settings" => {
                        if let Some(data) = app.try_state::<AppData>() {
                            let url = format!("{}/settings", data.url);
                            gallery_server::open_in_browser(&url);
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let Some(data) = app.try_state::<AppData>() else {
                    return;
                };
                let close_to_tray = Config::load_or_create(&data.base)
                    .map(|cfg| cfg.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("启动光影库桌面版失败");
}
