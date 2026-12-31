use anyhow::{Context, Result};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "AirSwitch";

/// Check whether `AirSwitch` is currently registered in HKCU\...\Run.
/// Read-only query; never modifies the registry.
#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey: Vec<u16> = RUN_SUBKEY.encode_utf16().chain(Some(0)).collect();
    let value_name: Vec<u16> = VALUE_NAME.encode_utf16().chain(Some(0)).collect();

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut size = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        exists && size > 0
    }
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

/// Enable or disable autostart in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
/// MUST only be invoked when the user explicitly toggles the autostart switch in Settings or Tray.
#[cfg(windows)]
pub fn set_autostart_enabled(enable: bool) -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    let subkey: Vec<u16> = RUN_SUBKEY.encode_utf16().chain(Some(0)).collect();
    let value_name: Vec<u16> = VALUE_NAME.encode_utf16().chain(Some(0)).collect();

    unsafe {
        let mut hkey = HKEY::default();
        let lang = crate::i18n::current_lang();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .context(lang.pick(
            "Failed to open HKCU\\...\\Run registry key",
            "打开 HKCU\\...\\Run 注册表项失败",
        ))?;

        let result = if enable {
            let exe = std::env::current_exe().context(lang.pick(
                "Failed to determine current executable path",
                "无法获取当前程序路径",
            ))?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            let byte_slice = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                Some(0),
                REG_SZ,
                Some(byte_slice),
            )
            .ok()
            .context(lang.pick(
                "Failed to write startup registry value",
                "写入开机自启注册表项失败",
            ))
        } else {
            // Ignore ERROR_FILE_NOT_FOUND when deleting an already-absent entry
            let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn set_autostart_enabled(_enable: bool) -> Result<()> {
    Ok(())
}
