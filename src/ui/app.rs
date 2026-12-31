use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon as WindowIcon, Theme, WindowBuilder};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use wry::WebViewBuilder;

use crate::autostart;
use crate::ble::watcher::start_ble_watcher;
use crate::bluetooth::controller::SwitchResult;
use crate::config::{firewall_hint_command, list_lan_ipv4_addresses, AppConfig};
use crate::hotkey::{GlobalHotkeyManager, HotkeyAction};
use crate::http_api::{start_http_server, HttpServerHandle};
use crate::i18n::{set_active_lang, Lang};
use crate::model::ListeningMode;
use crate::service::{AppEvent, AppService};
use crate::ui::tray::{
    TrayController, MENU_ID_AUTOSTART, MENU_ID_CONNECT, MENU_ID_MODE_ADAPTIVE, MENU_ID_MODE_ANC,
    MENU_ID_MODE_OFF, MENU_ID_MODE_TRANSPARENCY, MENU_ID_OPEN_DASHBOARD, MENU_ID_PREVIEW_POPUP,
    MENU_ID_QUIT, MENU_ID_RELEASE,
};
use crate::ui::update_gate::PayloadGate;

use super::{Action, Page, DASHBOARD_SIZE, MIN_DASHBOARD_SIZE, POPUP_SIZE};

#[derive(Debug)]
enum UserEvent {
    StateUpdated,
    ShowPopup,
    OpenDashboard,
    Toast(String),
    HttpTestResult { ok: bool, detail: String },
    MenuAction(String),
    Hotkey(HotkeyAction),
    IpcMessage(Page, String),
    SwitchDone(Page, SwitchResult),
    Refreshed,
    RebindHotkeys,
}

struct View {
    page: Page,
    web: wry::WebView,
    ready: bool,
    gate: PayloadGate,
}

impl View {
    fn new(
        page: Page,
        window: &tao::window::Window,
        proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    ) -> Result<Self> {
        let web = WebViewBuilder::new()
            .with_transparent(page == Page::Popup)
            .with_html(page.html())
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(UserEvent::IpcMessage(page, req.body().clone()));
            })
            .build(window)?;
        Ok(Self {
            page,
            web,
            ready: false,
            gate: PayloadGate::default(),
        })
    }

    fn sync(&mut self, svc: &AppService, reveal: bool) {
        if !self.ready {
            return;
        }
        self.gate.deliver(
            svc.ui_revision(),
            reveal,
            || match self.page {
                Page::Popup => serde_json::to_string(&svc.popup_state()).expect("serialize popup"),
                Page::Dashboard => build_ui_payload(svc).to_string(),
            },
            |payload| {
                let js = match self.page {
                    Page::Popup => format!("window.__updatePopup({payload}, {reveal})"),
                    Page::Dashboard => format!("window.__updateAppState({payload})"),
                };
                self.web.evaluate_script(&js).is_ok()
            },
        );
    }

    fn notify(&self, callback: &str, value: impl serde::Serialize) {
        if let Ok(json) = serde_json::to_string(&value) {
            if let Err(error) = self
                .web
                .evaluate_script(&format!("window.{callback}?.({json})"))
            {
                tracing::warn!(?error, callback, "WebView notification failed");
            }
        }
    }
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
            .with_inner_size(LogicalSize::<f64>::from(DASHBOARD_SIZE))
            .with_min_inner_size(LogicalSize::<f64>::from(MIN_DASHBOARD_SIZE))
            .with_visible(!start_minimized);

        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder = builder.with_drag_and_drop(false);
        }

        builder.build(&event_loop)?
    };
    apply_window_theme(&dashboard_window, &service.config().theme);

    let mut dashboard = View::new(Page::Dashboard, &dashboard_window, proxy.clone())?;

    let initial_lang = service.lang();
    set_active_lang(initial_lang);
    let (popup_width, popup_height) = POPUP_SIZE;
    let popup_window = {
        let mut builder = WindowBuilder::new()
            .with_title(initial_lang.pick("AirPods Proximity Popup", "AirPods 靠近弹窗"))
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
    apply_window_theme(&popup_window, &service.config().theme);

    position_popup_bottom_right(&popup_window, popup_width, popup_height);

    let mut popup = View::new(Page::Popup, &popup_window, proxy.clone())?;

    // Build System Tray
    let initial_snap = service.snapshot();
    let initial_autostart = autostart::is_autostart_enabled();
    let mut tray = TrayController::build(&initial_snap, initial_autostart, initial_lang)?;

    // Register Global Hotkeys
    let cfg = service.config();
    let hk_proxy = proxy.clone();
    let warn_proxy = proxy.clone();
    let hk_service = service.clone();
    let hotkey_manager = match GlobalHotkeyManager::spawn(
        cfg.hotkey_toggle.clone(),
        cfg.hotkey_release.clone(),
        move |act| {
            let _ = hk_proxy.send_event(UserEvent::Hotkey(act));
        },
        move |warning| {
            hk_service.push_log("WARN", &warning);
            let _ = warn_proxy.send_event(UserEvent::Toast(warning));
        },
    ) {
        Ok((mgr, warnings)) => {
            for w in warnings {
                service.push_log("WARN", w);
            }
            Some(mgr)
        }
        Err(e) => {
            service.push_log(
                "WARN",
                initial_lang.pick(
                    format!("Failed to initialize global hotkeys: {}", e),
                    format!("初始化全局快捷键失败: {}", e),
                ),
            );
            None
        }
    };

    // Subscribe before starting producers. The first lid-open event can arrive
    // while the WebViews are still loading.
    let mut rx = service.subscribe();
    // Start WinRT BLE Proximity Advertisement Watcher
    let (ble_tx, mut ble_rx) = tokio::sync::mpsc::unbounded_channel();
    let _ble_handle = match start_ble_watcher(ble_tx) {
        Ok(h) => {
            service.set_ble_watcher_running(true);
            service.push_log(
                "INFO",
                initial_lang.pick(
                    "Started Windows BLE advertisement watcher (Apple 0x004C / 0x07)",
                    "已启动 Windows BLE 广播监听 (Apple 0x004C / 0x07)",
                ),
            );
            Some(h)
        }
        Err(e) => {
            service.set_ble_watcher_running(false);
            service.push_log(
                "WARN",
                initial_lang.pick(
                    format!(
                        "Failed to start BLE watcher (Bluetooth adapter may be missing): {}",
                        e
                    ),
                    format!("启动 BLE 监听失败（可能无蓝牙适配器）: {}", e),
                ),
            );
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
        let p = proxy.clone();
        let rt_clone = rt.clone();
        let svc_clone = service.clone();
        let http_clone = http_handle.clone();
        rt.spawn(async move {
            loop {
                use tokio::sync::broadcast::error::RecvError;
                let evt = match rx.recv().await {
                    Ok(evt) => evt,
                    Err(RecvError::Closed) => break,
                    // A lagged receiver still has later events. Reconcile the
                    // live config in case a hot-reload was in the lost batch.
                    Err(RecvError::Lagged(_)) => AppEvent::ConfigChanged {
                        http_restart_needed: true,
                        hotkeys_changed: true,
                    },
                };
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

    let mut rendered_revision = None;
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
                    popup.notify("__dismissPopup", ());
                    popup_window.set_visible(false);
                }
            }
            Event::UserEvent(user_event) => match user_event {
                UserEvent::StateUpdated => {
                    let revision = service.ui_revision();
                    if rendered_revision == Some(revision) {
                        return;
                    }
                    rendered_revision = Some(revision);
                    let lang = service.lang();
                    set_active_lang(lang);
                    popup_window
                        .set_title(lang.pick("AirPods Proximity Popup", "AirPods 靠近弹窗"));
                    let snap = service.snapshot();
                    tray.refresh(&snap, autostart::is_autostart_enabled(), lang);
                    apply_window_theme(&dashboard_window, &service.config().theme);
                    if dashboard_window.is_visible() {
                        dashboard.sync(&service, false);
                    }
                    if popup_window.is_visible() {
                        popup.sync(&service, false);
                    }
                }
                UserEvent::ShowPopup => {
                    position_popup_bottom_right(&popup_window, popup_width, popup_height);
                    popup.sync(&service, true);
                    popup_window.set_visible(true);
                }
                UserEvent::OpenDashboard => {
                    dashboard.sync(&service, false);
                    dashboard_window.set_visible(true);
                    dashboard_window.set_focus();
                }
                UserEvent::Toast(msg) => dashboard.notify("__onToast", msg),
                UserEvent::Refreshed => {
                    // Refresh LAN addresses and autostart even if no BLE fields changed.
                    dashboard.sync(&service, true);
                    dashboard.notify("__onRefresh", ());
                }
                UserEvent::SwitchDone(page, result) => {
                    let view = if page == Page::Popup {
                        &popup
                    } else {
                        &dashboard
                    };
                    view.notify("__onSwitchResult", &result);
                }
                UserEvent::HttpTestResult { ok, detail } => {
                    dashboard.notify(
                        "__onHttpTestResult",
                        serde_json::json!({ "ok": ok, "detail": detail }),
                    );
                }
                UserEvent::RebindHotkeys => {
                    if let Some(mgr) = &hotkey_manager {
                        let c = service.config();
                        if let Err(error) = mgr.rebind(c.hotkey_toggle, c.hotkey_release) {
                            let lang = service.lang();
                            let msg = lang.pick(
                                format!("Failed to update hotkeys: {error}"),
                                format!("无法更新快捷键: {error}"),
                            );
                            service.push_log("WARN", &msg);
                            dashboard.notify("__onToast", msg);
                        }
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
                    MENU_ID_MODE_OFF => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Off)
                    }
                    MENU_ID_MODE_ANC => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Anc)
                    }
                    MENU_ID_MODE_TRANSPARENCY => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Transparency)
                    }
                    MENU_ID_MODE_ADAPTIVE => {
                        spawn_mode_switch(&rt, &service, &proxy, ListeningMode::Adaptive)
                    }
                    MENU_ID_OPEN_DASHBOARD => {
                        let _ = proxy.send_event(UserEvent::OpenDashboard);
                    }
                    MENU_ID_PREVIEW_POPUP => {
                        service.trigger_preview_popup();
                    }
                    MENU_ID_AUTOSTART => {
                        let mut cfg = service.config();
                        cfg.launch_at_startup = !autostart::is_autostart_enabled();
                        let lang = service.lang();
                        let message = match save_settings(&service, cfg) {
                            Ok(saved) if saved.launch_at_startup => lang
                                .pick("Launch at startup enabled", "已开启开机自启")
                                .into(),
                            Ok(_) => lang
                                .pick("Launch at startup disabled", "已关闭开机自启")
                                .into(),
                            Err(e) => {
                                let msg = lang.pick(
                                    format!("Failed to update startup setting: {e}"),
                                    format!("修改开机自启失败: {e}"),
                                );
                                service.push_log("WARN", &msg);
                                msg
                            }
                        };
                        dashboard.notify("__onToast", message);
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
                UserEvent::IpcMessage(page, raw) => {
                    match page.parse(&raw) {
                        Ok(Action::RequestState) => {
                            dashboard.ready = true;
                            if dashboard_window.is_visible() {
                                dashboard.sync(&service, true);
                            }
                        }
                        Ok(Action::PopupReady) => {
                            popup.ready = true;
                            if popup_window.is_visible() {
                                popup.sync(&service, true);
                            }
                        }
                        Ok(Action::HidePopup) => popup_window.set_visible(false),
                        Ok(Action::OpenBluetoothSettings) => {
                            use windows::core::w;
                            use windows::Win32::UI::Shell::ShellExecuteW;
                            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
                            // SAFETY: fixed OS settings URI and verb, no user-supplied parameters.
                            let result = unsafe {
                                ShellExecuteW(
                                    None,
                                    w!("open"),
                                    w!("ms-settings:bluetooth"),
                                    None,
                                    None,
                                    SW_SHOWNORMAL,
                                )
                            };
                            if result.0 as usize <= 32 {
                                let view = if page == Page::Popup {
                                    &popup
                                } else {
                                    &dashboard
                                };
                                let msg = service.lang().pick(
                                    "Please open Windows Bluetooth settings manually",
                                    "请手动打开 Windows 蓝牙设置",
                                );
                                view.notify(
                                    "__onSwitchResult",
                                    serde_json::json!({"ok":false, "message":msg}),
                                );
                            } else if page == Page::Popup {
                                popup.notify("__dismissPopup", ());
                                popup_window.set_visible(false);
                            }
                        }
                        Ok(Action::PreviewPopup) => service.trigger_preview_popup(),
                        Ok(Action::Refresh) => {
                            let svc = service.clone();
                            let p = proxy.clone();
                            rt.spawn_blocking(move || {
                                svc.refresh_bluetooth_state();
                                let _ = p.send_event(UserEvent::Refreshed);
                            });
                        }
                        Ok(action @ (Action::Connect | Action::Release)) => {
                            let svc = service.clone();
                            let p = proxy.clone();
                            rt.spawn_blocking(move || {
                                let result = if matches!(action, Action::Connect) {
                                    svc.connect()
                                } else {
                                    svc.release()
                                };
                                let _ = p.send_event(UserEvent::SwitchDone(page, result));
                            });
                        }
                        Ok(Action::SetMode { mode }) => {
                            if mode != ListeningMode::Unknown {
                                spawn_mode_switch(&rt, &service, &proxy, mode);
                            } else {
                                dashboard.notify(
                                    "__onToast",
                                    service.lang().pick("Unsupported mode", "不支持此模式"),
                                );
                            }
                        }
                        Ok(Action::RegenerateToken) => match service.regenerate_token() {
                            Ok(_) => dashboard.notify(
                                "__onToast",
                                service
                                    .lang()
                                    .pick("Generated new API token", "已生成新 API Token"),
                            ),
                            Err(e) => dashboard.notify(
                                "__onToast",
                                service.lang().pick(
                                    format!("Failed to reset token: {e}"),
                                    format!("重置 Token 失败: {e}"),
                                ),
                            ),
                        },
                        Ok(Action::TestHttpApi { host }) => {
                            spawn_http_self_test(&rt, &service, &proxy, host)
                        }
                        Ok(Action::SaveConfig { config }) => {
                            let mut current = service.config();
                            current.launch_at_startup = autostart::is_autostart_enabled();
                            let prev_lang = service.lang();
                            let result = match config.apply(&current).and_then(|cfg| {
                                set_active_lang(Lang::resolve(&cfg.language));
                                save_settings(&service, cfg)
                            }) {
                                Ok(saved) => serde_json::json!({"ok":true, "config":saved}),
                                Err(e) => {
                                    set_active_lang(prev_lang);
                                    serde_json::json!({
                                        "ok":false,
                                        "message": service.lang().pick(
                                            format!("Save failed: {e}"),
                                            format!("保存失败，{e}"),
                                        ),
                                    })
                                }
                            };
                            dashboard.notify("__onConfigResult", result);
                        }
                        Err(e) => {
                            tracing::warn!(?page, "Invalid WebView action: {e}");
                            if page == Page::Dashboard {
                                dashboard.notify(
                                    "__onConfigResult",
                                    serde_json::json!({
                                        "ok":false,
                                        "message": service.lang().pick(
                                            "Invalid request, please check your settings",
                                            "请求无效，请检查设置",
                                        ),
                                    }),
                                );
                            }
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

fn save_settings(service: &AppService, cfg: AppConfig) -> Result<AppConfig> {
    let old = autostart::is_autostart_enabled();
    let changed = old != cfg.launch_at_startup;
    if changed {
        autostart::set_autostart_enabled(cfg.launch_at_startup)?;
    }
    let result = service.update_config(cfg);
    if changed && result.is_err() {
        if let Err(error) = autostart::set_autostart_enabled(old) {
            service.push_log(
                "WARN",
                service.lang().pick(
                    format!("Failed to restore startup setting: {error}"),
                    format!("还原开机自启失败: {error}"),
                ),
            );
        }
    }
    result
}

fn spawn_mode_switch(
    rt: &Arc<tokio::runtime::Runtime>,
    service: &Arc<AppService>,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
    mode: ListeningMode,
) {
    let svc = service.clone();
    let p = proxy.clone();
    rt.spawn_blocking(move || {
        let lang = svc.lang();
        match svc.set_listening_mode(mode) {
            Ok(m) => {
                let _ = p.send_event(UserEvent::Toast(lang.pick(
                    format!("Switched to {}", m.display_name(lang)),
                    format!("已切换为{}", m.display_name(lang)),
                )));
            }
            Err(e) => {
                let _ = p.send_event(UserEvent::Toast(e.localized_message(lang)));
            }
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
    let lang = Lang::resolve(&cfg.language);
    if !cfg.http_enabled {
        service.set_http_running(false);
        service.push_log(
            "INFO",
            lang.pick(
                "LAN HTTP server disabled by configuration",
                "局域网 HTTP 服务已按配置关闭",
            ),
        );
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
                let lang = svc.lang();
                svc.push_log(
                    "ERROR",
                    lang.pick(
                        format!(
                            "Failed to start LAN HTTP server ({}:{}): {}",
                            cfg.http_bind_host, cfg.http_port, e
                        ),
                        format!(
                            "启动局域网 HTTP 服务 ({}:{}) 失败: {}",
                            cfg.http_bind_host, cfg.http_port, e
                        ),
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
    let lang = Lang::resolve(&cfg.language);
    let p = proxy.clone();
    if !cfg.http_enabled {
        let _ = p.send_event(UserEvent::HttpTestResult {
            ok: false,
            detail: lang
                .pick("LAN server is disabled", "局域网服务未启用")
                .to_string(),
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
                    lang.pick(
                        format!("200 OK · {} ms · {} authenticated", elapsed_ms, ip),
                        format!("200 OK · {} ms · {} 鉴权通过", elapsed_ms, ip),
                    )
                } else {
                    lang.pick(
                        format!("Unexpected response: {} ({} ms)", status_line, elapsed_ms),
                        format!("响应异常：{} ({} ms)", status_line, elapsed_ms),
                    )
                };
                let _ = p.send_event(UserEvent::HttpTestResult { ok: is_ok, detail });
            }
            Ok(_) => {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: lang.pick(
                        format!("Connected to {} but received no response", addr),
                        format!("连接 {} 后未收到响应", addr),
                    ),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut
                || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: lang.pick(
                        format!("Request to {} timed out (check port or firewall)", addr),
                        format!("访问 {} 超时（请检查端口或防火墙）", addr),
                    ),
                });
            }
            Err(e) => {
                let _ = p.send_event(UserEvent::HttpTestResult {
                    ok: false,
                    detail: lang.pick(
                        format!("Could not connect to {}: {}", addr, e),
                        format!("无法连接 {}：{}", addr, e),
                    ),
                });
            }
        }
    });
}

fn build_ui_payload(service: &AppService) -> serde_json::Value {
    let cfg = service.config();
    let lang = Lang::resolve(&cfg.language);
    serde_json::json!({
        "snapshot": service.snapshot(),
        "config": cfg,
        "resolved_language": lang.code(),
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
