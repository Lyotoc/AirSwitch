use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde::Deserialize;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon as WindowIcon, Theme, WindowBuilder};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use wry::WebViewBuilder;

use crate::autostart;
use crate::ble::watcher::start_ble_watcher;
use crate::config::{firewall_hint_command, list_lan_ipv4_addresses, AppConfig};
use crate::hotkey::{GlobalHotkeyManager, HotkeyAction};
use crate::http_api::{start_http_server, HttpServerHandle};
use crate::model::ListeningMode;
use crate::service::{AppEvent, AppService};
use crate::ui::tray::{
    TrayController, MENU_ID_AUTOSTART, MENU_ID_CONNECT, MENU_ID_MODE_ADAPTIVE, MENU_ID_MODE_ANC,
    MENU_ID_MODE_OFF, MENU_ID_MODE_TRANSPARENCY, MENU_ID_OPEN_DASHBOARD, MENU_ID_PREVIEW_POPUP,
    MENU_ID_QUIT, MENU_ID_RELEASE,
};

const DASHBOARD_HTML: &str = include_str!("../../ui/dashboard.html");
const POPUP_HTML: &str = include_str!("../../ui/popup.html");

#[derive(Debug)]
enum UserEvent {
    StateUpdated,
    ShowPopup,
    OpenDashboard,
    Toast(String),
    HttpTestResult { ok: bool, detail: String },
    MenuAction(String),
    Hotkey(HotkeyAction),
    IpcMessage(String),
    RebindHotkeys,
}

#[derive(Debug, Deserialize)]
struct IpcPayload {
    action: String,
    mode: Option<String>,
    host: Option<String>,
    config: Option<AppConfig>,
}

pub fn run_desktop_app(service: Arc<AppService>, start_minimized: bool) -> Result<()> {
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?,
    );

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Forward tray icon & menu events into tao event loop
    {
        let p = proxy.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = p.send_event(UserEvent::MenuAction(event.id.0));
        }));
    }
    {
        let p = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = p.send_event(UserEvent::OpenDashboard);
            }
        }));
    }

    // Build Main Dashboard & Settings window (compact macOS Control Sheet proportions)
    let window_icon = {
        let rgba = crate::ui::icons::render_app_icon_rgba(64);
        WindowIcon::from_rgba(rgba, 64, 64).ok()
    };
    let dashboard_window = {
        let mut builder = WindowBuilder::new()
            .with_title("AirSwitch")
            .with_window_icon(window_icon)
            .with_inner_size(LogicalSize::new(500.0, 650.0))
            .with_min_inner_size(LogicalSize::new(440.0, 560.0))
            .with_visible(!start_minimized);

        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder = builder.with_drag_and_drop(false);
        }

        builder.build(&event_loop)?
    };
    apply_window_theme(&dashboard_window, &service.config().theme);

    let ipc_proxy_main = proxy.clone();
    let dashboard_webview = WebViewBuilder::new()
        .with_html(DASHBOARD_HTML)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy_main.send_event(UserEvent::IpcMessage(req.body().to_string()));
        })
        .build(&dashboard_window)?;

    // Build Frameless Transparent Apple-Style Proximity Popup window
    let popup_width = 344.0;
    let popup_height = 316.0;
    let popup_window = {
        let mut builder = WindowBuilder::new()
            .with_title("AirPods 靠近弹窗")
            .with_inner_size(LogicalSize::new(popup_width, popup_height))
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_resizable(false)
            .with_visible(false);

        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder = builder
                .with_skip_taskbar(true)
                .with_drag_and_drop(false)
                .with_undecorated_shadow(false);
        }

        builder.build(&event_loop)?
    };
    apply_window_theme(&dashboard_window, &service.config().theme);

    position_popup_bottom_right(&popup_window, popup_width, popup_height);

    let ipc_proxy_popup = proxy.clone();
    let popup_webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_html(POPUP_HTML)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy_popup.send_event(UserEvent::IpcMessage(req.body().to_string()));
        })
        .build(&popup_window)?;

    // Build System Tray
    let initial_snap = service.snapshot();
    let initial_autostart = autostart::is_autostart_enabled();
    let tray = TrayController::build(&initial_snap, initial_autostart)?;

    // Register Global Hotkeys
    let cfg = service.config();
    let hk_proxy = proxy.clone();
    let hotkey_manager = match GlobalHotkeyManager::spawn(
        cfg.hotkey_toggle.clone(),
        cfg.hotkey_release.clone(),
        move |act| {
            let _ = hk_proxy.send_event(UserEvent::Hotkey(act));
        },
    ) {
        Ok((mgr, warnings)) => {
            for w in warnings {
                service.push_log("WARN", w);
            }
            Some(mgr)
        }
        Err(e) => {
            service.push_log("WARN", format!("初始化全局快捷键失败: {}", e));
            None
        }
    };

    // Start WinRT BLE Proximity Advertisement Watcher
    let (ble_tx, mut ble_rx) = tokio::sync::mpsc::unbounded_channel();
    let _ble_handle = match start_ble_watcher(ble_tx) {
        Ok(h) => {
            service.set_ble_watcher_running(true);
            service.push_log("INFO", "已启动 Windows BLE 广播监听 (Apple 0x004C / 0x07)");
            Some(h)
        }
        Err(e) => {
            service.set_ble_watcher_running(false);
            service.push_log("WARN", format!("启动 BLE 监听失败（可能无蓝牙适配器）: {}", e));
            None
        }
    };

    // BLE consumer task
    {
        let svc = service.clone();
        rt.spawn(async move {
            while let Some(reading) = ble_rx.recv().await {
                svc.handle_ble_reading(reading);
            }
        });
    }

    // Start LAN HTTP server (and keep handle for hot-restarts)
    let http_handle: Arc<Mutex<Option<HttpServerHandle>>> = Arc::new(Mutex::new(None));
    restart_http_server(&rt, &service, &http_handle);

    // Subscribe to AppService events -> forward to UI loop & hot-restart HTTP if needed
    {
        let mut rx = service.subscribe();
        let p = proxy.clone();
        let rt_clone = rt.clone();
        let svc_clone = service.clone();
        let http_clone = http_handle.clone();
        rt.spawn(async move {
            while let Ok(evt) = rx.recv().await {
                match evt {
                    AppEvent::StateUpdated => {
                        let _ = p.send_event(UserEvent::StateUpdated);
                    }
                    AppEvent::ShowPopup { .. } => {
                        let _ = p.send_event(UserEvent::ShowPopup);
                    }
                    AppEvent::ConfigChanged {
                        http_restart_needed,
                        hotkeys_changed,
                    } => {
                        if http_restart_needed {
                            restart_http_server(&rt_clone, &svc_clone, &http_clone);
                        }
                        if hotkeys_changed {
                            let _ = p.send_event(UserEvent::RebindHotkeys);
                        }
                        let _ = p.send_event(UserEvent::StateUpdated);
                    }
                }
            }
        });
    }

    // Periodic lightweight Bluetooth status sync (keeps UI & tray synced when iPhone takes over)
    {
        let svc = service.clone();
        rt.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(4));
            loop {
                interval.tick().await;
                let s = svc.clone();
                let _ = tokio::task::spawn_blocking(move || s.refresh_bluetooth_state()).await;
            }
        });
    }

    let dashboard_id = dashboard_window.id();
    let popup_id = popup_window.id();

    let push_dashboard_state = |wv: &wry::WebView, svc: &AppService| {
        let payload = build_ui_payload(svc);
        if let Ok(json) = serde_json::to_string(&payload) {
            let script = format!(
                "if (window.__updateAppState) window.__updateAppState({});",
                json
            );
            let _ = wv.evaluate_script(&script);
        }
    };

    let push_popup_state = |wv: &wry::WebView, svc: &AppService, reset_timer: bool| {
        let payload = serde_json::json!({
            "snapshot": svc.snapshot(),
            "config": svc.config(),
            "resetTimer": reset_timer,
        });
        if let Ok(json) = serde_json::to_string(&payload) {
            let script = format!("if (window.__updatePopup) window.__updatePopup({});", json);
            let _ = wv.evaluate_script(&script);
        }
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if window_id == dashboard_id {
                    // Hide to system tray instead of exiting
                    dashboard_window.set_visible(false);
                } else if window_id == popup_id {
                    popup_window.set_visible(false);
                }
            }
            Event::UserEvent(user_event) => match user_event {
                UserEvent::StateUpdated => {
                    let snap = service.snapshot();
                    let auto_on = autostart::is_autostart_enabled();
                    apply_window_theme(&dashboard_window, &service.config().theme);
                    tray.refresh(&snap, auto_on);
                    push_dashboard_state(&dashboard_webview, &service);
                    if popup_window.is_visible() {
                        push_popup_state(&popup_webview, &service, false);
                    }
                }
                UserEvent::ShowPopup => {
                    position_popup_bottom_right(&popup_window, popup_width, popup_height);
                    popup_window.set_visible(true);
                    push_popup_state(&popup_webview, &service, true);
                }
                UserEvent::OpenDashboard => {
                    push_dashboard_state(&dashboard_webview, &service);
                    dashboard_window.set_visible(true);
                    dashboard_window.set_focus();
                }
                UserEvent::Toast(msg) => {
                    if let Ok(escaped) = serde_json::to_string(&msg) {
                        let _ = dashboard_webview.evaluate_script(&format!(
                            "if (window.__onToast) window.__onToast({});",
                            escaped
                        ));
                    }
                }
                UserEvent::HttpTestResult { ok, detail } => {
                    let payload = serde_json::json!({ "ok": ok, "detail": detail });
                    if let Ok(json) = serde_json::to_string(&payload) {
                        let _ = dashboard_webview.evaluate_script(&format!(
                            "if (window.__onHttpTestResult) window.__onHttpTestResult({});",
                            json
                        ));
                    }
                }
                UserEvent::RebindHotkeys => {
                    if let Some(mgr) = &hotkey_manager {
                        let c = service.config();
                        mgr.rebind(c.hotkey_toggle, c.hotkey_release);
                    }
                }
                UserEvent::Hotkey(action) => {
                    let svc = service.clone();
                    let p = proxy.clone();
                    rt.spawn_blocking(move || {
                        let res = match action {
                            HotkeyAction::Toggle => svc.toggle_connection(),
                            HotkeyAction::Release => svc.release(),
                        };
                        let _ = p.send_event(UserEvent::Toast(res.message));
                    });
                }
                UserEvent::MenuAction(id) => match id.as_str() {
                    MENU_ID_CONNECT => {
                        let svc = service.clone();
                        let p = proxy.clone();
                        rt.spawn_blocking(move || {
                            let res = svc.connect();
                            let _ = p.send_event(UserEvent::Toast(res.message));
                        });
                    }
                    MENU_ID_RELEASE => {
                        let svc = service.clone();
                        let p = proxy.clone();
                        rt.spawn_blocking(move || {
                            let res = svc.release();
                            let _ = p.send_event(UserEvent::Toast(res.message));
                        });
                    }
                    MENU_ID_MODE_OFF => spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Off),
                    MENU_ID_MODE_ANC => spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Anc),
                    MENU_ID_MODE_TRANSPARENCY => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Transparency)
                    }
                    MENU_ID_MODE_ADAPTIVE => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Adaptive)
                    }
                    MENU_ID_OPEN_DASHBOARD => {
                        push_dashboard_state(&dashboard_webview, &service);
                        dashboard_window.set_visible(true);
                        dashboard_window.set_focus();
                    }
                    MENU_ID_PREVIEW_POPUP => {
                        service.trigger_preview_popup();
                    }
                    MENU_ID_AUTOSTART => {
                        let next = !autostart::is_autostart_enabled();
                        match autostart::set_autostart_enabled(next) {
                            Ok(()) => {
                                let mut c = service.config();
                                c.launch_at_startup = next;
                                let _ = service.update_config(c);
                                let _ = proxy.send_event(UserEvent::Toast(if next {
                                    "已开启开机自启".to_string()
                                } else {
                                    "已关闭开机自启".to_string()
                                }));
                            }
                            Err(e) => {
                                service.push_log("WARN", format!("修改开机自启失败: {}", e));
                                let _ = proxy.send_event(UserEvent::Toast(format!(
                                    "修改开机自启失败: {}",
                                    e
                                )));
                            }
                        }
                    }
                    MENU_ID_QUIT => {
                        if let Ok(mut guard) = http_handle.lock() {
                            if let Some(mut h) = guard.take() {
                                h.stop();
                            }
                        }
                        *control_flow = ControlFlow::Exit;
                    }
                    _ => {}
                },
                UserEvent::IpcMessage(raw) => {
                    if let Ok(msg) = serde_json::from_str::<IpcPayload>(&raw) {
                        match msg.action.as_str() {
                            "request_state" => {
                                push_dashboard_state(&dashboard_webview, &service);
                            }
                            "hide_popup" => {
                                popup_window.set_visible(false);
                            }
                            "open_dashboard" => {
                                push_dashboard_state(&dashboard_webview, &service);
                                dashboard_window.set_visible(true);
                                dashboard_window.set_focus();
                            }
                            "preview_popup" => {
                                service.trigger_preview_popup();
                            }
                            "refresh" => {
                                let svc = service.clone();
                                let p = proxy.clone();
                                rt.spawn_blocking(move || {
                                    svc.refresh_bluetooth_state();
                                    let _ = p.send_event(UserEvent::Toast("已刷新蓝牙状态".to_string()));
                                });
                            }
                            "connect" => {
                                let svc = service.clone();
                                let p = proxy.clone();
                                rt.spawn_blocking(move || {
                                    let res = svc.connect();
                                    let _ = p.send_event(UserEvent::Toast(res.message));
                                });
                            }
                            "release" => {
                                let svc = service.clone();
                                let p = proxy.clone();
                                rt.spawn_blocking(move || {
                                    let res = svc.release();
                                    let _ = p.send_event(UserEvent::Toast(res.message));
                                });
                            }
                            "set_mode" => {
                                if let Some(mode_str) = msg.mode {
                                    if let Some(mode) = ListeningMode::from_api_str(&mode_str) {
                                        spawn_mode_switch(&rt, &service, &proxy, mode);
                                    }
                                }
                            }
                            "regenerate_token" => match service.regenerate_token() {
                                Ok(_) => {
                                    let _ = proxy
                                        .send_event(UserEvent::Toast("已生成新 API Token".to_string()));
                                }
                                Err(e) => {
                                    let _ = proxy
                                        .send_event(UserEvent::Toast(format!("重置 Token 失败: {}", e)));
                                }
                            },
                            "test_http_api" => {
                                spawn_http_self_test(&rt, &service, &proxy, msg.host);
                            }
                            "save_config" => {
                                if let Some(new_cfg) = msg.config {
                                    let want_auto = new_cfg.launch_at_startup;
                                    let cur_auto = autostart::is_autostart_enabled();
                                    if want_auto != cur_auto {
                                        if let Err(e) = autostart::set_autostart_enabled(want_auto) {
                                            service.push_log(
                                                "WARN",
                                                format!("更新开机自启失败: {}", e),
                                            );
                                        }
                                    }
                                    match service.update_config(new_cfg) {
                                        Ok(_) => {
                                            let _ = proxy
                                                .send_event(UserEvent::Toast("设置已保存并生效".to_string()));
                                        }
                                        Err(e) => {
                                            let _ = proxy
                                                .send_event(UserEvent::Toast(format!("保存设置失败: {}", e)));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

fn spawn_mode_switch(
    rt: &Arc<tokio::runtime::Runtime>,
    service: &Arc<AppService>,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
    mode: ListeningMode,
) {
    let svc = service.clone();
    let p = proxy.clone();
    rt.spawn_blocking(move || match svc.set_listening_mode(mode) {
        Ok(m) => {
            let _ = p.send_event(UserEvent::Toast(format!("已切换为{}", m.display_zh())));
        }
        Err(e) => {
            let _ = p.send_event(UserEvent::Toast(e.to_string()));
        }
    });
}

fn restart_http_server(
    rt: &Arc<tokio::runtime::Runtime>,
    service: &Arc<AppService>,
    slot: &Arc<Mutex<Option<HttpServerHandle>>>,
) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(mut old) = guard.take() {
            old.stop();
        }
    }
    let cfg = service.config();
    if !cfg.http_enabled {
        service.set_http_running(false);
        service.push_log("INFO", "局域网 HTTP 服务已按配置关闭");
        return;
    }

    let svc = service.clone();
    let slot_clone = slot.clone();
    rt.spawn(async move {
        match start_http_server(svc.clone(), &cfg.http_bind_host, cfg.http_port).await {
            Ok(handle) => {
                if let Ok(mut guard) = slot_clone.lock() {
                    *guard = Some(handle);
                }
            }
            Err(e) => {
                svc.set_http_running(false);
                svc.push_log(
                    "ERROR",
                    format!(
                        "启动局域网 HTTP 服务 ({}:{}) 失败: {}",
                        cfg.http_bind_host, cfg.http_port, e
                    ),
                );
            }
        }
    });
}

fn spawn_http_self_test(
    rt: &Arc<tokio::runtime::Runtime>,
    service: &Arc<AppService>,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
    target_host: Option<String>,
) {
    let cfg = service.config();
    let p = proxy.clone();
    if !cfg.http_enabled {
        let _ = p.send_event(UserEvent::HttpTestResult {
            ok: false,
            detail: "局域网服务未启用".to_string(),
        });
        return;
    }

    let ip: std::net::IpAddr = target_host
        .as_deref()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let addr = std::net::SocketAddr::new(ip, cfg.http_port);
    let token = cfg.api_token;

    rt.spawn_blocking(move || {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Instant;

        let started = Instant::now();
        let timeout = Duration::from_millis(1600);
        let req = format!(
            "GET /api/status HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            addr, token
        );

        let result = (|| -> std::io::Result<(Vec<u8>, usize)> {
            let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
            stream.set_read_timeout(Some(timeout))?;
            stream.set_write_timeout(Some(timeout))?;
            stream.write_all(req.as_bytes())?;
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf)?;
            Ok((buf, n))
        })();

        let elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok((buf, n)) if n > 0 => {
                let text = String::from_utf8_lossy(&buf[..n]);
                let status_line = text.lines().next().unwrap_or("").trim();
                let is_ok = status_line.contains(" 200 ") || status_line.ends_with(" 200");
                let detail = if is_ok {
                    format!("200 OK · {} ms · {} 鉴权通过", elapsed_ms, ip)
                } else {
                    format!("响应异常：{} ({} ms)", status_line, elapsed_ms)
                };
                let _ = p.send_event(UserEvent::HttpTestResult { ok: is_ok, detail });
            }
            Ok(_) => {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: format!("连接 {} 后未收到响应", addr),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut
                || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: format!("访问 {} 超时（请检查端口或防火墙）", addr),
                });
            }
            Err(e) => {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: format!("无法连接 {}：{}", addr, e),
                });
            }
        }
    });
}

fn build_ui_payload(service: &AppService) -> serde_json::Value {
    let cfg = service.config();
    serde_json::json!({
        "snapshot": service.snapshot(),
        "config": cfg,
        "lan_ips": list_lan_ipv4_addresses(),
        "firewall_cmd": firewall_hint_command(cfg.http_port),
        "firewall_remove_cmd": "Remove-NetFirewallRule -DisplayName \"AirSwitch LAN API\"",
        "autostart_enabled": autostart::is_autostart_enabled(),
        "config_path": service.config_path().display().to_string(),
    })
}

fn position_popup_bottom_right(window: &tao::window::Window, width: f64, height: f64) {
    if let Some(monitor) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let logical_w = size.width as f64 / scale;
        let logical_h = size.height as f64 / scale;
        let x = (logical_w - width - 20.0).max(16.0);
        let y = (logical_h - height - 64.0).max(16.0);
        window.set_outer_position(LogicalPosition::new(x, y));
    }
}

fn apply_window_theme(window: &tao::window::Window, theme: &str) {
    let target = match theme {
        "dark" => Some(Theme::Dark),
        "light" => Some(Theme::Light),
        _ => None,
    };
    window.set_theme(target);
}
