use thiserror::Error;

pub const HOTKEY_ID_TOGGLE: i32 = 1001;
pub const HOTKEY_ID_RELEASE: i32 = 1002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Win32 Virtual-Key code (e.g. 'A' = 0x41, F1 = 0x70).
    pub vk: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HotkeyParseError {
    #[error("快捷键不能为空")]
    Empty,
    #[error("快捷键缺少主按键（如 A-Z、0-9、F1-F12）")]
    MissingKey,
    #[error("全局快捷键必须至少包含一个修饰键（Ctrl/Alt/Shift/Win）")]
    MissingModifier,
    #[error("无法识别的按键: {0}")]
    UnknownToken(String),
}

impl HotkeySpec {
    /// Parse strings like `"Ctrl+Alt+A"`, `"Ctrl+Shift+F9"`, `"Win+Alt+S"`.
    pub fn parse(input: &str) -> Result<Self, HotkeyParseError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(HotkeyParseError::Empty);
        }

        let mut spec = HotkeySpec {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            vk: 0,
        };

        for raw_part in trimmed.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                continue;
            }
            let upper = part.to_ascii_uppercase();
            match upper.as_str() {
                "CTRL" | "CONTROL" => spec.ctrl = true,
                "ALT" => spec.alt = true,
                "SHIFT" => spec.shift = true,
                "WIN" | "SUPER" | "META" => spec.win = true,
                _ => {
                    if spec.vk != 0 {
                        return Err(HotkeyParseError::UnknownToken(part.to_string()));
                    }
                    spec.vk = parse_vk(&upper)
                        .ok_or_else(|| HotkeyParseError::UnknownToken(part.to_string()))?;
                }
            }
        }

        if spec.vk == 0 {
            return Err(HotkeyParseError::MissingKey);
        }
        if !spec.ctrl && !spec.alt && !spec.shift && !spec.win {
            return Err(HotkeyParseError::MissingModifier);
        }

        Ok(spec)
    }

    pub fn win32_modifiers(self) -> u32 {
        // MOD_ALT = 0x0001, MOD_CONTROL = 0x0002, MOD_SHIFT = 0x0004, MOD_WIN = 0x0008, MOD_NOREPEAT = 0x4000
        let mut mods = 0x4000u32;
        if self.alt {
            mods |= 0x0001;
        }
        if self.ctrl {
            mods |= 0x0002;
        }
        if self.shift {
            mods |= 0x0004;
        }
        if self.win {
            mods |= 0x0008;
        }
        mods
    }
}

fn parse_vk(upper: &str) -> Option<u32> {
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    if let Some(num) = upper.strip_prefix('F') {
        if let Ok(n) = num.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    match upper {
        "SPACE" => Some(0x20),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "UP" => Some(0x26),
        "DOWN" => Some(0x28),
        "LEFT" => Some(0x25),
        "RIGHT" => Some(0x27),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "INSERT" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    Toggle,
    Release,
}

/// Background Win32 message-only thread that registers global hotkeys and supports dynamic rebinding.
#[cfg(windows)]
pub struct GlobalHotkeyManager {
    thread_id: u32,
}

#[cfg(windows)]
impl GlobalHotkeyManager {
    pub fn spawn<F>(
        toggle_str: String,
        release_str: String,
        on_action: F,
    ) -> anyhow::Result<(Self, Vec<String>)>
    where
        F: Fn(HotkeyAction) + Send + 'static,
    {
        use std::sync::mpsc;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, WM_HOTKEY, WM_USER,
        };

        const WM_REBIND_HOTKEYS: u32 = WM_USER + 42;
        const WM_STOP_HOTKEYS: u32 = WM_USER + 43;

        let (init_tx, init_rx) = mpsc::channel::<(u32, Vec<String>)>();
        let shared_specs = std::sync::Arc::new(std::sync::Mutex::new((
            toggle_str.clone(),
            release_str.clone(),
        )));

        // Store shared specs in a global so rebind can update cleanly
        {
            let mut slot = HOTKEY_SPECS.lock().unwrap();
            *slot = Some(shared_specs.clone());
        }

        std::thread::Builder::new()
            .name("global-hotkeys".to_string())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                let mut msg = MSG::default();
                // Force creation of the thread message queue before signaling ready
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

                let register_all = |t_str: &str, r_str: &str| -> Vec<String> {
                    let _ = UnregisterHotKey(Some(HWND::default()), HOTKEY_ID_TOGGLE);
                    let _ = UnregisterHotKey(Some(HWND::default()), HOTKEY_ID_RELEASE);
                    let mut warnings = Vec::new();

                    match HotkeySpec::parse(t_str) {
                        Ok(spec) => {
                            if let Err(e) = RegisterHotKey(
                                Some(HWND::default()),
                                HOTKEY_ID_TOGGLE,
                                HOT_KEY_MODIFIERS(spec.win32_modifiers()),
                                spec.vk,
                            ) {
                                warnings.push(format!("注册切换快捷键 '{}' 失败: {}", t_str, e));
                            }
                        }
                        Err(e) => warnings.push(format!("切换快捷键 '{}' 无效: {}", t_str, e)),
                    }

                    match HotkeySpec::parse(r_str) {
                        Ok(spec) => {
                            if let Err(e) = RegisterHotKey(
                                Some(HWND::default()),
                                HOTKEY_ID_RELEASE,
                                HOT_KEY_MODIFIERS(spec.win32_modifiers()),
                                spec.vk,
                            ) {
                                warnings.push(format!("注册极速释放快捷键 '{}' 失败: {}", r_str, e));
                            }
                        }
                        Err(e) => warnings.push(format!("极速释放快捷键 '{}' 无效: {}", r_str, e)),
                    }
                    warnings
                };

                let warnings = register_all(&toggle_str, &release_str);
                let _ = init_tx.send((tid, warnings));

                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        match msg.wParam.0 as i32 {
                            HOTKEY_ID_TOGGLE => on_action(HotkeyAction::Toggle),
                            HOTKEY_ID_RELEASE => on_action(HotkeyAction::Release),
                            _ => {}
                        }
                    } else if msg.message == WM_REBIND_HOTKEYS {
                        let (t_s, r_s) = {
                            let guard = shared_specs.lock().unwrap();
                            guard.clone()
                        };
                        let _ = register_all(&t_s, &r_s);
                    } else if msg.message == WM_STOP_HOTKEYS {
                        break;
                    }
                }

                let _ = UnregisterHotKey(Some(HWND::default()), HOTKEY_ID_TOGGLE);
                let _ = UnregisterHotKey(Some(HWND::default()), HOTKEY_ID_RELEASE);
            })?;

        let (thread_id, warnings) = init_rx.recv()?;
        Ok((Self { thread_id }, warnings))
    }

    pub fn rebind(&self, toggle_str: String, release_str: String) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};

        const WM_REBIND_HOTKEYS: u32 = WM_USER + 42;
        if let Some(arc) = HOTKEY_SPECS.lock().unwrap().as_ref() {
            let mut guard = arc.lock().unwrap();
            *guard = (toggle_str, release_str);
        }
        unsafe {
            let _ = PostThreadMessageW(
                self.thread_id,
                WM_REBIND_HOTKEYS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[cfg(windows)]
impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};
        const WM_STOP_HOTKEYS: u32 = WM_USER + 43;
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_STOP_HOTKEYS, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(windows)]
static HOTKEY_SPECS: std::sync::Mutex<Option<std::sync::Arc<std::sync::Mutex<(String, String)>>>> =
    std::sync::Mutex::new(None);
