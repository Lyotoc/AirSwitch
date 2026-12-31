//! Windows CoreAudio integration: query active default playback endpoint,
//! switch default audio output to AirPods (preferring A2DP Stereo over Hands-Free),
//! and trigger clean Bluetooth audio connect/disconnect via `KSPROPSETID_BtAudio`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtAudioAction {
    Reconnect,
    Disconnect,
}

#[cfg(windows)]
mod win_impl {
    use std::mem::size_of;
    use std::ptr::null_mut;
    use std::thread;
    use std::time::Duration;

    use anyhow::{anyhow, Result};
    use windows::core::{Interface, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IAudioClient,
        IAudioRenderClient, IDeviceTopology, IMMDevice, IMMDeviceEnumerator, IPart,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE,
        DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED,
    };
    use windows::Win32::Media::KernelStreaming::{
        IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_ONESHOT_DISCONNECT,
        KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_GET, KSPROPSETID_BtAudio,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
        STGM_READ,
    };

    use super::BtAudioAction;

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

    struct EndpointCandidate {
        device: IMMDevice,
        friendly_name: String,
        score: i32,
        is_hands_free: bool,
        is_active: bool,
    }

    fn ensure_com_init() {
        unsafe {
            // Use STA (COINIT_APARTMENTTHREADED) so calling CoreAudio from the UI thread
            // never conflicts with OLE / WebView2 / tao's OleInitialize requirement.
            // On MTA background threads, RPC_E_CHANGED_MODE is harmlessly ignored.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
    }

    fn device_friendly_name(device: &IMMDevice) -> Option<String> {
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

    fn is_hands_free_name(lower: &str) -> bool {
        lower.contains("hands-free") || lower.contains("免提")
    }

    fn score_endpoint(lower: &str, needle: &str) -> Option<(i32, bool)> {
        let exact = lower.contains(needle);
        let loose_airpods = !exact && needle.contains("airpods") && lower.contains("airpods");
        if !exact && !loose_airpods {
            return None;
        }
        let hfp = is_hands_free_name(lower);
        // Strongly prefer exact device match and high-quality A2DP Stereo over Hands-Free AG Audio.
        let mut score = if exact { 100 } else { 10 };
        if lower.contains("stereo")
            || lower.contains("立体声")
            || lower.contains("headphones")
            || lower.contains("耳机")
        {
            score += 5;
        }
        if hfp {
            score -= 20;
        }
        Some((score, hfp))
    }

    fn enumerate_matching_endpoints(
        enumerator: &IMMDeviceEnumerator,
        device_name: &str,
        flow: EDataFlow,
        state_mask: DEVICE_STATE,
    ) -> Result<Vec<EndpointCandidate>> {
        let needle = device_name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }

        let mut candidates = Vec::new();
        unsafe {
            let collection = enumerator.EnumAudioEndpoints(flow, state_mask)?;
            let count = collection.GetCount()?;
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
                let Some((score, is_hands_free)) = score_endpoint(&lower, &needle) else {
                    continue;
                };
                let is_active = dev
                    .GetState()
                    .map(|s| s == DEVICE_STATE_ACTIVE)
                    .unwrap_or(false);
                candidates.push(EndpointCandidate {
                    device: dev,
                    friendly_name: friendly,
                    score,
                    is_hands_free,
                    is_active,
                });
            }
        }

        candidates.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.is_active.cmp(&a.is_active))
                .then_with(|| a.friendly_name.cmp(&b.friendly_name))
        });

        Ok(candidates)
    }

    fn pwstr_to_string_and_free(p: PWSTR) -> Option<String> {
        if p.is_null() {
            return None;
        }
        unsafe {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        }
    }

    fn open_bt_ks_control(
        enumerator: &IMMDeviceEnumerator,
        endpoint: &IMMDevice,
    ) -> Result<IKsControl> {
        unsafe {
            let topo: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None)?;
            let conn_count = topo.GetConnectorCount()?;
            for idx in 0..conn_count {
                let Ok(conn) = topo.GetConnector(idx) else {
                    continue;
                };
                let Ok(peer_conn) = conn.GetConnectedTo() else {
                    continue;
                };
                let Ok(peer_part) = peer_conn.cast::<IPart>() else {
                    continue;
                };
                let Ok(peer_topo) = peer_part.GetTopologyObject() else {
                    continue;
                };
                let Ok(peer_id_pwstr) = peer_topo.GetDeviceId() else {
                    continue;
                };
                let peer_id = pwstr_to_string_and_free(peer_id_pwstr);
                let Some(peer_id_str) = peer_id else {
                    continue;
                };
                let wide: Vec<u16> = peer_id_str.encode_utf16().chain(Some(0)).collect();
                if let Ok(peer_dev) = enumerator.GetDevice(PCWSTR(wide.as_ptr())) {
                    if let Ok(ks) = peer_dev.Activate::<IKsControl>(CLSCTX_ALL, None) {
                        return Ok(ks);
                    }
                }
            }
            // Fallback: try activating IKsControl directly on the endpoint device.
            endpoint
                .Activate::<IKsControl>(CLSCTX_ALL, None)
                .map_err(|e| anyhow!("未找到蓝牙音频控制接口 IKsControl: {}", e))
        }
    }

    fn send_ks_bt_oneshot(ks: &IKsControl, action: BtAudioAction) -> Result<()> {
        let prop_id = match action {
            BtAudioAction::Reconnect => KSPROPERTY_ONESHOT_RECONNECT.0 as u32,
            BtAudioAction::Disconnect => KSPROPERTY_ONESHOT_DISCONNECT.0 as u32,
        };
        let prop = KSIDENTIFIER {
            Anonymous: KSIDENTIFIER_0 {
                Anonymous: KSIDENTIFIER_0_0 {
                    Set: KSPROPSETID_BtAudio,
                    Id: prop_id,
                    Flags: KSPROPERTY_TYPE_GET,
                },
            },
        };
        let mut bytes_returned = 0u32;
        unsafe {
            ks.KsProperty(
                &prop,
                size_of::<KSIDENTIFIER>() as u32,
                null_mut(),
                0,
                &mut bytes_returned,
            )?;
        }
        Ok(())
    }

    pub fn is_active_playback_matching(device_name: &str) -> bool {
        ensure_com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(_) => return false,
                };
            enumerate_matching_endpoints(&enumerator, device_name, eRender, DEVICE_STATE_ACTIVE)
                .map(|list| !list.is_empty())
                .unwrap_or(false)
        }
    }

    /// Trigger Windows Bluetooth audio driver (`BthA2dp.sys` / `bthhfenum.sys`) one-shot
    /// reconnect or disconnect via `KSPROPSETID_BtAudio`.
    ///
    /// - On `Reconnect`: targets the highest-scoring **A2DP Stereo** render endpoint first and stops
    ///   once accepted, avoiding simultaneous A2DP/HFP race during initial ACL negotiation.
    /// - On `Disconnect`: sends disconnect to **all** matching render AND capture endpoints
    ///   (`BthA2dp` + `BthHfp`) so neither profile lingers in a half-connected state.
    pub fn trigger_bt_audio_oneshot(device_name: &str, action: BtAudioAction) -> Result<usize> {
        ensure_com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let state_mask = match action {
                BtAudioAction::Reconnect => {
                    DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)
                }
                BtAudioAction::Disconnect => DEVICE_STATE_ACTIVE,
            };
            let flows: &[EDataFlow] = match action {
                BtAudioAction::Reconnect => &[eRender],
                BtAudioAction::Disconnect => &[eRender, eCapture],
            };

            let mut succeeded = 0usize;
            for &flow in flows {
                let candidates =
                    enumerate_matching_endpoints(&enumerator, device_name, flow, state_mask)?;
                for cand in &candidates {
                    let ks = match open_bt_ks_control(&enumerator, &cand.device) {
                        Ok(k) => k,
                        Err(e) => {
                            tracing::debug!(
                                "跳过端点 '{}' (无法打开 IKsControl): {}",
                                cand.friendly_name,
                                e
                            );
                            continue;
                        }
                    };
                    match send_ks_bt_oneshot(&ks, action) {
                        Ok(()) => {
                            succeeded += 1;
                            tracing::info!(
                                "KS {:?} 成功: '{}' (flow={}, hfp={}, active={})",
                                action,
                                cand.friendly_name,
                                flow.0,
                                cand.is_hands_free,
                                cand.is_active
                            );
                            if action == BtAudioAction::Reconnect && !cand.is_hands_free {
                                return Ok(succeeded);
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                "KS {:?} 失败 '{}': {}",
                                action,
                                cand.friendly_name,
                                e
                            );
                        }
                    }
                }
            }
            Ok(succeeded)
        }
    }

    /// On Windows 11, reconnecting only `BthA2dp.sys` can occasionally leave the AirPods in a
    /// half-connected silent state where the companion `BthHfp` capture node stays `UNPLUGGED`.
    /// This asks any still-unplugged matching `eCapture` endpoint to connect without altering the
    /// user's default recording microphone.
    pub fn ensure_companion_capture_connected(device_name: &str) -> Result<usize> {
        ensure_com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let state_mask = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
            let candidates =
                enumerate_matching_endpoints(&enumerator, device_name, eCapture, state_mask)?;
            let mut woke = 0usize;
            for cand in &candidates {
                if cand.is_active {
                    continue;
                }
                if let Ok(ks) = open_bt_ks_control(&enumerator, &cand.device) {
                    if send_ks_bt_oneshot(&ks, BtAudioAction::Reconnect).is_ok() {
                        woke += 1;
                        tracing::info!("已同步唤醒伴随 HFP 端点: '{}'", cand.friendly_name);
                    }
                }
            }
            Ok(woke)
        }
    }

    /// Push a brief shared-mode silent buffer to the active A2DP render endpoint so
    /// `BthA2dp.sys` immediately transitions the AirPods AVDTP link into `STREAMING`.
    pub fn prime_silent_audio_stream(device_name: &str) -> Result<()> {
        ensure_com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let candidates =
                enumerate_matching_endpoints(&enumerator, device_name, eRender, DEVICE_STATE_ACTIVE)?;
            let Some(best) = candidates.first() else {
                return Ok(());
            };

            let client: IAudioClient = best.device.Activate(CLSCTX_ALL, None)?;
            let mix_fmt = client.GetMixFormat()?;
            if mix_fmt.is_null() {
                return Ok(());
            }

            let init_res = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                0,
                2_000_000, // 200ms in 100ns units
                0,
                mix_fmt,
                None,
            );
            CoTaskMemFree(Some(mix_fmt as *const _));
            init_res?;

            let frames = client.GetBufferSize()?;
            if frames > 0 {
                let render: IAudioRenderClient = client.GetService()?;
                if render.GetBuffer(frames).is_ok() {
                    let _ = render.ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
                }
            }

            client.Start()?;
            thread::sleep(Duration::from_millis(140));
            let _ = client.Stop();
            Ok(())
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
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let candidates =
                enumerate_matching_endpoints(&enumerator, device_name, eRender, DEVICE_STATE_ACTIVE)?;
            let Some(best) = candidates.first() else {
                return Ok(false);
            };

            let id_pwstr = best.device.GetId()?;
            let wide = id_pwstr.as_wide();
            let mut endpoint_wide = Vec::with_capacity(wide.len() + 1);
            endpoint_wide.extend_from_slice(wide);
            endpoint_wide.push(0);
            CoTaskMemFree(Some(id_pwstr.0 as *const _));

            let mut raw_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let unk = CoCreateInstance::<_, windows::core::IUnknown>(
                &CLSID_POLICY_CONFIG_CLIENT,
                None,
                CLSCTX_ALL,
            )
            .map_err(|e| anyhow!("创建 IPolicyConfig 失败: {}", e))?;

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

pub fn is_active_playback_matching(device_name: &str) -> bool {
    #[cfg(windows)]
    {
        win_impl::is_active_playback_matching(device_name)
    }
    #[cfg(not(windows))]
    {
        let _ = device_name;
        false
    }
}

pub fn trigger_bt_audio_oneshot(device_name: &str, action: BtAudioAction) -> anyhow::Result<usize> {
    #[cfg(windows)]
    {
        win_impl::trigger_bt_audio_oneshot(device_name, action)
    }
    #[cfg(not(windows))]
    {
        let _ = (device_name, action);
        Ok(0)
    }
}

pub fn ensure_companion_capture_connected(device_name: &str) -> anyhow::Result<usize> {
    #[cfg(windows)]
    {
        win_impl::ensure_companion_capture_connected(device_name)
    }
    #[cfg(not(windows))]
    {
        let _ = device_name;
        Ok(0)
    }
}

pub fn prime_silent_audio_stream(device_name: &str) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        win_impl::prime_silent_audio_stream(device_name)
    }
    #[cfg(not(windows))]
    {
        let _ = device_name;
        Ok(())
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
