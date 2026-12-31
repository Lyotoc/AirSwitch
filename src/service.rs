use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use anyhow::Result;
use chrono::Utc;
use tokio::sync::broadcast;

use crate::aap::transport::{AapTransport, AapTransportError};
use crate::bluetooth::controller::{BluetoothController, SwitchResult};
use crate::config::AppConfig;
use crate::model::{
    AapStatus, AirPodsModel, BleProximityReading, CaseBattery, DeviceStatusSnapshot, ListeningMode,
    LogEntry, PairedDeviceInfo, PodBattery, parse_bt_address,
};
use crate::popup_debounce::{PopupDebouncer, PopupDecision, PopupTriggerReason};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_LOGS: usize = 80;

#[derive(Debug, Clone)]
pub enum AppEvent {
    StateUpdated,
    ShowPopup {
        reason: PopupTriggerReason,
    },
    ConfigChanged {
        http_restart_needed: bool,
        hotkeys_changed: bool,
    },
}

struct RuntimeState {
    paired_devices: Vec<PairedDeviceInfo>,
    selected_device: Option<PairedDeviceInfo>,
    is_default_audio_output: bool,
    latest_ble: Option<BleProximityReading>,
    listening_mode: ListeningMode,
    aap_status: AapStatus,
    ble_watcher_running: bool,
    http_running: bool,
    logs: VecDeque<LogEntry>,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            paired_devices: Vec::new(),
            selected_device: None,
            is_default_audio_output: false,
            latest_ble: None,
            listening_mode: ListeningMode::Unknown,
            aap_status: AapStatus::default(),
            ble_watcher_running: false,
            http_running: false,
            logs: VecDeque::with_capacity(MAX_LOGS),
        }
    }
}

pub struct AppService {
    config_path: PathBuf,
    config: RwLock<AppConfig>,
    state: RwLock<RuntimeState>,
    debouncer: Mutex<PopupDebouncer>,
    bt_op_lock: Mutex<()>,
    bt: Arc<dyn BluetoothController>,
    aap: Arc<dyn AapTransport>,
    events: broadcast::Sender<AppEvent>,
}

impl AppService {
    pub fn new(
        config_path: PathBuf,
        config: AppConfig,
        bt: Arc<dyn BluetoothController>,
        aap: Arc<dyn AapTransport>,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(64);
        let svc = Arc::new(Self {
            config_path,
            config: RwLock::new(config),
            state: RwLock::new(RuntimeState::default()),
            debouncer: Mutex::new(PopupDebouncer::new()),
            bt_op_lock: Mutex::new(()),
            bt,
            aap,
            events,
        });
        svc.refresh_bluetooth_state();
        svc
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }

    pub fn config(&self) -> AppConfig {
        self.config.read().unwrap().clone()
    }

    pub fn config_path(&self) -> &PathBuf {
        &self.config_path
    }

    pub fn set_ble_watcher_running(&self, running: bool) {
        self.state.write().unwrap().ble_watcher_running = running;
        let _ = self.events.send(AppEvent::StateUpdated);
    }

    pub fn set_http_running(&self, running: bool) {
        self.state.write().unwrap().http_running = running;
        let _ = self.events.send(AppEvent::StateUpdated);
    }

    pub fn push_log(&self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let mut st = self.state.write().unwrap();
        if st.logs.len() >= MAX_LOGS {
            st.logs.pop_front();
        }
        st.logs.push_back(LogEntry {
            timestamp: Utc::now(),
            level: level.to_string(),
            message: msg,
        });
    }

    /// Update config, persist to disk, and emit hot-reload notifications.
    pub fn update_config(&self, mut new_cfg: AppConfig) -> Result<AppConfig> {
        new_cfg.sanitize();
        let old_cfg = self.config();
        new_cfg.save(&self.config_path)?;

        let http_restart_needed = old_cfg.http_enabled != new_cfg.http_enabled
            || old_cfg.http_port != new_cfg.http_port
            || old_cfg.http_bind_host != new_cfg.http_bind_host;
        let hotkeys_changed = old_cfg.hotkey_toggle != new_cfg.hotkey_toggle
            || old_cfg.hotkey_release != new_cfg.hotkey_release;

        *self.config.write().unwrap() = new_cfg.clone();
        // If user changed BLE model filter, clear stale reading from a non-matching nearby device
        if old_cfg.ble_model_filter != new_cfg.ble_model_filter {
            let mut st = self.state.write().unwrap();
            if let Some(ble) = &st.latest_ble {
                if !matches_ble_model_filter(ble.model, &new_cfg.ble_model_filter) {
                    st.latest_ble = None;
                }
            }
        }
        self.refresh_bluetooth_state();
        self.push_log("INFO", "配置已保存并热生效");

        let _ = self.events.send(AppEvent::ConfigChanged {
            http_restart_needed,
            hotkeys_changed,
        });
        let _ = self.events.send(AppEvent::StateUpdated);
        Ok(new_cfg)
    }

    pub fn regenerate_token(&self) -> Result<String> {
        let mut cfg = self.config();
        let token = cfg.regenerate_token();
        self.update_config(cfg)?;
        self.push_log("INFO", "已重置局域网 API Token");
        Ok(token)
    }

    /// Refresh paired devices, active target AirPods selection, default audio status, and AAP probe.
    pub fn refresh_bluetooth_state(&self) {
        let cfg = self.config();
        let devices = match self.bt.list_paired_devices() {
            Ok(d) => d,
            Err(e) => {
                self.push_log("WARN", format!("枚举蓝牙设备失败: {}", e));
                return;
            }
        };

        let selected = pick_target_device(&devices, &cfg);
        let is_default_audio = selected
            .as_ref()
            .map(|d| self.bt.is_default_audio_output(&d.name))
            .unwrap_or(false);

        let ble_model = self.state.read().unwrap().latest_ble.as_ref().map(|b| b.model);
        let model = selected
            .as_ref()
            .and_then(|d| d.hardware_model)
            .or(ble_model);
        let aap_status = self.aap.probe_channel(
            selected.as_ref().map(|d| d.address),
            selected.as_ref().map(|d| d.connected).unwrap_or(false),
            model,
        );

        {
            let mut st = self.state.write().unwrap();
            st.paired_devices = devices;
            st.selected_device = selected;
            st.is_default_audio_output = is_default_audio;
            st.aap_status = aap_status;
        }
        let _ = self.events.send(AppEvent::StateUpdated);
    }

    /// Ingest a decoded Apple BLE Proximity Pairing packet and evaluate popup debouncer.
    pub fn handle_ble_reading(&self, reading: BleProximityReading) -> PopupDecision {
        let cfg = self.config();

        // Anti-crosstalk guard 1: respect explicit BLE model lock if configured.
        if !matches_ble_model_filter(reading.model, &cfg.ble_model_filter) {
            return PopupDecision::Suppress {
                reason: "model_filtered",
            };
        }

        // Anti-crosstalk guard 2: when in "auto" mode and Windows Bluetooth PnP has
        // authoritatively identified the paired AirPods hardware model (e.g. PID 0x201B -> AirPods 4 ANC),
        // ignore BLE advertisements from other nearby AirPods models (e.g. colleague's AirPods 3 / Pro 2).
        if cfg.ble_model_filter.eq_ignore_ascii_case("auto") || cfg.ble_model_filter.is_empty() {
            let hw_model = self
                .state
                .read()
                .unwrap()
                .selected_device
                .as_ref()
                .and_then(|d| d.hardware_model);
            if let Some(expected_model) = hw_model {
                if reading.model != expected_model {
                    return PopupDecision::Suppress {
                        reason: "pnp_model_mismatch",
                    };
                }
            }
        }

        // Anti-crosstalk guard 3: ignore distant neighbor broadcasts that are much weaker
        // than a recently observed closer AirPods.
        {
            let st = self.state.read().unwrap();
            if let Some(prev) = &st.latest_ble {
                let age = reading
                    .observed_at
                    .signed_duration_since(prev.observed_at)
                    .num_seconds();
                if age >= 0
                    && age <= 12
                    && prev.model != reading.model
                    && reading.rssi + 8 < prev.rssi
                {
                    return PopupDecision::Suppress {
                        reason: "weaker_nearby_device",
                    };
                }
            }
        }

        let decision = {
            let mut debouncer = self.debouncer.lock().unwrap();
            debouncer.evaluate(
                &reading,
                cfg.popup_enabled,
                cfg.popup_min_rssi,
                cfg.popup_cooldown_secs,
            )
        };

        let (bt_addr, connected, hw_model) = {
            let st = self.state.read().unwrap();
            (
                st.selected_device.as_ref().map(|d| d.address),
                st.selected_device.as_ref().map(|d| d.connected).unwrap_or(false),
                st.selected_device.as_ref().and_then(|d| d.hardware_model),
            )
        };
        let effective_model = hw_model.unwrap_or(reading.model);
        let aap_status = self.aap.probe_channel(bt_addr, connected, Some(effective_model));

        {
            let mut st = self.state.write().unwrap();
            st.latest_ble = Some(reading);
            st.aap_status = aap_status;
        }

        if let PopupDecision::Show { reason } = decision {
            self.push_log("INFO", format!("检测到靠近开盖事件 ({:?})，触发仿 Apple 弹窗", reason));
            let _ = self.events.send(AppEvent::ShowPopup { reason });
        }
        let _ = self.events.send(AppEvent::StateUpdated);
        decision
    }

    pub fn trigger_preview_popup(&self) {
        self.push_log("INFO", "手动触发靠近弹窗预览");
        let _ = self.events.send(AppEvent::ShowPopup {
            reason: PopupTriggerReason::ManualPreview,
        });
    }

    pub fn connect(&self) -> SwitchResult {
        let Ok(_guard) = self.bt_op_lock.try_lock() else {
            return SwitchResult {
                ok: false,
                connected: self
                    .state
                    .read()
                    .unwrap()
                    .selected_device
                    .as_ref()
                    .map(|d| d.connected)
                    .unwrap_or(false),
                audio_switched: false,
                elapsed_ms: 0,
                method: "busy".to_string(),
                message: "正在处理上一次蓝牙切换，请稍候".to_string(),
            };
        };

        self.refresh_bluetooth_state();
        let cfg = self.config();
        let target = self.state.read().unwrap().selected_device.clone();

        let Some(dev) = target else {
            let msg = "未找到已配对的 AirPods，请先在 Windows 蓝牙设置中配对或在设置页指定目标设备".to_string();
            self.push_log("WARN", &msg);
            return SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: 0,
                method: "none".to_string(),
                message: msg,
            };
        };

        let start = Instant::now();
        let res = match self.bt.connect(dev.address, &dev.name, cfg.set_default_audio_on_connect) {
            Ok(r) => r,
            Err(e) => SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                method: "error".to_string(),
                message: format!("连接 {} 失败: {}", dev.name, e),
            },
        };

        self.push_log(if res.ok { "INFO" } else { "WARN" }, &res.message);
        self.refresh_bluetooth_state();
        res
    }

    pub fn release(&self) -> SwitchResult {
        let Ok(_guard) = self.bt_op_lock.try_lock() else {
            return SwitchResult {
                ok: false,
                connected: self
                    .state
                    .read()
                    .unwrap()
                    .selected_device
                    .as_ref()
                    .map(|d| d.connected)
                    .unwrap_or(false),
                audio_switched: false,
                elapsed_ms: 0,
                method: "busy".to_string(),
                message: "正在处理上一次蓝牙切换，请稍候".to_string(),
            };
        };

        self.refresh_bluetooth_state();
        let target = self.state.read().unwrap().selected_device.clone();

        let Some(dev) = target else {
            let msg = "未找到已配对的 AirPods，无法执行释放".to_string();
            self.push_log("WARN", &msg);
            return SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: 0,
                method: "none".to_string(),
                message: msg,
            };
        };

        let start = Instant::now();
        let res = match self.bt.release(dev.address, &dev.name) {
            Ok(r) => r,
            Err(e) => SwitchResult {
                ok: false,
                connected: true,
                audio_switched: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                method: "error".to_string(),
                message: format!("释放 {} 失败: {}", dev.name, e),
            },
        };

        self.push_log(if res.ok { "INFO" } else { "WARN" }, &res.message);
        self.refresh_bluetooth_state();
        res
    }

    pub fn toggle_connection(&self) -> SwitchResult {
        self.refresh_bluetooth_state();
        let connected = self
            .state
            .read()
            .unwrap()
            .selected_device
            .as_ref()
            .map(|d| d.connected)
            .unwrap_or(false);

        if connected {
            self.release()
        } else {
            self.connect()
        }
    }

    pub fn set_listening_mode(&self, mode: ListeningMode) -> Result<ListeningMode, AapTransportError> {
        self.refresh_bluetooth_state();
        let (addr, connected, model) = {
            let st = self.state.read().unwrap();
            (
                st.selected_device.as_ref().map(|d| d.address),
                st.selected_device.as_ref().map(|d| d.connected).unwrap_or(false),
                st.selected_device
                    .as_ref()
                    .and_then(|d| d.hardware_model)
                    .or_else(|| st.latest_ble.as_ref().map(|b| b.model)),
            )
        };

        match self.aap.set_listening_mode(addr, connected, model, mode) {
            Ok(applied) => {
                {
                    let mut st = self.state.write().unwrap();
                    st.listening_mode = applied;
                }
                self.push_log("INFO", format!("已切换降噪模式为: {}", applied.display_zh()));
                let _ = self.events.send(AppEvent::StateUpdated);
                Ok(applied)
            }
            Err(err) => {
                self.push_log("WARN", format!("切换降噪模式失败: {}", err));
                let _ = self.events.send(AppEvent::StateUpdated);
                Err(err)
            }
        }
    }

    pub fn snapshot(&self) -> DeviceStatusSnapshot {
        let st = self.state.read().unwrap();
        let (device_name, target_address, connected, hw_model) = match &st.selected_device {
            Some(d) => (
                d.name.clone(),
                Some(d.address_formatted.clone()),
                d.connected,
                d.hardware_model,
            ),
            None => ("AirPods (未配对/未选择)".to_string(), None, false, None),
        };

        let resolved_model = hw_model.or_else(|| st.latest_ble.as_ref().map(|b| b.model));
        let model_display_name = resolved_model
            .map(|m| m.display_name())
            .unwrap_or_else(|| "等待 BLE 广播识别型号".to_string());
        let capabilities = resolved_model.map(|m| m.capabilities());

        let (left, right, case, rssi, last_ble_seen) = match &st.latest_ble {
            Some(b) => (
                b.left.clone(),
                b.right.clone(),
                b.case.clone(),
                Some(b.rssi),
                Some(b.observed_at),
            ),
            None => (
                PodBattery::default(),
                PodBattery::default(),
                CaseBattery::default(),
                None,
                None,
            ),
        };

        DeviceStatusSnapshot {
            version: APP_VERSION.to_string(),
            device_name,
            target_address,
            connected,
            is_default_audio_output: st.is_default_audio_output,
            model: resolved_model,
            model_display_name,
            capabilities,
            left,
            right,
            case,
            listening_mode: st.listening_mode,
            aap: st.aap_status.clone(),
            rssi,
            last_ble_seen,
            ble_watcher_running: st.ble_watcher_running,
            http_running: st.http_running,
            paired_devices: st.paired_devices.clone(),
            recent_logs: st.logs.iter().cloned().collect(),
        }
    }

    /// Helper for tests: inject a known model directly as if observed via BLE.
    pub fn set_ble_reading_for_test(&self, reading: BleProximityReading) {
        let _ = self.handle_ble_reading(reading);
    }

    pub fn detect_model_from_name(&self) -> Option<AirPodsModel> {
        let st = self.state.read().unwrap();
        if let Some(b) = &st.latest_ble {
            return Some(b.model);
        }
        None
    }
}

fn pick_target_device(devices: &[PairedDeviceInfo], cfg: &AppConfig) -> Option<PairedDeviceInfo> {
    if let Some(addr_str) = &cfg.target_device_address {
        if let Some(addr) = parse_bt_address(addr_str) {
            if let Some(found) = devices.iter().find(|d| d.address == addr) {
                return Some(found.clone());
            }
        }
    }

    let filter = cfg.target_device_name_filter.trim().to_ascii_lowercase();
    if !filter.is_empty() {
        if let Some(found) = devices
            .iter()
            .find(|d| d.name.to_ascii_lowercase().contains(&filter))
        {
            return Some(found.clone());
        }
    }

    devices.iter().find(|d| d.is_likely_airpods).cloned()
}

fn matches_ble_model_filter(model: AirPodsModel, filter: &str) -> bool {
    match filter.trim().to_ascii_lowercase().as_str() {
        "" | "auto" | "all" => true,
        "airpods_3" => model == AirPodsModel::AirPods3,
        "airpods_4" => model == AirPodsModel::AirPods4,
        "airpods_4_anc" => model == AirPodsModel::AirPods4Anc,
        "airpods_4_any" => matches!(model, AirPodsModel::AirPods4 | AirPodsModel::AirPods4Anc),
        "airpods_pro" => model == AirPodsModel::AirPodsPro,
        "airpods_pro_2" => matches!(
            model,
            AirPodsModel::AirPodsPro2Lightning | AirPodsModel::AirPodsPro2UsbC | AirPodsModel::AirPodsPro3
        ),
        "airpods_max" => matches!(model, AirPodsModel::AirPodsMax | AirPodsModel::AirPodsMaxUsbC),
        _ => true,
    }
}
