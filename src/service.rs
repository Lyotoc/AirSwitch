use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use anyhow::Result;
use chrono::Utc;
use tokio::sync::broadcast;

use crate::aap::transport::{AapTransport, AapTransportError};
use crate::bluetooth::controller::{BluetoothController, SwitchResult};
use crate::config::AppConfig;
use crate::i18n::Lang;
use crate::model::{
    parse_bt_address, AapStatus, AirPodsModel, BleProximityReading, CaseBattery,
    DeviceStatusSnapshot, ListeningMode, LogEntry, PairedDeviceInfo, PodBattery,
};
use crate::popup_debounce::{PopupDebouncer, PopupDecision, PopupTriggerReason};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_LOGS: usize = 80;

/// Everything the proximity card needs. Never clone the dashboard's logs, token
/// or paired addresses into the transparent WebView.
#[derive(Debug, serde::Serialize)]
pub struct PopupState {
    pub device_name: String,
    pub paired: bool,
    pub connected: bool,
    pub left: PodBattery,
    pub right: PodBattery,
    pub case: CaseBattery,
    pub theme: String,
    pub language: String,
    pub popup_auto_hide_secs: u64,
}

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
    displayed_rssi: Option<i16>,
    debouncer: PopupDebouncer,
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
            displayed_rssi: None,
            debouncer: PopupDebouncer::new(),
            listening_mode: ListeningMode::Unknown,
            aap_status: AapStatus::default(),
            ble_watcher_running: false,
            http_running: false,
            logs: VecDeque::with_capacity(MAX_LOGS),
        }
    }
}

impl RuntimeState {
    fn forget_reading(&mut self) {
        self.latest_ble = None;
        self.displayed_rssi = None;
        self.debouncer.reset();
        self.listening_mode = ListeningMode::Unknown;
    }
}

pub struct AppService {
    config_path: PathBuf,
    config: RwLock<AppConfig>,
    state: RwLock<RuntimeState>,
    bt_op_lock: Mutex<()>,
    bt: Arc<dyn BluetoothController>,
    aap: Arc<dyn AapTransport>,
    events: broadcast::Sender<AppEvent>,
    ui_revision: AtomicU64,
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
            bt_op_lock: Mutex::new(()),
            bt,
            aap,
            events,
            ui_revision: AtomicU64::new(0),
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

    pub fn lang(&self) -> Lang {
        Lang::resolve(&self.config.read().unwrap().language)
    }

    pub fn config_path(&self) -> &PathBuf {
        &self.config_path
    }

    /// Monotonic revision of state that is worth repainting in the UI.
    /// BLE advertisements can arrive many times per second, so callers should
    /// use this instead of assuming every packet needs a WebView update.
    pub fn ui_revision(&self) -> u64 {
        self.ui_revision.load(Ordering::Relaxed)
    }

    fn emit_state_updated(&self) {
        self.ui_revision.fetch_add(1, Ordering::Relaxed);
        let _ = self.events.send(AppEvent::StateUpdated);
    }

    pub fn set_ble_watcher_running(&self, running: bool) {
        let changed = {
            let mut state = self.state.write().unwrap();
            let changed = state.ble_watcher_running != running;
            state.ble_watcher_running = running;
            changed
        };
        if changed {
            self.emit_state_updated();
        }
    }

    pub fn set_http_running(&self, running: bool) {
        let changed = {
            let mut state = self.state.write().unwrap();
            let changed = state.http_running != running;
            state.http_running = running;
            changed
        };
        if changed {
            self.emit_state_updated();
        }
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
        drop(st);
        self.emit_state_updated();
    }

    /// Update config, persist to disk, and emit hot-reload notifications.
    pub fn update_config(&self, mut new_cfg: AppConfig) -> Result<AppConfig> {
        new_cfg.sanitize();
        let old_cfg = self.config();
        let lang = Lang::resolve(&new_cfg.language);
        let hotkeys_changed = old_cfg.hotkey_toggle != new_cfg.hotkey_toggle
            || old_cfg.hotkey_release != new_cfg.hotkey_release;
        if hotkeys_changed {
            use crate::hotkey::HotkeySpec;
            let toggle = HotkeySpec::parse(&new_cfg.hotkey_toggle)?;
            let release = HotkeySpec::parse(&new_cfg.hotkey_release)?;
            anyhow::ensure!(
                toggle != release,
                "{}",
                lang.pick("The two hotkeys cannot be the same", "两个快捷键不能相同")
            );
        }
        new_cfg.save(&self.config_path)?;

        let http_restart_needed = old_cfg.http_enabled != new_cfg.http_enabled
            || old_cfg.http_port != new_cfg.http_port
            || old_cfg.http_bind_host != new_cfg.http_bind_host;
        let lang_changed = Lang::resolve(&old_cfg.language) != lang;
        *self.config.write().unwrap() = new_cfg.clone();
        // If user changed BLE model filter, clear stale reading from a non-matching nearby device
        if old_cfg.ble_model_filter != new_cfg.ble_model_filter {
            let mut st = self.state.write().unwrap();
            if let Some(ble) = &st.latest_ble {
                if !matches_ble_model_filter(ble.model, &new_cfg.ble_model_filter) {
                    st.forget_reading();
                }
            }
        }
        if lang_changed
            || old_cfg.target_device_address != new_cfg.target_device_address
            || old_cfg.target_device_name_filter != new_cfg.target_device_name_filter
            || old_cfg.ble_model_filter != new_cfg.ble_model_filter
        {
            let _ = self.refresh_bluetooth_state_inner();
        }
        self.push_log("INFO", lang.pick("Configuration saved", "配置已保存"));

        let _ = self.events.send(AppEvent::ConfigChanged {
            http_restart_needed,
            hotkeys_changed,
        });
        Ok(new_cfg)
    }

    pub fn regenerate_token(&self) -> Result<String> {
        let mut cfg = self.config();
        let lang = Lang::resolve(&cfg.language);
        let token = cfg.regenerate_token();
        self.update_config(cfg)?;
        self.push_log(
            "INFO",
            lang.pick("Regenerated LAN API token", "已重置局域网 API Token"),
        );
        Ok(token)
    }

    /// Refresh paired devices, active target AirPods selection, default audio status, and AAP probe.
    pub fn refresh_bluetooth_state(&self) {
        if self.refresh_bluetooth_state_inner() {
            self.emit_state_updated();
        }
    }

    fn refresh_bluetooth_state_inner(&self) -> bool {
        let cfg = self.config();
        let lang = Lang::resolve(&cfg.language);
        let devices = match self.bt.list_paired_devices() {
            Ok(d) => d,
            Err(e) => {
                self.push_log(
                    "WARN",
                    lang.pick(
                        format!("Failed to enumerate Bluetooth devices: {}", e),
                        format!("枚举蓝牙设备失败: {}", e),
                    ),
                );
                return false;
            }
        };

        let selected = pick_target_device(&devices, &cfg);
        let is_default_audio = selected
            .as_ref()
            .map(|d| self.bt.is_default_audio_output(&d.name))
            .unwrap_or(false);

        let hardware = selected.as_ref().and_then(|d| d.hardware_model);
        let model = {
            let st = self.state.read().unwrap();
            let same_target = st.selected_device.as_ref().map(|d| d.address)
                == selected.as_ref().map(|d| d.address);
            hardware.or_else(|| {
                st.latest_ble
                    .as_ref()
                    .filter(|_| same_target)
                    .map(|b| b.model)
            })
        };
        let aap_status = self.aap.probe_channel(
            selected.as_ref().map(|d| d.address),
            selected.as_ref().map(|d| d.connected).unwrap_or(false),
            model,
        );

        let mut st = self.state.write().unwrap();
        let changed_target =
            st.selected_device.as_ref().map(|d| d.address) != selected.as_ref().map(|d| d.address);
        let mismatch = cfg.ble_model_filter.eq_ignore_ascii_case("auto")
            && hardware
                .zip(st.latest_ble.as_ref())
                .is_some_and(|(model, ble)| model != ble.model);
        let changed = mismatch
            || st.paired_devices != devices
            || st.selected_device != selected
            || st.is_default_audio_output != is_default_audio
            || st.aap_status != aap_status;
        if changed_target || mismatch {
            st.forget_reading();
        }
        if !aap_status.can_control_on_host {
            st.listening_mode = ListeningMode::Unknown;
        }
        st.paired_devices = devices;
        st.selected_device = selected;
        st.is_default_audio_output = is_default_audio;
        st.aap_status = aap_status;
        changed
    }

    /// Ingest a decoded Apple BLE Proximity Pairing packet and evaluate popup debouncer.
    pub fn handle_ble_reading(&self, reading: BleProximityReading) -> PopupDecision {
        let config = self.config.read().unwrap();
        let filter = config.ble_model_filter.trim();
        let automatic = filter.is_empty() || filter.eq_ignore_ascii_case("auto");
        if !automatic && !matches_ble_model_filter(reading.model, filter) {
            return PopupDecision::Suppress {
                reason: "model_filtered",
            };
        }

        // Evaluate the source, debounce and commit the reading against the same
        // selection. A repeated advertisement needs no allocations or I/O here.
        let mut st = self.state.write().unwrap();
        let hw = st.selected_device.as_ref().and_then(|d| d.hardware_model);
        if automatic && hw.is_some_and(|model| model != reading.model) {
            return PopupDecision::Suppress {
                reason: "pnp_model_mismatch",
            };
        }
        if let Some(prev) = &st.latest_ble {
            if prev.model != reading.model
                && reading.rssi.saturating_add(8) < prev.rssi
                && (0..=12).contains(
                    &reading
                        .observed_at
                        .signed_duration_since(prev.observed_at)
                        .num_seconds(),
                )
            {
                return PopupDecision::Suppress {
                    reason: "weaker_nearby_device",
                };
            }
        }
        let decision = st.debouncer.evaluate(
            &reading,
            config.popup_enabled,
            config.popup_min_rssi,
            config.popup_cooldown_secs,
        );
        let previous = st.latest_ble.as_ref();
        let model = reading.model;
        let model_changed = hw.is_none() && previous.is_none_or(|prev| prev.model != model);
        let changed = previous.is_none_or(|prev| ble_ui_changed(prev, &reading))
            || st.displayed_rssi.is_none_or(|rssi| {
                rssi.abs_diff(reading.rssi) >= 3 || (rssi == -127) != (reading.rssi == -127)
            });
        if changed {
            st.displayed_rssi = Some(reading.rssi);
        }
        st.latest_ble = Some(reading);
        drop(st);
        drop(config);

        // The periodic and explicit Bluetooth refreshes always probe the
        // channel, including after connection/selection changes. Only a newly
        // identified model can change its inputs on the advertisement path.
        if model_changed {
            self.probe_detected_model(model);
        }
        if let PopupDecision::Show { reason } = decision {
            let lang = self.lang();
            self.push_log(
                "INFO",
                lang.pick(
                    format!("Proximity lid-open detected ({:?}); showing popup", reason),
                    format!("检测到靠近开盖事件 ({:?})，触发仿 Apple 弹窗", reason),
                ),
            );
            let _ = self.events.send(AppEvent::ShowPopup { reason });
        } else if changed {
            self.emit_state_updated();
        }
        decision
    }

    fn probe_detected_model(&self, model: AirPodsModel) {
        let target = |state: &RuntimeState| {
            state
                .selected_device
                .as_ref()
                .map(|d| (d.address, d.connected))
        };
        let device = target(&self.state.read().unwrap());
        let status = self.aap.probe_channel(
            device.map(|d| d.0),
            device.is_some_and(|d| d.1),
            Some(model),
        );
        let mut state = self.state.write().unwrap();
        if target(&state) == device && state.latest_ble.as_ref().is_some_and(|b| b.model == model) {
            state.aap_status = status;
        }
    }

    pub fn trigger_preview_popup(&self) {
        let lang = self.lang();
        self.push_log(
            "INFO",
            lang.pick(
                "Manually triggered proximity popup preview",
                "手动触发靠近弹窗预览",
            ),
        );
        let _ = self.events.send(AppEvent::ShowPopup {
            reason: PopupTriggerReason::ManualPreview,
        });
    }

    pub fn connect(&self) -> SwitchResult {
        self.switch_connection(Some(true))
    }

    pub fn release(&self) -> SwitchResult {
        self.switch_connection(Some(false))
    }

    pub fn toggle_connection(&self) -> SwitchResult {
        self.switch_connection(None)
    }

    // Decide a toggle after acquiring the same lock as explicit switches.
    fn switch_connection(&self, desired: Option<bool>) -> SwitchResult {
        let failure = |connected, method: &str, message: String, elapsed_ms| SwitchResult {
            ok: false,
            connected,
            audio_switched: false,
            elapsed_ms,
            method: method.into(),
            message,
        };
        let lang = self.lang();
        let Ok(_guard) = self.bt_op_lock.try_lock() else {
            let connected = self
                .state
                .read()
                .unwrap()
                .selected_device
                .as_ref()
                .is_some_and(|d| d.connected);
            return failure(
                connected,
                "busy",
                lang.pick(
                    "Previous Bluetooth switch is still running, please wait",
                    "正在处理上一次蓝牙切换，请稍候",
                )
                .into(),
                0,
            );
        };

        self.refresh_bluetooth_state();
        let target = self.state.read().unwrap().selected_device.clone();
        let Some(dev) = target else {
            let msg = lang.pick(
                "No paired AirPods found. Pair them in Windows Bluetooth settings or pick a target device in Preferences.",
                "未找到已配对的 AirPods，请先在 Windows 蓝牙设置中配对或在设置页指定目标设备",
            );
            self.push_log("WARN", msg);
            return failure(false, "none", msg.into(), 0);
        };
        let connect = desired.unwrap_or(!dev.connected);
        let start = Instant::now();
        let result = if connect {
            let set_output = self.config.read().unwrap().set_default_audio_on_connect;
            self.bt.connect(dev.address, &dev.name, set_output)
        } else {
            self.bt.release(dev.address, &dev.name)
        };
        let result = result.unwrap_or_else(|error| {
            failure(
                dev.connected,
                "error",
                lang.pick(
                    format!(
                        "Failed to {} {}: {error}",
                        if connect { "connect" } else { "release" },
                        dev.name
                    ),
                    format!(
                        "{} {} 失败: {error}",
                        if connect { "连接" } else { "释放" },
                        dev.name
                    ),
                ),
                start.elapsed().as_millis() as u64,
            )
        });
        let _ = self.refresh_bluetooth_state_inner();
        self.push_log(if result.ok { "INFO" } else { "WARN" }, &result.message);
        result
    }

    pub fn set_listening_mode(
        &self,
        mode: ListeningMode,
    ) -> Result<ListeningMode, AapTransportError> {
        self.refresh_bluetooth_state();
        let (addr, connected, model) = {
            let st = self.state.read().unwrap();
            (
                st.selected_device.as_ref().map(|d| d.address),
                st.selected_device
                    .as_ref()
                    .map(|d| d.connected)
                    .unwrap_or(false),
                st.selected_device
                    .as_ref()
                    .and_then(|d| d.hardware_model)
                    .or_else(|| st.latest_ble.as_ref().map(|b| b.model)),
            )
        };

        let lang = self.lang();
        match self.aap.set_listening_mode(addr, connected, model, mode) {
            Ok(applied) => {
                {
                    let mut st = self.state.write().unwrap();
                    st.listening_mode = applied;
                }
                self.push_log(
                    "INFO",
                    lang.pick(
                        format!("Switched listening mode to: {}", applied.display_name(lang)),
                        format!("已切换降噪模式为: {}", applied.display_name(lang)),
                    ),
                );
                Ok(applied)
            }
            Err(err) => {
                self.push_log(
                    "WARN",
                    lang.pick(
                        format!(
                            "Failed to switch listening mode: {}",
                            err.localized_message(lang)
                        ),
                        format!("切换降噪模式失败: {}", err.localized_message(lang)),
                    ),
                );
                Err(err)
            }
        }
    }

    pub fn popup_state(&self) -> PopupState {
        let cfg = self.config.read().unwrap();
        let lang = Lang::resolve(&cfg.language);
        let state = self.state.read().unwrap();
        let device = state.selected_device.as_ref();
        let ble = state.latest_ble.as_ref();
        PopupState {
            device_name: device
                .map(|d| d.name.clone())
                .or_else(|| ble.map(|b| b.model.display_name_for(lang)))
                .unwrap_or_else(|| "AirPods".into()),
            paired: device.is_some(),
            connected: device.is_some_and(|d| d.connected),
            left: ble.map(|b| b.left.clone()).unwrap_or_default(),
            right: ble.map(|b| b.right.clone()).unwrap_or_default(),
            case: ble.map(|b| b.case.clone()).unwrap_or_default(),
            theme: cfg.theme.clone(),
            language: lang.code().to_string(),
            popup_auto_hide_secs: cfg.popup_auto_hide_secs,
        }
    }

    pub fn snapshot(&self) -> DeviceStatusSnapshot {
        let lang = self.lang();
        let st = self.state.read().unwrap();
        let (device_name, target_address, connected, hw_model) = match &st.selected_device {
            Some(d) => (
                d.name.clone(),
                Some(d.address_formatted.clone()),
                d.connected,
                d.hardware_model,
            ),
            None => (
                lang.pick("AirPods (Not Paired)", "AirPods (未配对/未选择)")
                    .to_string(),
                None,
                false,
                None,
            ),
        };

        let resolved_model = hw_model.or_else(|| st.latest_ble.as_ref().map(|b| b.model));
        let model_display_name = resolved_model
            .map(|m| m.display_name_for(lang))
            .unwrap_or_else(|| {
                lang.pick("Waiting for BLE model detection", "等待 BLE 广播识别型号")
                    .to_string()
            });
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

fn ble_ui_changed(previous: &BleProximityReading, current: &BleProximityReading) -> bool {
    previous.model != current.model
        || previous.left != current.left
        || previous.right != current.right
        || previous.case != current.case
        || previous.is_flipped != current.is_flipped
        || previous.both_in_case != current.both_in_case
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
            AirPodsModel::AirPodsPro2Lightning
                | AirPodsModel::AirPodsPro2UsbC
                | AirPodsModel::AirPodsPro3
        ),
        "airpods_max" => matches!(
            model,
            AirPodsModel::AirPodsMax | AirPodsModel::AirPodsMaxUsbC
        ),
        _ => true,
    }
}
