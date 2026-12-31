#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use airswitch::aap::transport::WindowsAapTransport;
use airswitch::bluetooth::windows_bt::WindowsBluetoothController;
use airswitch::config::AppConfig;
use airswitch::service::AppService;
use airswitch::ui::app::run_desktop_app;

fn main() -> anyhow::Result<()> {
    // Packaging smoke test. Load the runtime without touching the user's
    // configuration, hotkeys, Bluetooth devices, tray or local HTTP port.
    if std::env::args().any(|arg| arg == "--check-runtime") {
        wry::webview_version()?;
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let config_path = AppConfig::default_path();
    let config = AppConfig::load_or_create(&config_path).unwrap_or_else(|_| AppConfig::default());

    let bt = Arc::new(WindowsBluetoothController::new());
    let aap = Arc::new(WindowsAapTransport::new());
    let service = AppService::new(config_path, config, bt, aap);

    run_desktop_app(service, start_minimized)
}
