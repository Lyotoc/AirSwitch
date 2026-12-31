//! Exercise the embedded pages in isolated WebView2 windows with synthetic devices.
use airswitch::aap::transport::MockAapTransport;
use airswitch::ble::parser::{build_test_proximity_packet, parse_apple_proximity_packet};
use airswitch::bluetooth::controller::MockBluetoothController;
use airswitch::config::AppConfig;
use airswitch::service::AppService;
use airswitch::ui::{Page, DASHBOARD_SIZE, MIN_DASHBOARD_SIZE, POPUP_SIZE};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use webview2_com::{
    CapturePreviewCompletedHandler,
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::core::HSTRING;
use windows::Win32::System::Com::{STGM_CREATE, STGM_SHARE_EXCLUSIVE, STGM_WRITE};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use wry::{WebView, WebViewBuilder, WebViewExtWindows};

fn capture(view: &WebView, name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let dir = std::path::Path::new("target/ui-check");
    std::fs::create_dir_all(dir)?;
    let path = dir.canonicalize()?.join(format!("{name}.png"));
    let flags = STGM_CREATE | STGM_WRITE | STGM_SHARE_EXCLUSIVE;
    // SAFETY: all COM operations and the completion callback run on the WebView thread.
    let stream = unsafe {
        SHCreateStreamOnFileEx(&HSTRING::from(path.as_os_str()), flags.0, 0, true, None)?
    };
    let webview = view.webview();
    CapturePreviewCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            webview
                .CapturePreview(
                    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                    &stream,
                    &handler,
                )
                .map_err(Into::into)
        }),
        Box::new(|result| result),
    )?;
    anyhow::ensure!(
        path.metadata()?.len() > 1024,
        "empty WebView capture {name}"
    );
    Ok(())
}

// Override media features only in the isolated test view, never in Windows.
fn emulate_media(view: &WebView, reduced: bool) -> anyhow::Result<()> {
    let params = serde_json::json!({"features":[
        {"name":"prefers-color-scheme","value": if reduced { "dark" } else { "light" }},
        {"name":"prefers-reduced-motion","value": if reduced { "reduce" } else { "no-preference" }},
    ]});
    let core = view.webview();
    webview2_com::CallDevToolsProtocolMethodCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            core.CallDevToolsProtocolMethod(
                windows::core::w!("Emulation.setEmulatedMedia"),
                &HSTRING::from(params.to_string()),
                &handler,
            )
            .map_err(Into::into)
        }),
        Box::new(|result, _| result),
    )?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut events = EventLoopBuilder::<String>::with_user_event().build();
    let frames = std::env::args().any(|a| a == "--frames");
    let config = AppConfig {
        api_token: "ui-test-local-token-9876".into(),
        ..AppConfig::default()
    };
    let service = AppService::new(
        "unused".into(),
        config,
        Arc::new(MockBluetoothController::with_airpods(
            "AirPods 4",
            0x112233445566,
            true,
        )),
        Arc::new(MockAapTransport::new(true)),
    );
    let packet = build_test_proximity_packet(
        0x1B20, false, 9, 8, 6, false, false, true, false, false, true, true, 1,
    );
    service.handle_ble_reading(parse_apple_proximity_packet(
        0x4c,
        &packet,
        -48,
        1,
        "2026-01-01T01:41:00Z".parse()?,
    )?);
    service.set_http_running(true);
    let state = serde_json::json!({"snapshot":service.snapshot(),"config":service.config(),"resolved_language":service.lang().code(),"lan_ips":["192.0.2.5"],"autostart_enabled":false,"config_path":"AirSwitch/config.json","firewall_cmd":"Test"});
    for (name, page, (width, height)) in [
        ("popup", Page::Popup, POPUP_SIZE),
        ("dashboard", Page::Dashboard, DASHBOARD_SIZE),
        ("small-popup", Page::Popup, (344., 316.)),
        ("small-dashboard", Page::Dashboard, MIN_DASHBOARD_SIZE),
        ("medium-dashboard", Page::Dashboard, (460., 610.)),
        ("standard-dashboard", Page::Dashboard, (440., 631.)),
    ] {
        let state = if page == Page::Popup {
            serde_json::to_value(service.popup_state())?
        } else {
            state.clone()
        };
        let html = page.html();
        let window = WindowBuilder::new()
            .with_visible(false)
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(width, height))
            .build(&events)?;
        let proxy = events.create_proxy();
        let view = WebViewBuilder::new()
            .with_focused(false)
            .with_transparent(page == Page::Popup)
            .with_initialization_script(format!(
                "window.scenario='{name}';window.recordFrames={frames};window.fixture={state};\n{}",
                include_str!("../tests/ui.js")
            ))
            .with_html(html)
            .with_ipc_handler(move |msg| {
                let _ = proxy.send_event(msg.body().clone());
            })
            .build(&window)?;
        let deadline = Instant::now() + Duration::from_secs(if frames { 130 } else { 35 });
        let mut passed = false;
        events.run_return(|event, _, flow| {
            *flow = ControlFlow::WaitUntil(deadline);
            if Instant::now() >= deadline {
                *flow = ControlFlow::Exit;
                return;
            }
            if let Event::UserEvent(msg) = event {
                if let Some(id) = msg.strip_prefix("capture:") {
                    capture(&view, id).unwrap();
                    view.evaluate_script("window.captured()").unwrap();
                } else if msg == "reduce" || msg == "normal" {
                    emulate_media(&view, msg == "reduce").unwrap();
                    view.evaluate_script("window.emulated()").unwrap();
                } else if msg == "passed" {
                    passed = true;
                    *flow = ControlFlow::Exit;
                } else if let Some(err) = msg.strip_prefix("failed:") {
                    eprintln!("{err}");
                    *flow = ControlFlow::Exit;
                } else if msg.starts_with('{') {
                    if let Err(error) = page.parse(&msg).and_then(|action| {
                        if let airswitch::ui::Action::SaveConfig { config } = action {
                            config.apply(&service.config())?;
                        }
                        Ok(())
                    }) {
                        eprintln!("invalid action: {error}");
                        *flow = ControlFlow::Exit;
                        return;
                    }
                    view.evaluate_script(&format!("window.actions.push({msg})"))
                        .unwrap();
                } else {
                    println!("{name} {msg}");
                }
            }
        });
        anyhow::ensure!(passed, "{name} WebView2 checks failed or timed out");
        println!("PASS {name}");
    }
    Ok(())
}
