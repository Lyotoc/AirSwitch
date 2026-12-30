use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rand::Rng;
use serde::{Deserialize, Serialize};

pub const DEFAULT_HTTP_PORT: u16 = 17321;
pub const DEFAULT_HOTKEY_TOGGLE: &str = "Ctrl+Alt+A";
pub const DEFAULT_HOTKEY_RELEASE: &str = "Ctrl+Alt+S";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    /// Preferred Bluetooth MAC address (e.g. "AA:BB:CC:DD:EE:FF"). If empty, auto-matches paired AirPods.
    pub target_device_address: Option<String>,
    /// Optional friendly device name filter (defaults to matching "AirPods").
    pub target_device_name_filter: String,
    /// BLE model anti-crosstalk filter: "auto" | "airpods_3" | "airpods_4" | "airpods_4_anc" | "airpods_pro" | "airpods_pro_2" | "airpods_max".
    pub ble_model_filter: String,
    /// Automatically switch Windows default audio output to AirPods after connecting.
    pub set_default_audio_on_connect: bool,

    /// Global hotkey to toggle Connect / Fast Release.
    pub hotkey_toggle: String,
    /// Global hotkey to immediately release AirPods back to iPhone.
    pub hotkey_release: String,

    /// Enable built-in LAN HTTP server for iPhone Shortcuts.
    pub http_enabled: bool,
    /// Bind address (default "0.0.0.0" to accept LAN requests from iPhone).
    pub http_bind_host: String,
    /// HTTP listen port (default 17321).
    pub http_port: u16,
    /// Random Bearer / query token for authenticating iPhone Shortcuts requests.
    pub api_token: String,

    /// Enable Apple-style proximity / lid-open popup card.
    pub popup_enabled: bool,
    /// Seconds before the popup auto-hides.
    pub popup_auto_hide_secs: u64,
    /// Cooldown seconds between popups for the same lid-open event.
    pub popup_cooldown_secs: u64,
    /// Minimum BLE RSSI (dBm) required to trigger proximity popup (e.g. -75).
    pub popup_min_rssi: i16,
    /// UI theme preference: "system" | "dark" | "light".
    pub theme: String,

    /// Autostart with Windows (HKCU\...\Run). Defaults to false and is never enabled automatically.
    pub launch_at_startup: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            target_device_address: None,
            target_device_name_filter: "AirPods".to_string(),
            ble_model_filter: "auto".to_string(),
            set_default_audio_on_connect: true,
            hotkey_toggle: DEFAULT_HOTKEY_TOGGLE.to_string(),
            hotkey_release: DEFAULT_HOTKEY_RELEASE.to_string(),
            http_enabled: true,
            http_bind_host: "0.0.0.0".to_string(),
            http_port: DEFAULT_HTTP_PORT,
            api_token: generate_api_token(),
            popup_enabled: true,
            popup_auto_hide_secs: 6,
            popup_cooldown_secs: 20,
            popup_min_rssi: -75,
            theme: "system".to_string(),
            launch_at_startup: false,
        }
    }
}

impl AppConfig {
    /// Default config path: `%APPDATA%\AirSwitch\config.json` on Windows.
    pub fn default_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata)
                .join("AirSwitch")
                .join("config.json");
        }
        if let Some(proj) = directories::ProjectDirs::from("com", "AirSwitch", "AirSwitch") {
            return proj.config_dir().join("config.json");
        }
        PathBuf::from("config.json")
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let content = fs::read_to_string(path)
                .with_context(|| format!("failed to read config at {}", path.display()))?;
            let mut cfg: AppConfig = serde_json::from_str(&content)
                .with_context(|| format!("failed to parse config JSON at {}", path.display()))?;
            cfg.sanitize();
            Ok(cfg)
        } else {
            let mut cfg = AppConfig::default();
            cfg.sanitize();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create config dir {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &json)
            .with_context(|| format!("failed to write temp config {}", tmp.display()))?;
        fs::rename(&tmp, path)
            .or_else(|_| {
                // Fallback on Windows if target exists and atomic rename fails
                fs::write(path, &json)?;
                let _ = fs::remove_file(&tmp);
                Ok::<(), std::io::Error>(())
            })
            .with_context(|| format!("failed to persist config to {}", path.display()))?;
        Ok(())
    }

    pub fn sanitize(&mut self) {
        if self.api_token.trim().is_empty() {
            self.api_token = generate_api_token();
        }
        if self.http_port == 0 {
            self.http_port = DEFAULT_HTTP_PORT;
        }
        if self.http_bind_host.trim().is_empty() {
            self.http_bind_host = "0.0.0.0".to_string();
        }
        if self.popup_auto_hide_secs < 2 {
            self.popup_auto_hide_secs = 2;
        }
        if self.popup_auto_hide_secs > 60 {
            self.popup_auto_hide_secs = 60;
        }
        if self.popup_cooldown_secs < 1 {
            self.popup_cooldown_secs = 1;
        }
        if self.target_device_name_filter.trim().is_empty() {
            self.target_device_name_filter = "AirPods".to_string();
        }
        if self.ble_model_filter.trim().is_empty() {
            self.ble_model_filter = "auto".to_string();
        }
        if let Some(addr) = &self.target_device_address {
            if addr.trim().is_empty() {
                self.target_device_address = None;
            }
        }
    }

    pub fn regenerate_token(&mut self) -> String {
        self.api_token = generate_api_token();
        self.api_token.clone()
    }
}

/// Generate a 32-character URL-safe alphanumeric token (safe for iOS Shortcuts query params & headers).
pub fn generate_api_token() -> String {
    const CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::rng();
    (0..32)
        .map(|_| {
            let idx = rng.random_range(0..CHARSET.len());
            CHARSET[idx] as char
        })
        .collect()
}

/// Discover non-loopback IPv4 LAN addresses on this machine for display in the Settings UI.
pub fn list_lan_ipv4_addresses() -> Vec<String> {
    let mut ips = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let IpAddr::V4(v4) = iface.ip() {
                // Skip link-local 169.254.x.x
                if v4.is_link_local() {
                    continue;
                }
                let s = v4.to_string();
                if !ips.contains(&s) {
                    ips.push(s);
                }
            }
        }
    }
    ips.sort_by(|a, b| {
        // Prioritize private LAN subnets (192.168.x.x, 10.x.x.x, 172.16-31.x.x)
        let score = |ip: &str| {
            if ip.starts_with("192.168.") {
                0
            } else if ip.starts_with("10.") {
                1
            } else if ip.starts_with("172.") {
                2
            } else {
                3
            }
        };
        score(a).cmp(&score(b)).then_with(|| a.cmp(b))
    });
    ips
}

/// Generate a copyable Windows Firewall PowerShell reference command (read-only hint; never executed automatically).
pub fn firewall_hint_command(port: u16) -> String {
    format!(
        "New-NetFirewallRule -DisplayName \"AirSwitch LAN API\" -Direction Inbound -Protocol TCP -LocalPort {} -Profile Private -Action Allow",
        port
    )
}
