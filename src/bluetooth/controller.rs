use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::model::{format_bt_address, PairedDeviceInfo};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchResult {
    pub ok: bool,
    pub connected: bool,
    pub audio_switched: bool,
    pub elapsed_ms: u64,
    pub method: String,
    pub message: String,
}

pub trait BluetoothController: Send + Sync {
    /// Enumerate paired Classic Bluetooth devices (instant; does not trigger inquiry scan).
    fn list_paired_devices(&self) -> Result<Vec<PairedDeviceInfo>>;

    /// Connect to the target AirPods by Bluetooth address and optionally switch Windows default audio output.
    fn connect(
        &self,
        target_address: u64,
        device_name: &str,
        set_default_audio: bool,
    ) -> Result<SwitchResult>;

    /// Rapidly disconnect AirPods audio/ACL link WITHOUT deleting Bluetooth pairing,
    /// allowing iPhone to seamlessly reclaim the AirPods.
    fn release(&self, target_address: u64, device_name: &str) -> Result<SwitchResult>;

    /// Check whether the given AirPods device is currently the Windows default playback output.
    fn is_default_audio_output(&self, device_name: &str) -> bool;
}

/// Deterministic mock controller for unit and HTTP API integration tests.
pub struct MockBluetoothController {
    pub devices: Mutex<Vec<PairedDeviceInfo>>,
    pub default_audio: Mutex<bool>,
    pub fail_next_action: Mutex<Option<String>>,
}

impl MockBluetoothController {
    pub fn with_airpods(name: &str, address: u64, connected: bool) -> Self {
        Self {
            devices: Mutex::new(vec![PairedDeviceInfo {
                name: name.to_string(),
                address,
                address_formatted: format_bt_address(address),
                connected,
                remembered: true,
                is_likely_airpods: true,
                hardware_model: None,
            }]),
            default_audio: Mutex::new(connected),
            fail_next_action: Mutex::new(None),
        }
    }
}

impl BluetoothController for MockBluetoothController {
    fn list_paired_devices(&self) -> Result<Vec<PairedDeviceInfo>> {
        Ok(self.devices.lock().unwrap().clone())
    }

    fn connect(
        &self,
        target_address: u64,
        device_name: &str,
        set_default_audio: bool,
    ) -> Result<SwitchResult> {
        if let Some(err) = self.fail_next_action.lock().unwrap().take() {
            return Ok(SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: 12,
                method: "mock".to_string(),
                message: err,
            });
        }
        let mut devs = self.devices.lock().unwrap();
        if let Some(dev) = devs.iter_mut().find(|d| d.address == target_address) {
            dev.connected = true;
        }
        if set_default_audio {
            *self.default_audio.lock().unwrap() = true;
        }
        Ok(SwitchResult {
            ok: true,
            connected: true,
            audio_switched: set_default_audio,
            elapsed_ms: 35,
            method: "mock_connect".to_string(),
            message: crate::i18n::current_lang().pick(
                format!("Connected {} and set as default output", device_name),
                format!("已连接 {} 并设为默认输出", device_name),
            ),
        })
    }

    fn release(&self, target_address: u64, device_name: &str) -> Result<SwitchResult> {
        if let Some(err) = self.fail_next_action.lock().unwrap().take() {
            return Ok(SwitchResult {
                ok: false,
                connected: true,
                audio_switched: false,
                elapsed_ms: 10,
                method: "mock".to_string(),
                message: err,
            });
        }
        let mut devs = self.devices.lock().unwrap();
        if let Some(dev) = devs.iter_mut().find(|d| d.address == target_address) {
            dev.connected = false;
        }
        *self.default_audio.lock().unwrap() = false;
        Ok(SwitchResult {
            ok: true,
            connected: false,
            audio_switched: false,
            elapsed_ms: 18,
            method: "mock_release".to_string(),
            message: crate::i18n::current_lang().pick(
                format!("Released {} (pairing preserved)", device_name),
                format!("已极速释放 {}（保留蓝牙配对）", device_name),
            ),
        })
    }

    fn is_default_audio_output(&self, _device_name: &str) -> bool {
        *self.default_audio.lock().unwrap()
    }
}
