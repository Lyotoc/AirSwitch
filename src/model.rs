use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Known AirPods hardware models identified from Apple BLE Proximity Pairing (`0x004C` / `0x07`).
///
/// Model IDs are represented in big-endian wire order (i.e. `u16::from_be_bytes([data[3], data[4]])`).
/// For example, raw BLE bytes `[0x13, 0x20]` correspond to `0x1320` (AirPods 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AirPodsModel {
    AirPods1,
    AirPods2,
    AirPods3,
    AirPods4,
    AirPods4Anc,
    AirPodsPro,
    AirPodsPro2Lightning,
    AirPodsPro2UsbC,
    AirPodsPro3,
    AirPodsMax,
    AirPodsMaxUsbC,
    Unknown(u16),
}

impl AirPodsModel {
    /// Identify AirPods model from the 2-byte big-endian model ID found at `data[3..=4]`
    /// of Apple's `0x07` Proximity Pairing manufacturer data payload.
    pub fn from_model_id(id: u16) -> Self {
        match id {
            0x0220 => Self::AirPods1,
            0x0F20 => Self::AirPods2,
            0x1320 => Self::AirPods3,
            0x1920 => Self::AirPods4,
            0x1B20 => Self::AirPods4Anc,
            0x0E20 => Self::AirPodsPro,
            0x1420 => Self::AirPodsPro2Lightning,
            0x2420 => Self::AirPodsPro2UsbC,
            0x2720 => Self::AirPodsPro3,
            0x0A20 => Self::AirPodsMax,
            0x1F20 => Self::AirPodsMaxUsbC,
            other => Self::Unknown(other),
        }
    }

    /// Identify AirPods model from Windows Bluetooth PnP / SDP Product ID (little-endian USB/BT PID),
    /// e.g. `VID&0001004C_PID&201B` -> `0x201B` -> `AirPods4Anc` (byte-swapped equivalent of BLE `0x1B20`).
    pub fn from_pnp_product_id(pid: u16) -> Self {
        Self::from_model_id(pid.swap_bytes())
    }

    pub fn model_id(self) -> u16 {
        match self {
            Self::AirPods1 => 0x0220,
            Self::AirPods2 => 0x0F20,
            Self::AirPods3 => 0x1320,
            Self::AirPods4 => 0x1920,
            Self::AirPods4Anc => 0x1B20,
            Self::AirPodsPro => 0x0E20,
            Self::AirPodsPro2Lightning => 0x1420,
            Self::AirPodsPro2UsbC => 0x2420,
            Self::AirPodsPro3 => 0x2720,
            Self::AirPodsMax => 0x0A20,
            Self::AirPodsMaxUsbC => 0x1F20,
            Self::Unknown(id) => id,
        }
    }

    pub fn display_name(self) -> String {
        self.display_name_for(crate::i18n::current_lang())
    }

    pub fn display_name_for(self, lang: crate::i18n::Lang) -> String {
        match self {
            Self::AirPods1 => lang
                .pick("AirPods (1st gen)", "AirPods (第 1 代)")
                .to_string(),
            Self::AirPods2 => lang
                .pick("AirPods (2nd gen)", "AirPods (第 2 代)")
                .to_string(),
            Self::AirPods3 => "AirPods 3".to_string(),
            Self::AirPods4 => "AirPods 4".to_string(),
            Self::AirPods4Anc => lang
                .pick("AirPods 4 (ANC)", "AirPods 4 (主动降噪版)")
                .to_string(),
            Self::AirPodsPro => "AirPods Pro".to_string(),
            Self::AirPodsPro2Lightning => "AirPods Pro 2 (Lightning)".to_string(),
            Self::AirPodsPro2UsbC => "AirPods Pro 2 (USB-C)".to_string(),
            Self::AirPodsPro3 => "AirPods Pro 3".to_string(),
            Self::AirPodsMax => "AirPods Max".to_string(),
            Self::AirPodsMaxUsbC => "AirPods Max (USB-C)".to_string(),
            Self::Unknown(id) => lang.pick(
                format!("AirPods (Unknown 0x{:04X})", id),
                format!("AirPods (未知型号 0x{:04X})", id),
            ),
        }
    }

    pub fn capabilities(self) -> ModelCapabilities {
        match self {
            Self::AirPods1 | Self::AirPods2 | Self::AirPods3 | Self::AirPods4 => {
                ModelCapabilities {
                    supports_anc: false,
                    supports_transparency: false,
                    supports_adaptive: false,
                    has_charging_case: true,
                    has_dual_pods: true,
                }
            }
            Self::AirPods4Anc
            | Self::AirPodsPro2Lightning
            | Self::AirPodsPro2UsbC
            | Self::AirPodsPro3 => ModelCapabilities {
                supports_anc: true,
                supports_transparency: true,
                supports_adaptive: true,
                has_charging_case: true,
                has_dual_pods: true,
            },
            Self::AirPodsPro => ModelCapabilities {
                supports_anc: true,
                supports_transparency: true,
                supports_adaptive: false,
                has_charging_case: true,
                has_dual_pods: true,
            },
            Self::AirPodsMax | Self::AirPodsMaxUsbC => ModelCapabilities {
                supports_anc: true,
                supports_transparency: true,
                supports_adaptive: false,
                has_charging_case: false,
                has_dual_pods: false,
            },
            Self::Unknown(_) => ModelCapabilities {
                supports_anc: false,
                supports_transparency: false,
                supports_adaptive: false,
                has_charging_case: true,
                has_dual_pods: true,
            },
        }
    }

    pub fn supports_mode(self, mode: ListeningMode) -> bool {
        let caps = self.capabilities();
        match mode {
            ListeningMode::Off => caps.supports_anc || caps.supports_transparency,
            ListeningMode::Anc => caps.supports_anc,
            ListeningMode::Transparency => caps.supports_transparency,
            ListeningMode::Adaptive => caps.supports_adaptive,
            ListeningMode::Unknown => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub supports_anc: bool,
    pub supports_transparency: bool,
    pub supports_adaptive: bool,
    pub has_charging_case: bool,
    pub has_dual_pods: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ListeningMode {
    Off,
    Anc,
    Transparency,
    Adaptive,
    #[default]
    Unknown,
}

impl ListeningMode {
    pub fn from_api_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "关闭" => Some(Self::Off),
            "anc" | "noise_cancellation" | "降噪" => Some(Self::Anc),
            "transparency" | "通透" => Some(Self::Transparency),
            "adaptive" | "自适应" => Some(Self::Adaptive),
            _ => None,
        }
    }

    pub fn as_api_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Anc => "anc",
            Self::Transparency => "transparency",
            Self::Adaptive => "adaptive",
            Self::Unknown => "unknown",
        }
    }

    pub fn display_zh(self) -> &'static str {
        self.display_name(crate::i18n::Lang::ZhCn)
    }

    pub fn display_name(self, lang: crate::i18n::Lang) -> &'static str {
        match self {
            Self::Off => lang.pick("Off", "关闭"),
            Self::Anc => lang.pick("Noise Cancellation", "主动降噪"),
            Self::Transparency => lang.pick("Transparency", "通透模式"),
            Self::Adaptive => lang.pick("Adaptive Audio", "自适应音频"),
            Self::Unknown => lang.pick("Unknown", "未知"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PodBattery {
    /// Percentage 0..=100 (Apple BLE reports in 10% increments), `None` when unavailable (`0x0F`).
    pub level: Option<u8>,
    pub charging: bool,
    pub in_ear: bool,
    pub in_case: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CaseBattery {
    pub level: Option<u8>,
    pub charging: bool,
    pub lid_open: bool,
    /// 3-bit rolling lid open/close counter from Apple Continuity byte 8 (`data[8] & 0x07`).
    pub lid_open_counter: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleProximityReading {
    pub model: AirPodsModel,
    pub model_id_hex: String,
    pub left: PodBattery,
    pub right: PodBattery,
    pub case: CaseBattery,
    pub is_flipped: bool,
    pub both_in_case: bool,
    pub rssi: i16,
    pub ble_address: u64,
    pub color_byte: u8,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceInfo {
    pub name: String,
    pub address: u64,
    pub address_formatted: String,
    pub connected: bool,
    pub remembered: bool,
    pub is_likely_airpods: bool,
    /// Authoritative hardware model resolved from Windows Bluetooth PnP (`VID&0001004C_PID&XXXX`).
    #[serde(default)]
    pub hardware_model: Option<AirPodsModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AapChannelState {
    NotApplicable,
    Ready,
    UnavailableOnWindows,
    Disconnected,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AapStatus {
    pub state: AapChannelState,
    pub supported_by_model: bool,
    pub can_control_on_host: bool,
    pub reason: String,
    pub psm: u16,
}

impl Default for AapStatus {
    fn default() -> Self {
        let lang = crate::i18n::current_lang();
        Self {
            state: AapChannelState::Disconnected,
            supported_by_model: false,
            can_control_on_host: false,
            reason: lang
                .pick(
                    "No ANC-capable AirPods model detected yet",
                    "尚未检测到支持降噪控制的 AirPods 型号",
                )
                .to_string(),
            psm: 0x1001,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: DateTime<Utc>,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceStatusSnapshot {
    pub version: String,
    pub device_name: String,
    pub target_address: Option<String>,
    pub connected: bool,
    pub is_default_audio_output: bool,
    pub model: Option<AirPodsModel>,
    pub model_display_name: String,
    pub capabilities: Option<ModelCapabilities>,
    pub left: PodBattery,
    pub right: PodBattery,
    pub case: CaseBattery,
    pub listening_mode: ListeningMode,
    pub aap: AapStatus,
    pub rssi: Option<i16>,
    pub last_ble_seen: Option<DateTime<Utc>>,
    pub ble_watcher_running: bool,
    pub http_running: bool,
    pub paired_devices: Vec<PairedDeviceInfo>,
    pub recent_logs: Vec<LogEntry>,
}

pub fn format_bt_address(addr: u64) -> String {
    let bytes = addr.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]
    )
}

pub fn parse_bt_address(text: &str) -> Option<u64> {
    let cleaned: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if cleaned.len() != 12 {
        return None;
    }
    u64::from_str_radix(&cleaned, 16).ok()
}
