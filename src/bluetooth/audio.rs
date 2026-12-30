//! Windows CoreAudio integration: query active default playback endpoint and
//! switch default audio output to AirPods (preferring A2DP Stereo over Hands-Free).

#[cfg(windows)]
mod win_impl {
    use anyhow::{anyhow, Result};
    use windows::core::{GUID, HRESULT, PCWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDeviceEnumerator,
        MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
        STGM_READ,
    };

    /// Undocumented-but-standard Windows Vista/10/11 `CPolicyConfigClient` CLSID.
    const CLSID_POLICY_CONFIG_CLIENT: GUID =
        GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    /// `IPolicyConfig` interface IID.
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    /// Minimal COM vtable projection for `IPolicyConfig::SetDefaultEndpoint` (vtable slot 13).
    #[repr(C)]
    struct IPolicyConfigVtbl {
        // IUnknown (0..2)
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        // IPolicyConfig slots 3..12
        get_mix_format: usize,
        get_device_format: usize,
        reset_device_format: usize,
        set_device_format: usize,
        get_processing_period: usize,
        set_processing_period: usize,
        get_share_mode: usize,
        set_share_mode: usize,
        get_property_value: usize,
        set_property_value: usize,
        // Slot 13: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole eRole) -> HRESULT
        set_default_endpoint:
            unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    }

    #[repr(C)]
    struct RawPolicyConfig {
        vtbl: *const IPolicyConfigVtbl,
    }

    fn ensure_com_init() {
        unsafe {
            // Use STA (COINIT_APARTMENTTHREADED) so calling CoreAudio from the UI thread
            // never conflicts with OLE / WebView2 / tao's OleInitialize requirement.
            // On MTA background threads, RPC_E_CHANGED_MODE is harmlessly ignored.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
    }

    fn device_friendly_name(
        device: &windows::Win32::Media::Audio::IMMDevice,
    ) -> Option<String> {
        unsafe {
            let store = device.OpenPropertyStore(STGM_READ).ok()?;
            let prop = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
            let s = prop.to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    }

    pub fn is_default_playback_matching(device_name: &str) -> bool {
        if device_name.trim().is_empty() {
            return false;
        }
        ensure_com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(_) => return false,
                };
            let default_dev = match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(_) => return false,
            };
            let friendly = match device_friendly_name(&default_dev) {
                Some(f) => f.to_ascii_lowercase(),
                None => return false,
            };
            let needle = device_name.trim().to_ascii_lowercase();
            friendly.contains(&needle) || (needle.contains("airpods") && friendly.contains("airpods"))
        }
    }

    pub fn set_default_playback_by_name(device_name: &str) -> Result<bool> {
        ensure_com_init();
        let needle = device_name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Ok(false);
        }

        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let collection = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let count = collection.GetCount()?;

            let mut best_id: Option<(i32, Vec<u16>)> = None;

            for i in 0..count {
                let dev = match collection.Item(i) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let friendly = match device_friendly_name(&dev) {
                    Some(f) => f,
                    None => continue,
                };
                let lower = friendly.to_ascii_lowercase();
                let matches = lower.contains(&needle)
                    || (needle.contains("airpods") && lower.contains("airpods"));
                if !matches {
                    continue;
                }

                // Prefer high-quality A2DP Stereo over low-bandwidth Hands-Free AG Audio
                let mut score = 10;
                if lower.contains("stereo") || lower.contains("立体声") || lower.contains("headphones") || lower.contains("耳机") {
                    score += 5;
                }
                if lower.contains("hands-free") || lower.contains("免提") {
                    score -= 6;
                }

                if let Ok(id_pwstr) = dev.GetId() {
                    let wide = id_pwstr.as_wide();
                    let mut buf = Vec::with_capacity(wide.len() + 1);
                    buf.extend_from_slice(wide);
                    buf.push(0);
                    CoTaskMemFree(Some(id_pwstr.0 as *const _));

                    if best_id.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                        best_id = Some((score, buf));
                    }
                }
            }

            let Some((_, endpoint_wide)) = best_id else {
                return Ok(false);
            };

            let mut raw_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let hr = windows::Win32::System::Com::CoCreateInstance::<_, windows::core::IUnknown>(
                &CLSID_POLICY_CONFIG_CLIENT,
                None,
                CLSCTX_ALL,
            );
            let unk = match hr {
                Ok(u) => u,
                Err(e) => return Err(anyhow!("创建 IPolicyConfig 失败: {}", e)),
            };

            let qi_hr = windows::core::Interface::query(&unk, &IID_POLICY_CONFIG, &mut raw_ptr);
            if qi_hr.is_err() || raw_ptr.is_null() {
                return Err(anyhow!("查询 IPolicyConfig 接口失败: {:?}", qi_hr));
            }

            let policy = raw_ptr as *mut RawPolicyConfig;
            let vtbl = (*policy).vtbl;
            let pcwstr = PCWSTR(endpoint_wide.as_ptr());

            let r1 = ((*vtbl).set_default_endpoint)(raw_ptr, pcwstr, eConsole);
            let r2 = ((*vtbl).set_default_endpoint)(raw_ptr, pcwstr, eMultimedia);
            let r3 = ((*vtbl).set_default_endpoint)(raw_ptr, pcwstr, eCommunications);
            ((*vtbl).release)(raw_ptr);

            Ok(r1.is_ok() || r2.is_ok() || r3.is_ok())
        }
    }
}

pub fn is_default_playback_matching(device_name: &str) -> bool {
    #[cfg(windows)]
    {
        win_impl::is_default_playback_matching(device_name)
    }
    #[cfg(not(windows))]
    {
        let _ = device_name;
        false
    }
}

pub fn set_default_playback_by_name(device_name: &str) -> anyhow::Result<bool> {
    #[cfg(windows)]
    {
        win_impl::set_default_playback_by_name(device_name)
    }
    #[cfg(not(windows))]
    {
        let _ = device_name;
        Ok(false)
    }
}
