#![cfg_attr(windows, windows_subsystem = "windows")]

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

fn wait_for_previous_update() {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--wait-pid" {
            if let Some(pid) = args.next().and_then(|value| value.parse::<u32>().ok()) {
                wait_for_pid(pid, Duration::from_secs(20));
            }
            return;
        }
    }
}

#[cfg(windows)]
fn wait_for_pid(pid: u32, timeout: Duration) {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    const SYNCHRONIZE: u32 = 0x0010_0000;
    let milliseconds = timeout.as_millis().min(u32::MAX as u128) as u32;

    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            // 拿不到旧进程句柄时，留出一段固定缓冲，避免抢在旧进程退出前
            // 初始化单实例检查。
            std::thread::sleep(Duration::from_secs(2));
            return;
        }
        WaitForSingleObject(handle, milliseconds);
        CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn wait_for_pid(_pid: u32, _timeout: Duration) {}

fn main() {
    // 自更新替换完成后，旧进程还会短暂存活；先等它退出再初始化
    // Tauri，避免单实例插件把刚启动的新版进程直接结束。
    wait_for_previous_update();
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
            let client_token = running.state.client_token.clone();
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
                WebviewUrl::External(url::Url::parse(&format!(
                    "{url}/desktop?token={client_token}"
                ))?),
            )
            .title("相屿 · 客户端设置")
            .inner_size(900.0, 780.0)
            .min_inner_size(620.0, 540.0)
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

            let restart_state = state.clone();
            let restart_handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(300));
                if restart_state
                    .restart_requested
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    restart_handle.request_restart();
                    break;
                }
            });

            let gallery_item =
                MenuItem::with_id(app, "gallery", "打开图库", true, None::<&str>)?;
            let scan_item = MenuItem::with_id(app, "scan", "立即扫描", true, None::<&str>)?;
            let settings_item =
                MenuItem::with_id(app, "settings", "客户端设置", true, None::<&str>)?;
            let restart_item =
                MenuItem::with_id(app, "restart", "重启客户端", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&gallery_item, &scan_item, &settings_item, &restart_item, &quit_item],
            )?;

            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            let _tray = TrayIconBuilder::with_id("main")
                .icon(icon)
                .tooltip("相屿 · 本地图库")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "gallery" => {
                        if let Some(data) = app.try_state::<AppData>() {
                            gallery_server::open_in_browser(&data.url);
                        }
                    }
                    "scan" => {
                        if let Some(data) = app.try_state::<AppData>() {
                            gallery_server::scan::start_scan(&data.state, None);
                        }
                    }
                    "settings" => show_main(app),
                    "restart" => app.request_restart(),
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
        .expect("启动相屿桌面版失败");
}
