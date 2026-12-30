use std::time::Instant;

use anyhow::Result;

use crate::bluetooth::audio;
use crate::bluetooth::controller::{BluetoothController, SwitchResult};
use crate::model::{AirPodsModel, PairedDeviceInfo};

/// Parse an Apple Bluetooth PnP Product ID from a Windows `BTHENUM` registry subkey name,
/// e.g. `"{0000110e-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&201b"` -> `Some(0x201B)`.
pub fn parse_bthenum_apple_pid(subkey_name: &str) -> Option<u16> {
    let upper = subkey_name.to_ascii_uppercase();
    if !upper.contains("VID&0001004C") && !upper.contains("VID&0002004C") && !upper.contains("VID_004C") {
        return None;
    }
    let idx = upper.find("PID&").or_else(|| upper.find("PID_"))?;
    let hex_part = upper.get(idx + 4..idx + 8)?;
    u16::from_str_radix(hex_part, 16).ok()
}

/// Extract a 48-bit Bluetooth MAC address from a `BTHENUM` child instance key,
/// e.g. `"8&12345678&0&AABBCCDDEEFF_C00000000"` -> `Some(0xAABBCCDDEEFF)`.
pub fn parse_bthenum_instance_mac(instance_name: &str) -> Option<u64> {
    for segment in instance_name.split('&') {
        let candidate = segment.split('_').next().unwrap_or("");
        if candidate.len() == 12 && candidate.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(addr) = u64::from_str_radix(candidate, 16) {
                return Some(addr);
            }
        }
    }
    None
}

pub fn resolve_model_from_pnp_pid(pid: u16) -> Option<AirPodsModel> {
    let m = AirPodsModel::from_pnp_product_id(pid);
    match m {
        AirPodsModel::Unknown(_) => None,
        known => Some(known),
    }
}

/// Real Windows Bluetooth Classic controller.
///
/// Design principle:
/// - **NEVER** calls `BluetoothRemoveDevice` (preserves Bluetooth pairing permanently).
/// - **Fast Release**: first attempts `IOCTL_BTH_DISCONNECT_DEVICE` (`0x0041000C`) directly on the
///   local Bluetooth radio handle to tear down the active ACL baseband link in milliseconds so
///   iPhone can immediately take over; if still connected or access-restricted by driver, falls
///   back to `BluetoothSetServiceState(..., BLUETOOTH_SERVICE_DISABLE)` for A2DP/HFP/AVRCP.
/// - **Fast Connect**: enables A2DP/HFP/AVRCP profiles via `BluetoothSetServiceState(..., ENABLE)`
///   and optionally attempts a brief Winsock RFCOMM wake-up, then switches Windows default audio
///   playback device via CoreAudio `IPolicyConfig`.
#[derive(Debug, Default)]
pub struct WindowsBluetoothController;

impl WindowsBluetoothController {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
mod win_bt {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::thread;
    use std::time::{Duration, Instant};

    use anyhow::Result;
    use windows::core::GUID;
    use windows::Win32::Devices::Bluetooth::{
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
        BluetoothFindNextDevice, BluetoothFindNextRadio, BluetoothFindRadioClose,
        BluetoothGetDeviceInfo, BluetoothSetServiceState, BLUETOOTH_ADDRESS,
        BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
        BLUETOOTH_SERVICE_DISABLE, BLUETOOTH_SERVICE_ENABLE,
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::IO::DeviceIoControl;

    use crate::bluetooth::audio;
    use crate::bluetooth::controller::SwitchResult;
    use crate::bluetooth::windows_bt::{
        parse_bthenum_apple_pid, parse_bthenum_instance_mac, resolve_model_from_pnp_pid,
    };
    use crate::model::{format_bt_address, AirPodsModel, PairedDeviceInfo};
    use std::collections::HashMap;

    /// `IOCTL_BTH_DISCONNECT_DEVICE` from Windows SDK `bthioctl.h`:
    /// `CTL_CODE(FILE_DEVICE_BLUETOOTH=0x41, 3, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0)`
    const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

    /// Standard Bluetooth Audio Profile Service Class UUIDs
    const AUDIO_SINK_UUID: GUID = GUID::from_u128(0x0000110B_0000_1000_8000_00805F9B34FB);
    const HANDSFREE_UUID: GUID = GUID::from_u128(0x0000111E_0000_1000_8000_00805F9B34FB);
    const HEADSET_UUID: GUID = GUID::from_u128(0x00001108_0000_1000_8000_00805F9B34FB);
    const AVRCP_UUID: GUID = GUID::from_u128(0x0000110E_0000_1000_8000_00805F9B34FB);
    const AVRCP_TARGET_UUID: GUID = GUID::from_u128(0x0000110C_0000_1000_8000_00805F9B34FB);

    const AUDIO_SERVICES: [GUID; 5] = [
        AUDIO_SINK_UUID,
        HANDSFREE_UUID,
        HEADSET_UUID,
        AVRCP_UUID,
        AVRCP_TARGET_UUID,
    ];

    fn open_local_radios() -> Vec<HANDLE> {
        let mut radios = Vec::new();
        unsafe {
            let params = BLUETOOTH_FIND_RADIO_PARAMS {
                dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
            };
            let mut h_radio = HANDLE::default();
            if let Ok(find) = BluetoothFindFirstRadio(&params, &mut h_radio) {
                if !h_radio.is_invalid() {
                    radios.push(h_radio);
                }
                loop {
                    let mut next_radio = HANDLE::default();
                    if BluetoothFindNextRadio(find, &mut next_radio).is_ok() {
                        if !next_radio.is_invalid() {
                            radios.push(next_radio);
                        }
                    } else {
                        break;
                    }
                }
                let _ = BluetoothFindRadioClose(find);
            }
        }
        radios
    }

    fn close_radios(radios: Vec<HANDLE>) {
        unsafe {
            for h in radios {
                let _ = CloseHandle(h);
            }
        }
    }

    fn make_device_info(address: u64) -> BLUETOOTH_DEVICE_INFO {
        let mut info: BLUETOOTH_DEVICE_INFO = unsafe { zeroed() };
        info.dwSize = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        info.Address = BLUETOOTH_ADDRESS {
            Anonymous: windows::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS_0 { ullLong: address },
        };
        info
    }

    fn is_device_connected(radio: Option<HANDLE>, address: u64) -> bool {
        let mut info = make_device_info(address);
        unsafe {
            if BluetoothGetDeviceInfo(radio, &mut info) == 0 {
                info.fConnected.as_bool()
            } else {
                false
            }
        }
    }

    /// Read-only lookup of `HKLM\SYSTEM\CurrentControlSet\Enum\BTHENUM` to map paired
    /// Bluetooth MAC addresses to their authoritative Apple PnP Product ID (e.g. `PID&201B` -> AirPods 4 ANC).
    fn lookup_pnp_apple_models() -> HashMap<u64, AirPodsModel> {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        };

        let mut map = HashMap::new();
        let root_path: Vec<u16> = "SYSTEM\\CurrentControlSet\\Enum\\BTHENUM"
            .encode_utf16()
            .chain(Some(0))
            .collect();

        unsafe {
            let mut h_root = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(root_path.as_ptr()),
                Some(0),
                KEY_READ,
                &mut h_root,
            )
            .is_err()
            {
                return map;
            }

            let mut idx = 0u32;
            let mut name_buf = [0u16; 256];
            loop {
                let mut name_len = name_buf.len() as u32;
                let res = RegEnumKeyExW(
                    h_root,
                    idx,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                );
                if res.is_err() {
                    break;
                }
                idx += 1;

                let subkey = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let Some(pid) = parse_bthenum_apple_pid(&subkey) else {
                    continue;
                };
                let Some(model) = resolve_model_from_pnp_pid(pid) else {
                    continue;
                };

                let sub_wide: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
                let mut h_sub = HKEY::default();
                if RegOpenKeyExW(
                    h_root,
                    PCWSTR(sub_wide.as_ptr()),
                    Some(0),
                    KEY_READ,
                    &mut h_sub,
                )
                .is_ok()
                {
                    let mut child_idx = 0u32;
                    let mut child_buf = [0u16; 256];
                    loop {
                        let mut child_len = child_buf.len() as u32;
                        let cres = RegEnumKeyExW(
                            h_sub,
                            child_idx,
                            Some(PWSTR(child_buf.as_mut_ptr())),
                            &mut child_len,
                            None,
                            None,
                            None,
                            None,
                        );
                        if cres.is_err() {
                            break;
                        }
                        child_idx += 1;
                        let child_name =
                            String::from_utf16_lossy(&child_buf[..child_len as usize]);
                        if let Some(mac) = parse_bthenum_instance_mac(&child_name) {
                            map.insert(mac, model);
                        }
                    }
                    let _ = RegCloseKey(h_sub);
                }
            }

            let _ = RegCloseKey(h_root);
        }

        map
    }

    pub fn list_paired_devices() -> Result<Vec<PairedDeviceInfo>> {
        let pnp_models = lookup_pnp_apple_models();
        let mut list = Vec::new();
        unsafe {
            let mut search: BLUETOOTH_DEVICE_SEARCH_PARAMS = zeroed();
            search.dwSize = size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
            search.fReturnAuthenticated = true.into();
            search.fReturnRemembered = true.into();
            search.fReturnConnected = true.into();
            search.fReturnUnknown = false.into();
            search.fIssueInquiry = false.into();
            search.cTimeoutMultiplier = 0;

            let mut info: BLUETOOTH_DEVICE_INFO = zeroed();
            info.dwSize = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;

            if let Ok(find) = BluetoothFindFirstDevice(&search, &mut info) {
                loop {
                    let addr = info.Address.Anonymous.ullLong;
                    let name_end = info
                        .szName
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(info.szName.len());
                    let name = String::from_utf16_lossy(&info.szName[..name_end]).trim().to_string();
                    let lower = name.to_ascii_lowercase();
                    let hardware_model = pnp_models.get(&addr).copied();
                    let is_likely_airpods =
                        hardware_model.is_some() || lower.contains("airpods") || lower.contains("pods");

                    list.push(PairedDeviceInfo {
                        name: if name.is_empty() {
                            format_bt_address(addr)
                        } else {
                            name
                        },
                        address: addr,
                        address_formatted: format_bt_address(addr),
                        connected: info.fConnected.as_bool(),
                        remembered: info.fRemembered.as_bool(),
                        is_likely_airpods,
                        hardware_model,
                    });

                    info = zeroed();
                    info.dwSize = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
                    if BluetoothFindNextDevice(find, &mut info).is_err() {
                        break;
                    }
                }
                let _ = BluetoothFindDeviceClose(find);
            }
        }

        // Sort likely AirPods first, then connected first, then alphabetical
        list.sort_by(|a, b| {
            b.is_likely_airpods
                .cmp(&a.is_likely_airpods)
                .then_with(|| b.connected.cmp(&a.connected))
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(list)
    }

    pub fn release(target_address: u64, device_name: &str) -> Result<SwitchResult> {
        let start = Instant::now();
        let radios = open_local_radios();
        if radios.is_empty() {
            return Ok(SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                method: "none".to_string(),
                message: "未检测到本机蓝牙适配器".to_string(),
            });
        }

        let mut ioctl_ok = false;
        let mut service_disabled = 0usize;

        // Step 1: Try instant ACL baseband disconnect (IOCTL_BTH_DISCONNECT_DEVICE).
        // This tears down the active radio link without unpairing or changing profile configuration.
        for &radio in &radios {
            let mut bth_addr: u64 = target_address;
            let mut bytes_returned = 0u32;
            let res = unsafe {
                DeviceIoControl(
                    radio,
                    IOCTL_BTH_DISCONNECT_DEVICE,
                    Some(&mut bth_addr as *mut u64 as *const c_void),
                    size_of::<u64>() as u32,
                    None,
                    0,
                    Some(&mut bytes_returned),
                    None,
                )
            };
            if res.is_ok() {
                ioctl_ok = true;
            }
        }

        // Wait briefly for stack to reflect link teardown
        if ioctl_ok {
            for _ in 0..8 {
                if !is_device_connected(Some(radios[0]), target_address) {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        }

        let still_connected = is_device_connected(Some(radios[0]), target_address);

        // Step 2: If ACL IOCTL was rejected or device stayed attached, disable audio services
        // via BluetoothSetServiceState (still preserves Bluetooth pairing!).
        if !ioctl_ok || still_connected {
            let mut info = make_device_info(target_address);
            let _ = unsafe { BluetoothGetDeviceInfo(Some(radios[0]), &mut info) };
            for &radio in &radios {
                for guid in &AUDIO_SERVICES {
                    let rc = unsafe {
                        BluetoothSetServiceState(
                            Some(radio),
                            &info,
                            guid,
                            BLUETOOTH_SERVICE_DISABLE,
                        )
                    };
                    if rc == 0 {
                        service_disabled += 1;
                    }
                }
            }
            // Retry ACL drop once more after disabling audio services
            for &radio in &radios {
                let mut bth_addr: u64 = target_address;
                let mut bytes_returned = 0u32;
                let _ = unsafe {
                    DeviceIoControl(
                        radio,
                        IOCTL_BTH_DISCONNECT_DEVICE,
                        Some(&mut bth_addr as *mut u64 as *const c_void),
                        size_of::<u64>() as u32,
                        None,
                        0,
                        Some(&mut bytes_returned),
                        None,
                    )
                };
            }
            thread::sleep(Duration::from_millis(80));
        }

        let final_connected = is_device_connected(Some(radios[0]), target_address);
        close_radios(radios);

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let method = if ioctl_ok && service_disabled == 0 {
            "ioctl_bth_disconnect_device"
        } else if ioctl_ok && service_disabled > 0 {
            "ioctl_and_service_disable"
        } else if service_disabled > 0 {
            "bluetooth_set_service_state_disable"
        } else {
            "no_active_link_or_denied"
        };

        let ok = !final_connected || ioctl_ok || service_disabled > 0;
        let message = if !final_connected {
            format!(
                "已释放 {}（{}ms，保留蓝牙配对，iPhone 现在可秒连）",
                device_name, elapsed_ms
            )
        } else {
            format!(
                "已向 {} 发送断开请求（{}），但 Windows 报告连接尚未完全释放",
                device_name, method
            )
        };

        Ok(SwitchResult {
            ok,
            connected: final_connected,
            audio_switched: false,
            elapsed_ms,
            method: method.to_string(),
            message,
        })
    }

    pub fn connect(
        target_address: u64,
        device_name: &str,
        set_default_audio: bool,
    ) -> Result<SwitchResult> {
        let start = Instant::now();
        let radios = open_local_radios();
        if radios.is_empty() {
            return Ok(SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                method: "none".to_string(),
                message: "未检测到本机蓝牙适配器".to_string(),
            });
        }

        let mut info = make_device_info(target_address);
        let _ = unsafe { BluetoothGetDeviceInfo(Some(radios[0]), &mut info) };

        let mut enabled_count = 0usize;
        for &radio in &radios {
            // Re-enable A2DP Sink and Hands-Free profiles. If they were disabled during release,
            // enabling them tells Windows Audio Endpoint Builder to reconnect the headphones.
            for guid in &[AUDIO_SINK_UUID, HANDSFREE_UUID, AVRCP_UUID, AVRCP_TARGET_UUID] {
                let rc = unsafe {
                    BluetoothSetServiceState(Some(radio), &info, guid, BLUETOOTH_SERVICE_ENABLE)
                };
                if rc == 0 {
                    enabled_count += 1;
                }
            }
        }

        // If already enabled or Windows didn't initiate paging immediately, toggle A2DP
        // cleanly or trigger a quick WinRT RFCOMM service query to wake the Bluetooth ACL link.
        if !is_device_connected(Some(radios[0]), target_address) {
            trigger_winrt_reconnect_wake(target_address);
        }

        // Wait up to ~2.0s for the connection and audio endpoint to come online
        let mut connected = false;
        for _ in 0..20 {
            if is_device_connected(Some(radios[0]), target_address) {
                connected = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }

        close_radios(radios);

        let mut audio_switched = false;
        if set_default_audio {
            // Audio endpoint can appear a moment after ACL connects
            for _ in 0..6 {
                if let Ok(true) = audio::set_default_playback_by_name(device_name) {
                    audio_switched = true;
                    break;
                }
                thread::sleep(Duration::from_millis(120));
            }
        }

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let ok = connected || audio_switched;
        let message = if connected && audio_switched {
            format!("已连接 {} 并设为 Windows 默认音频输出（{}ms）", device_name, elapsed_ms)
        } else if connected {
            format!("已连接 {}（{}ms）", device_name, elapsed_ms)
        } else {
            format!(
                "已发送连接请求（启用 {} 个音频服务），但未能在超时内确认 {} 上线；请确认耳机已开盖或佩戴",
                enabled_count, device_name
            )
        };

        Ok(SwitchResult {
            ok,
            connected,
            audio_switched,
            elapsed_ms,
            method: "bluetooth_set_service_state_enable".to_string(),
            message,
        })
    }

    fn trigger_winrt_reconnect_wake(target_address: u64) {
        use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice};
        if let Ok(op) = BluetoothDevice::FromBluetoothAddressAsync(target_address) {
            if let Ok(device) = op.get() {
                if let Ok(rfcomm_op) =
                    device.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
                {
                    let _ = rfcomm_op.get();
                }
            }
        }
    }
}

impl BluetoothController for WindowsBluetoothController {
    fn list_paired_devices(&self) -> Result<Vec<PairedDeviceInfo>> {
        #[cfg(windows)]
        {
            win_bt::list_paired_devices()
        }
        #[cfg(not(windows))]
        {
            Ok(Vec::new())
        }
    }

    fn connect(
        &self,
        target_address: u64,
        device_name: &str,
        set_default_audio: bool,
    ) -> Result<SwitchResult> {
        #[cfg(windows)]
        {
            win_bt::connect(target_address, device_name, set_default_audio)
        }
        #[cfg(not(windows))]
        {
            let _ = (target_address, device_name, set_default_audio);
            Ok(SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: 0,
                method: "unsupported_os".to_string(),
                message: "仅支持在 Windows 上执行蓝牙切换".to_string(),
            })
        }
    }

    fn release(&self, target_address: u64, device_name: &str) -> Result<SwitchResult> {
        let start = Instant::now();
        #[cfg(windows)]
        {
            let _ = start;
            win_bt::release(target_address, device_name)
        }
        #[cfg(not(windows))]
        {
            let _ = (target_address, device_name);
            Ok(SwitchResult {
                ok: false,
                connected: false,
                audio_switched: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                method: "unsupported_os".to_string(),
                message: "仅支持在 Windows 上执行蓝牙释放".to_string(),
            })
        }
    }

    fn is_default_audio_output(&self, device_name: &str) -> bool {
        audio::is_default_playback_matching(device_name)
    }
}
