pub mod app;
pub mod icons;
pub mod tray;
pub mod update_gate;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;

use crate::config::AppConfig;
use crate::model::ListeningMode;

pub const POPUP_SIZE: (f64, f64) = (360., 354.);
pub const DASHBOARD_SIZE: (f64, f64) = (500., 650.);
pub const MIN_DASHBOARD_SIZE: (f64, f64) = (440., 560.);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Popup,
}

impl Page {
    pub fn html(self) -> String {
        let template = match self {
            Self::Dashboard => include_str!("../../ui/dashboard.html"),
            Self::Popup => include_str!("../../ui/popup.html"),
        };
        let html = template
            .replace("/*shared.css*/", include_str!("../../ui/shared.css"))
            .replace("/*shared.js*/", include_str!("../../ui/shared.js"))
            .replace(
                "__DEVICES__",
                &STANDARD.encode(include_bytes!("../../assets/devices.webp")),
            );
        match self {
            Self::Dashboard => html,
            Self::Popup => html.replace(
                "__MOTION__",
                &STANDARD.encode(include_bytes!("../../assets/motion.webp")),
            ),
        }
    }

    pub fn parse(self, raw: &str) -> anyhow::Result<Action> {
        let action = serde_json::from_str(raw)?;
        match (&action, self) {
            (Action::Connect | Action::Release | Action::OpenBluetoothSettings, _)
            | (Action::PopupReady | Action::HidePopup, Self::Popup) => (),
            (Action::PopupReady | Action::HidePopup, _) | (_, Self::Popup) => {
                anyhow::bail!(
                    "{}",
                    crate::i18n::tr(
                        crate::i18n::current_lang(),
                        "Action does not match window",
                        "消息与窗口不匹配"
                    )
                )
            }
            _ => (),
        }
        Ok(action)
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    RequestState,
    PopupReady,
    HidePopup,
    OpenBluetoothSettings,
    PreviewPopup,
    Refresh,
    Connect,
    Release,
    SetMode { mode: ListeningMode },
    RegenerateToken,
    TestHttpApi { host: Option<String> },
    SaveConfig { config: Preferences },
}

/// Merge only edited settings into the current configuration. In particular
/// a stale form cannot restore an old token or change the server bind address.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct Preferences(serde_json::Map<String, serde_json::Value>);

impl Preferences {
    pub fn apply(self, base: &AppConfig) -> anyhow::Result<AppConfig> {
        let mut merged = serde_json::to_value(base)?;
        let lang = crate::i18n::current_lang();
        anyhow::ensure!(
            !self.0.is_empty(),
            "{}",
            crate::i18n::tr(lang, "No settings to save", "没有要保存的设置")
        );
        for (key, value) in self.0 {
            let valid = match key.as_str() {
                "theme" => matches!(value.as_str(), Some("light" | "dark" | "system")),
                "language" => matches!(value.as_str(), Some("system" | "en" | "zh-CN")),
                "popup_auto_hide_secs" => matches!(value.as_u64(), Some(2..=60)),
                "popup_cooldown_secs" => matches!(value.as_u64(), Some(1..=300)),
                "popup_min_rssi" => matches!(value.as_i64(), Some(-100..=-30)),
                "http_port" => matches!(value.as_u64(), Some(1024..=65535)),
                "launch_at_startup"
                | "target_device_address"
                | "ble_model_filter"
                | "target_device_name_filter"
                | "set_default_audio_on_connect"
                | "hotkey_toggle"
                | "hotkey_release"
                | "http_enabled"
                | "popup_enabled" => true,
                _ => false,
            };
            anyhow::ensure!(
                valid,
                "{}",
                lang.pick(
                    format!("Invalid setting {key}"),
                    format!("无效的设置项 {key}"),
                )
            );
            merged[key] = value;
        }
        Ok(serde_json::from_value(merged)?)
    }
}
