use std::time::Instant;

use anyhow::Result;

use crate::bluetooth::audio;
use crate::bluetooth::controller::{BluetoothController, SwitchResult};
use crate::model::{AirPodsModel, PairedDeviceInfo};

/// Parse an Apple Bluetooth PnP Product ID from a Windows `BTHENUM` registry subkey name,
/// e.g. `"{0000110e-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&201b"` -> `Some(0x201B)`.
pub fn parse_bthenum_apple_pid(subkey_name: &str) -> Option<u16> {
    let upper = subkey_name.to_ascii_uppercase();
    if !upper.contains("VID&0001004C")
        && !upper.contains("VID&0002004C")
        && !upper.contains("VID_004C")
    {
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
/// - **Fast Release**: first sends `KSPROPERTY_ONESHOT_DISCONNECT` via CoreAudio/KS to ask
///   `BthA2dp.sys` / `bthhfenum.sys` to cleanly release the audio profiles while keeping PnP
///   endpoints intact; if still connected, falls back to `IOCTL_BTH_DISCONNECT_DEVICE`
///   (`0x0041000C`) to tear down the ACL baseband link. Only disables Bluetooth services as a
///   last resort if both methods fail and the link remains stuck.
/// - **Stable Connect**: leaves already-installed Bluetooth services untouched (checks
///   `BluetoothEnumerateInstalledServices` first), sends `KSPROPERTY_ONESHOT_RECONNECT` to the
///   A2DP Stereo endpoint (mirroring Windows 11 Sound Settings without spawning bare RFCOMM SDP
///   queries that cause connect/disconnect loops), waits for the active playback endpoint, and
///   switches Windows default audio output via CoreAudio `IPolicyConfig`.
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
        BluetoothEnumerateInstalledServices, BluetoothFindDeviceClose, BluetoothFindFirstDevice,
        BluetoothFindFirstRadio, BluetoothFindNextDevice, BluetoothFindNextRadio,
        BluetoothFindRadioClose, BluetoothGetDeviceInfo, BluetoothSetServiceState,
        BLUETOOTH_ADDRESS, BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
        BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_SERVICE_DISABLE, BLUETOOTH_SERVICE_ENABLE,
    };
    use windows::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS, HANDLE};
    use windows::Win32::System::IO::DeviceIoControl;

    use crate::bluetooth::audio::{self, BtAudioAction};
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
                        let child_name = String::from_utf16_lossy(&child_buf[..child_len as usize]);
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
                    let name = String::from_utf16_lossy(&info.szName[..name_end])
                        .trim()
                        .to_string();
                    let lower = name.to_ascii_lowercase();
                    let hardware_model = pnp_models.get(&addr).copied();
                    let is_likely_airpods = hardware_model.is_some()
                        || lower.contains("airpods")
                        || lower.contains("pods");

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

    fn list_installed_services(radio: HANDLE, info: &BLUETOOTH_DEVICE_INFO) -> Option<Vec<GUID>> {
        let mut count = 0u32;
        let rc =
            unsafe { BluetoothEnumerateInstalledServices(Some(radio), info, &mut count, None) };
        if rc == ERROR_SUCCESS.0 && count == 0 {
            return Some(Vec::new());
        }
        if rc != ERROR_MORE_DATA.0 && rc != ERROR_SUCCESS.0 {
            return None;
        }
        if count == 0 {
            return Some(Vec::new());
        }
        let mut guids = vec![GUID::default(); count as usize];
        let rc2 = unsafe {
            BluetoothEnumerateInstalledServices(
                Some(radio),
                info,
                &mut count,
                Some(guids.as_mut_ptr()),
            )
        };
        if rc2 == ERROR_SUCCESS.0 {
            guids.truncate(count as usize);
            Some(guids)
        } else {
            None
        }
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
                message: crate::i18n::current_lang()
                    .pick(
                        "No local Bluetooth adapter detected",
                        "未检测到本机蓝牙适配器",
                    )
                    .to_string(),
            });
        }

        let mut ks_disconnected = 0usize;
        let mut ioctl_ok = false;
        let mut service_disabled = 0usize;

        // Step 1: Cleanly ask Windows Bluetooth audio drivers (A2DP + HFP) to disconnect via
        // KSPROPERTY_ONESHOT_DISCONNECT. This keeps PnP audio endpoints intact for fast, stable
        // reconnection later and never removes Bluetooth pairing.
        if let Ok(count) = audio::trigger_bt_audio_oneshot(device_name, BtAudioAction::Disconnect) {
            ks_disconnected = count;
        }

        if ks_disconnected > 0 {
            for _ in 0..10 {
                if !is_device_connected(Some(radios[0]), target_address) {
                    break;
                }
                thread::sleep(Duration::from_millis(45));
            }
        }

        // Step 2: If still connected (or no active KS endpoint was found), tear down the active
        // ACL baseband link via IOCTL_BTH_DISCONNECT_DEVICE (still preserves pairing & PnP nodes).
        if is_device_connected(Some(radios[0]), target_address) || ks_disconnected == 0 {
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

            if ioctl_ok {
                for _ in 0..10 {
                    if !is_device_connected(Some(radios[0]), target_address) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
        }

        let still_connected = is_device_connected(Some(radios[0]), target_address);

        // Step 3: Last-resort fallback only if BOTH KS disconnect and ACL IOCTL failed completely
        // while the device stayed stuck connected. Avoids uninstalling PnP audio endpoints on
        // normal disconnects (which causes flaky reconnects).
        if still_connected && ks_disconnected == 0 && !ioctl_ok {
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
            thread::sleep(Duration::from_millis(120));
        }

        let final_connected = is_device_connected(Some(radios[0]), target_address);
        close_radios(radios);

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let method = if ks_disconnected > 0 && !ioctl_ok {
            "ks_oneshot_disconnect"
        } else if ks_disconnected > 0 && ioctl_ok {
            "ks_and_ioctl_disconnect"
        } else if ioctl_ok {
            "ioctl_bth_disconnect_device"
        } else if service_disabled > 0 {
            "bluetooth_set_service_state_disable"
        } else {
            "no_active_link_or_denied"
        };

        let lang = crate::i18n::current_lang();
        let ok = !final_connected || ks_disconnected > 0 || ioctl_ok || service_disabled > 0;
        let message = if !final_connected {
            lang.pick(
                format!(
                    "Released {} ({} ms, pairing preserved — ready for iPhone)",
                    device_name, elapsed_ms
                ),
                format!(
                    "已释放 {}（{}ms，保留蓝牙配对，iPhone 现在可秒连）",
                    device_name, elapsed_ms
                ),
            )
        } else {
            lang.pick(
                format!(
                    "Sent disconnect to {} ({}), but Windows still reports it connected",
                    device_name, method
                ),
                format!(
                    "已向 {} 发送断开请求（{}），但 Windows 报告连接尚未完全释放",
                    device_name, method
                ),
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
                message: crate::i18n::current_lang()
                    .pick(
                        "No local Bluetooth adapter detected",
                        "未检测到本机蓝牙适配器",
                    )
                    .to_string(),
            });
        }

        let mut info = make_device_info(target_address);
        let _ = unsafe { BluetoothGetDeviceInfo(Some(radios[0]), &mut info) };

        // Fast path: if already connected AND an active playback endpoint is present,
        // do not touch Bluetooth services or re-trigger reconnect; only switch default audio.
        let already_connected = info.fConnected.as_bool();
        let already_has_audio = audio::is_active_playback_matching(device_name);
        if already_connected && already_has_audio {
            close_radios(radios);
            let audio_switched = if set_default_audio {
                audio::set_default_playback_by_name(device_name).unwrap_or(false)
            } else {
                false
            };
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let message = if audio_switched {
                crate::i18n::current_lang().pick(
                    format!(
                        "{} is connected and set as default Windows audio output ({} ms)",
                        device_name, elapsed_ms
                    ),
                    format!(
                        "{} 已连接，已设为 Windows 默认音频输出（{}ms）",
                        device_name, elapsed_ms
                    ),
                )
            } else {
                crate::i18n::current_lang().pick(
                    format!("{} is connected to this PC", device_name),
                    format!("{} 已连接到此电脑", device_name),
                )
            };
            return Ok(SwitchResult {
                ok: true,
                connected: true,
                audio_switched,
                elapsed_ms,
                method: "already_connected".to_string(),
                message,
            });
        }

        // Step 1: Only re-enable audio services that are actually missing/disabled
        // (e.g. disabled by an older release path). Never blindly call BluetoothSetServiceState
        // on already-enabled profiles, which can churn BTHENUM drivers without opening A2DP.
        let mut enabled_count = 0usize;
        if let Some(installed) = list_installed_services(radios[0], &info) {
            let desired = [
                AUDIO_SINK_UUID,
                HANDSFREE_UUID,
                AVRCP_UUID,
                AVRCP_TARGET_UUID,
            ];
            let missing: Vec<GUID> = desired
                .into_iter()
                .filter(|g| !installed.contains(g))
                .collect();
            if !missing.is_empty() {
                for &radio in &radios {
                    for guid in &missing {
                        let rc = unsafe {
                            BluetoothSetServiceState(
                                Some(radio),
                                &info,
                                guid,
                                BLUETOOTH_SERVICE_ENABLE,
                            )
                        };
                        if rc == 0 {
                            enabled_count += 1;
                        }
                    }
                }
                if enabled_count > 0 {
                    // Let Windows PnP finish enumerating the MMDevice audio endpoints.
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }

        // Step 2: Initiate a proper, persistent A2DP Stereo connection via
        // KSPROPERTY_ONESHOT_RECONNECT (same mechanism as Windows 11 Sound Settings).
        // Do NOT call WinRT GetRfcommServicesWithCacheModeAsync(Uncached), which opens a bare
        // ACL/SDP session without an audio profile and causes rapid connect/disconnect loops.
        let ks_reconnected =
            match audio::trigger_bt_audio_oneshot(device_name, BtAudioAction::Reconnect) {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!("KSPROPERTY_ONESHOT_RECONNECT 调用异常: {}", e);
                    0
                }
            };

        // Fallback: if no KS audio endpoint existed at all and we hadn't enabled services yet,
        // try enabling A2DP Sink + Hands-Free once so Windows recreates the endpoint.
        if ks_reconnected == 0 && enabled_count == 0 {
            for &radio in &radios {
                for guid in &[AUDIO_SINK_UUID, HANDSFREE_UUID] {
                    let rc = unsafe {
                        BluetoothSetServiceState(Some(radio), &info, guid, BLUETOOTH_SERVICE_ENABLE)
                    };
                    if rc == 0 {
                        enabled_count += 1;
                    }
                }
            }
            if enabled_count > 0 {
                thread::sleep(Duration::from_millis(500));
                let _ = audio::trigger_bt_audio_oneshot(device_name, BtAudioAction::Reconnect);
            }
        }

        // Step 3: Wait up to ~4.5s for BOTH ACL connection AND an active audio render endpoint
        // to stabilize (AirPods handoff from iPhone typically takes 1.5–3.5s).
        let mut connected = false;
        for _ in 0..36 {
            let acl_up = is_device_connected(Some(radios[0]), target_address);
            let ep_up = audio::is_active_playback_matching(device_name);
            if acl_up && ep_up {
                // Allow Windows 11 unified Bluetooth audio endpoint transitions to settle.
                thread::sleep(Duration::from_millis(320));
                connected = is_device_connected(Some(radios[0]), target_address);
                if connected && audio::is_active_playback_matching(device_name) {
                    break;
                }
            } else if acl_up {
                connected = true;
            }
            thread::sleep(Duration::from_millis(125));
        }

        // If A2DP came up without its companion HFP capture node (observed to leave AirPods 4
        // silent on Windows 11 until disconnect/reconnect), wake the unplugged HFP node while
        // keeping the user's default recording microphone untouched.
        if audio::is_active_playback_matching(device_name) {
            if let Ok(woke) = audio::ensure_companion_capture_connected(device_name) {
                if woke > 0 {
                    thread::sleep(Duration::from_millis(350));
                }
            }
        }

        let final_connected = is_device_connected(Some(radios[0]), target_address);
        let active_audio = audio::is_active_playback_matching(device_name);
        close_radios(radios);

        connected = final_connected || (connected && active_audio);

        let mut audio_switched = false;
        if set_default_audio && (active_audio || connected) {
            for _ in 0..5 {
                if let Ok(true) = audio::set_default_playback_by_name(device_name) {
                    // Verify Windows kept AirPods as the default after endpoint state churn.
                    thread::sleep(Duration::from_millis(180));
                    if audio::is_default_playback_matching(device_name) {
                        audio_switched = true;
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(140));
            }
        }

        // Nudge BthA2dp.sys into active AVDTP streaming with a brief shared-mode silent buffer.
        if active_audio {
            if let Err(e) = audio::prime_silent_audio_stream(device_name) {
                tracing::debug!("静音预热 A2DP 流跳过: {}", e);
            }
        }

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let method = if enabled_count > 0 && ks_reconnected > 0 {
            "service_enable_and_ks_reconnect"
        } else if ks_reconnected > 0 {
            "ks_oneshot_reconnect"
        } else if enabled_count > 0 {
            "bluetooth_set_service_state_enable"
        } else {
            "no_ks_endpoint_found"
        };

        let lang = crate::i18n::current_lang();
        let ok = connected && (active_audio || audio_switched);
        let message = if ok && audio_switched {
            lang.pick(
                format!(
                    "Connected {} and set as default Windows audio output ({} ms)",
                    device_name, elapsed_ms
                ),
                format!(
                    "已连接 {} 并设为 Windows 默认音频输出（{}ms）",
                    device_name, elapsed_ms
                ),
            )
        } else if ok {
            lang.pick(
                format!("Connected {} ({} ms)", device_name, elapsed_ms),
                format!("已连接 {}（{}ms）", device_name, elapsed_ms),
            )
        } else if connected && !active_audio {
            lang.pick(
                format!(
                    "Bluetooth link established for {}, but audio did not stay active (iPhone may have reclaimed it or the case may be closed). Please retry.",
                    device_name
                ),
                format!(
                    "已建立 {} 的蓝牙链路，但音频通道未保持上线（可能被 iPhone 抢回或正在合盖），请稍后重试",
                    device_name
                ),
            )
        } else if ks_reconnected == 0 && enabled_count == 0 {
            lang.pick(
                format!(
                    "No usable audio endpoint found for {}. Check pairing and audio services in Windows Bluetooth settings.",
                    device_name
                ),
                format!(
                    "未找到 {} 的可用音频端点，请先在 Windows 蓝牙设置中确认配对与音频服务正常",
                    device_name
                ),
            )
        } else {
            lang.pick(
                format!(
                    "Sent connect request to {} ({}), but it did not come online. Make sure the lid is open or pods are worn and not locked by iPhone.",
                    device_name, method
                ),
                format!(
                    "已向 {} 发送连接请求（{}），但未能稳定上线；请确认耳机已开盖/佩戴且未被 iPhone 锁定",
                    device_name, method
                ),
            )
        };

        Ok(SwitchResult {
            ok,
            connected,
            audio_switched,
            elapsed_ms,
            method: method.to_string(),
            message,
        })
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
                message: crate::i18n::current_lang()
                    .pick(
                        "Bluetooth switching is only supported on Windows",
                        "仅支持在 Windows 上执行蓝牙切换",
                    )
                    .to_string(),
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
                message: crate::i18n::current_lang()
                    .pick(
                        "Bluetooth release is only supported on Windows",
                        "仅支持在 Windows 上执行蓝牙释放",
                    )
                    .to_string(),
            })
        }
    }

    fn is_default_audio_output(&self, device_name: &str) -> bool {
        audio::is_default_playback_matching(device_name)
    }
}
