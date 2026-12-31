use std::sync::Mutex;

use thiserror::Error;

use crate::aap::codec::{
    encode_listening_mode_frame, format_hex, AAP_HANDSHAKE_PACKET, AAP_L2CAP_PSM,
    AAP_REQUEST_NOTIFICATIONS_PACKET, AAP_SET_FEATURE_FLAGS_PACKET,
};
use crate::model::{AapChannelState, AapStatus, AirPodsModel, ListeningMode};

#[derive(Debug, Error)]
pub enum AapTransportError {
    #[error("当前设备型号 ({model}) 硬件不支持 {mode} 模式")]
    ModelUnsupported { model: String, mode: String },
    #[error("蓝牙设备未连接，无法发送 AAP 降噪控制指令")]
    DeviceDisconnected,
    #[error("Windows 蓝牙协议栈当前不允许用户态建立 L2CAP PSM 0x1001 通道 ({detail})")]
    HostL2capUnavailable { code: i32, detail: String },
    #[error("AAP 通道通信失败: {0}")]
    Io(String),
}

impl AapTransportError {
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::ModelUnsupported { .. } => "MODEL_UNSUPPORTED",
            Self::DeviceDisconnected => "DEVICE_DISCONNECTED",
            Self::HostL2capUnavailable { .. } => "WINDOWS_L2CAP_UNAVAILABLE",
            Self::Io(_) => "AAP_IO_ERROR",
        }
    }
}

pub trait AapTransport: Send + Sync {
    /// Probe whether AAP L2CAP PSM 0x1001 control is available for the given device and model.
    fn probe_channel(
        &self,
        bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
    ) -> AapStatus;

    /// Attempt to switch AirPods listening mode over AAP L2CAP PSM 0x1001.
    /// Implementations MUST NOT report fake success if the underlying host stack cannot send the frame.
    fn set_listening_mode(
        &self,
        bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
        mode: ListeningMode,
    ) -> Result<ListeningMode, AapTransportError>;
}

/// Real Windows AAP transport adapter.
///
/// Probing and sending go through Winsock2 `AF_BTH` (`BTHPROTO_L2CAP = 0x0100`, PSM `0x1001`).
/// On standard Windows 10/11 desktop stacks, Microsoft's `BthPort` driver typically restricts
/// user-mode Winsock2 to `BTHPROTO_RFCOMM (0x0003)` and returns `WSAEPROTONOSUPPORT (10043)`
/// for user-mode L2CAP sockets. When that happens, this adapter reports the exact error honestly
/// without faking a successful mode switch.
#[derive(Debug, Default)]
pub struct WindowsAapTransport;

impl WindowsAapTransport {
    pub fn new() -> Self {
        Self
    }

    #[cfg(windows)]
    fn try_send_l2cap_frames(bt_address: u64, frames: &[&[u8]]) -> Result<(), AapTransportError> {
        use std::mem::{size_of, zeroed};
        use windows::Win32::Networking::WinSock::{
            closesocket, connect, send, socket, WSACleanup, WSAGetLastError, WSAStartup, SOCKADDR,
            SOCKET_ERROR, SOCK_STREAM, WSADATA,
        };

        // Windows Bluetooth Winsock constants (from ws2bth.h)
        const AF_BTH: i32 = 32;
        const BTHPROTO_L2CAP: i32 = 0x0100;
        const WSAEPROTONOSUPPORT: i32 = 10043;
        const WSAESOCKTNOSUPPORT: i32 = 10044;
        const WSAEACCES: i32 = 10013;
        const WSAENETDOWN: i32 = 10050;

        #[repr(C, packed)]
        struct SockAddrBth {
            address_family: u16,
            bt_addr: u64,
            service_class_id: [u8; 16],
            port: u32,
        }

        unsafe {
            let mut wsa_data: WSADATA = zeroed();
            let startup = WSAStartup(0x0202, &mut wsa_data);
            if startup != 0 {
                return Err(AapTransportError::Io(format!(
                    "WSAStartup failed with error {}",
                    startup
                )));
            }

            let sock = match socket(AF_BTH, SOCK_STREAM, BTHPROTO_L2CAP) {
                Ok(s) => s,
                Err(_) => {
                    let code = WSAGetLastError().0;
                    let _ = WSACleanup();
                    if matches!(code, WSAEPROTONOSUPPORT | WSAESOCKTNOSUPPORT | WSAEACCES) {
                        return Err(AapTransportError::HostL2capUnavailable {
                            code,
                            detail: format!(
                                "WinSock error {}：Windows 原生用户态蓝牙驱动未开放 L2CAP (PSM 0x{:04X}) 套接字，需内核级 L2CAP 驱动或系统支持",
                                code, AAP_L2CAP_PSM
                            ),
                        });
                    }
                    return Err(AapTransportError::Io(format!(
                        "创建 Bluetooth L2CAP 套接字失败 (WSA {})",
                        code
                    )));
                }
            };

            let addr = SockAddrBth {
                address_family: AF_BTH as u16,
                bt_addr: bt_address,
                service_class_id: [0u8; 16],
                port: AAP_L2CAP_PSM as u32,
            };

            let conn_res = connect(
                sock,
                &addr as *const SockAddrBth as *const SOCKADDR,
                size_of::<SockAddrBth>() as i32,
            );
            if conn_res == SOCKET_ERROR {
                let code = WSAGetLastError().0;
                let _ = closesocket(sock);
                let _ = WSACleanup();
                if matches!(
                    code,
                    WSAEPROTONOSUPPORT | WSAESOCKTNOSUPPORT | WSAEACCES | WSAENETDOWN
                ) {
                    return Err(AapTransportError::HostL2capUnavailable {
                        code,
                        detail: format!(
                            "WSA {}：Windows 原生蓝牙栈禁止普通应用直连 L2CAP 0x{:04X}，请长按耳机柄切换或安装内核级 AAP 驱动",
                            code, AAP_L2CAP_PSM
                        ),
                    });
                }
                return Err(AapTransportError::Io(format!(
                    "连接 AirPods AAP L2CAP 通道 (PSM 0x{:04X}) 失败 (WSA {})",
                    AAP_L2CAP_PSM, code
                )));
            }

            for frame in frames {
                let sent = send(
                    sock,
                    frame,
                    windows::Win32::Networking::WinSock::SEND_RECV_FLAGS(0),
                );
                if sent == SOCKET_ERROR {
                    let code = WSAGetLastError().0;
                    let _ = closesocket(sock);
                    let _ = WSACleanup();
                    return Err(AapTransportError::Io(format!(
                        "发送 AAP 帧 [{}] 失败 (WSA {})",
                        format_hex(frame),
                        code
                    )));
                }
            }

            let _ = closesocket(sock);
            let _ = WSACleanup();
            Ok(())
        }
    }

    #[cfg(not(windows))]
    fn try_send_l2cap_frames(_bt_address: u64, _frames: &[&[u8]]) -> Result<(), AapTransportError> {
        Err(AapTransportError::HostL2capUnavailable {
            code: -1,
            detail: "非 Windows 平台未启用 WinSock Bluetooth L2CAP 适配器".to_string(),
        })
    }

    #[cfg(windows)]
    fn probe_l2cap_socket_support() -> Result<(), (i32, String)> {
        // On Windows 10/11, `socket(AF_BTH, SOCK_STREAM, BTHPROTO_L2CAP)` can return a handle
        // while `connect()` to PSM 0x1001 is ALWAYS rejected by Microsoft's user-mode BthPort stack
        // with WSAENETDOWN (10050) unless a kernel-mode AAP driver (e.g. MagicAAP) is bound to
        // Apple's AAP Server service node `{74ec2172-0bad-4d01-8f77-997b2be0722a}`.
        if Self::has_bound_aap_kernel_service() {
            Ok(())
        } else {
            Err((
                10050,
                "Windows 原生蓝牙未向普通应用开放 L2CAP (0x1001) 控制通道，请长按耳机柄切换（或需内核级 AAP 驱动）；电量、弹窗与一键切设备不受影响".to_string(),
            ))
        }
    }

    #[cfg(windows)]
    fn has_bound_aap_kernel_service() -> bool {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
            KEY_READ,
        };

        let root_path: Vec<u16> = "SYSTEM\\CurrentControlSet\\Enum\\BTHENUM"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let svc_val: Vec<u16> = "Service".encode_utf16().chain(Some(0)).collect();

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
                return false;
            }

            let mut found = false;
            let mut idx = 0u32;
            let mut name_buf = [0u16; 256];
            loop {
                let mut name_len = name_buf.len() as u32;
                if RegEnumKeyExW(
                    h_root,
                    idx,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
                .is_err()
                {
                    break;
                }
                idx += 1;
                let subkey = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                if !subkey
                    .to_ascii_lowercase()
                    .contains("74ec2172-0bad-4d01-8f77-997b2be0722a")
                {
                    continue;
                }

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
                    let mut c_idx = 0u32;
                    let mut c_buf = [0u16; 256];
                    loop {
                        let mut c_len = c_buf.len() as u32;
                        if RegEnumKeyExW(
                            h_sub,
                            c_idx,
                            Some(PWSTR(c_buf.as_mut_ptr())),
                            &mut c_len,
                            None,
                            None,
                            None,
                            None,
                        )
                        .is_err()
                        {
                            break;
                        }
                        c_idx += 1;
                        let child_wide: Vec<u16> = c_buf[..c_len as usize]
                            .iter()
                            .copied()
                            .chain(Some(0))
                            .collect();
                        let mut h_child = HKEY::default();
                        if RegOpenKeyExW(
                            h_sub,
                            PCWSTR(child_wide.as_ptr()),
                            Some(0),
                            KEY_READ,
                            &mut h_child,
                        )
                        .is_ok()
                        {
                            let mut bytes = 0u32;
                            if RegQueryValueExW(
                                h_child,
                                PCWSTR(svc_val.as_ptr()),
                                None,
                                None,
                                None,
                                Some(&mut bytes),
                            )
                            .is_ok()
                                && bytes > 2
                            {
                                found = true;
                            }
                            let _ = RegCloseKey(h_child);
                        }
                        if found {
                            break;
                        }
                    }
                    let _ = RegCloseKey(h_sub);
                }
                if found {
                    break;
                }
            }

            let _ = RegCloseKey(h_root);
            found
        }
    }

    #[cfg(not(windows))]
    fn probe_l2cap_socket_support() -> Result<(), (i32, String)> {
        Err((-1, "仅支持 Windows 主机探测".to_string()))
    }
}

impl AapTransport for WindowsAapTransport {
    fn probe_channel(
        &self,
        bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
    ) -> AapStatus {
        if let Some(m) = model {
            let caps = m.capabilities();
            if !caps.supports_anc && !caps.supports_transparency {
                return AapStatus {
                    state: AapChannelState::NotApplicable,
                    supported_by_model: false,
                    can_control_on_host: false,
                    reason: format!(
                        "{} 硬件不支持主动降噪/通透模式，已自动降级隐藏降噪控制",
                        m.display_name()
                    ),
                    psm: AAP_L2CAP_PSM,
                };
            }
        }

        let supported_by_model = model
            .map(|m| m.capabilities().supports_anc)
            .unwrap_or(false);

        if !connected || bt_address.is_none() {
            return AapStatus {
                state: AapChannelState::Disconnected,
                supported_by_model,
                can_control_on_host: false,
                reason: "请先将 AirPods 连接到电脑，再进行降噪通道探测".to_string(),
                psm: AAP_L2CAP_PSM,
            };
        }

        match Self::probe_l2cap_socket_support() {
            Ok(()) => AapStatus {
                state: AapChannelState::Ready,
                supported_by_model: true,
                can_control_on_host: true,
                reason: format!("AAP L2CAP (PSM 0x{:04X}) 套接字探测就绪", AAP_L2CAP_PSM),
                psm: AAP_L2CAP_PSM,
            },
            Err((_code, reason)) => AapStatus {
                state: AapChannelState::UnavailableOnWindows,
                supported_by_model: model.map(|m| m.capabilities().supports_anc).unwrap_or(true),
                can_control_on_host: false,
                reason,
                psm: AAP_L2CAP_PSM,
            },
        }
    }

    fn set_listening_mode(
        &self,
        bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
        mode: ListeningMode,
    ) -> Result<ListeningMode, AapTransportError> {
        if let Some(m) = model {
            if !m.supports_mode(mode) {
                return Err(AapTransportError::ModelUnsupported {
                    model: m.display_name(),
                    mode: mode.display_zh().to_string(),
                });
            }
        }

        if !connected {
            return Err(AapTransportError::DeviceDisconnected);
        }
        let addr = bt_address.ok_or(AapTransportError::DeviceDisconnected)?;

        let cmd =
            encode_listening_mode_frame(mode).map_err(|e| AapTransportError::Io(e.to_string()))?;

        Self::try_send_l2cap_frames(
            addr,
            &[
                &AAP_HANDSHAKE_PACKET,
                &AAP_SET_FEATURE_FLAGS_PACKET,
                &AAP_REQUEST_NOTIFICATIONS_PACKET,
                &cmd,
            ],
        )?;

        Ok(mode)
    }
}

/// Deterministic mock AAP transport for unit and HTTP API integration testing.
#[derive(Debug)]
pub struct MockAapTransport {
    pub host_supports_l2cap: bool,
    pub sent_frames: Mutex<Vec<Vec<u8>>>,
}

impl MockAapTransport {
    pub fn new(host_supports_l2cap: bool) -> Self {
        Self {
            host_supports_l2cap,
            sent_frames: Mutex::new(Vec::new()),
        }
    }
}

impl AapTransport for MockAapTransport {
    fn probe_channel(
        &self,
        _bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
    ) -> AapStatus {
        if let Some(m) = model {
            if !m.capabilities().supports_anc {
                return AapStatus {
                    state: AapChannelState::NotApplicable,
                    supported_by_model: false,
                    can_control_on_host: false,
                    reason: format!("{} 不支持降噪/通透模式", m.display_name()),
                    psm: AAP_L2CAP_PSM,
                };
            }
        }
        if !connected {
            return AapStatus {
                state: AapChannelState::Disconnected,
                supported_by_model: model
                    .map(|m| m.capabilities().supports_anc)
                    .unwrap_or(false),
                can_control_on_host: false,
                reason: "设备未连接".to_string(),
                psm: AAP_L2CAP_PSM,
            };
        }
        if self.host_supports_l2cap {
            AapStatus {
                state: AapChannelState::Ready,
                supported_by_model: true,
                can_control_on_host: true,
                reason: "Mock AAP L2CAP 通道就绪".to_string(),
                psm: AAP_L2CAP_PSM,
            }
        } else {
            AapStatus {
                state: AapChannelState::UnavailableOnWindows,
                supported_by_model: true,
                can_control_on_host: false,
                reason: "模拟 Windows L2CAP 不可用 (WSA 10043)".to_string(),
                psm: AAP_L2CAP_PSM,
            }
        }
    }

    fn set_listening_mode(
        &self,
        bt_address: Option<u64>,
        connected: bool,
        model: Option<AirPodsModel>,
        mode: ListeningMode,
    ) -> Result<ListeningMode, AapTransportError> {
        if let Some(m) = model {
            if !m.supports_mode(mode) {
                return Err(AapTransportError::ModelUnsupported {
                    model: m.display_name(),
                    mode: mode.display_zh().to_string(),
                });
            }
        }
        if !connected || bt_address.is_none() {
            return Err(AapTransportError::DeviceDisconnected);
        }
        if !self.host_supports_l2cap {
            return Err(AapTransportError::HostL2capUnavailable {
                code: 10043,
                detail: "模拟 Windows 驱动不支持用户态 L2CAP".to_string(),
            });
        }
        let frame =
            encode_listening_mode_frame(mode).map_err(|e| AapTransportError::Io(e.to_string()))?;
        if let Ok(mut guard) = self.sent_frames.lock() {
            guard.push(frame.to_vec());
        }
        Ok(mode)
    }
}
