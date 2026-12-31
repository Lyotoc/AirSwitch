use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// Supported UI & system message languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lang {
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
}

const ACTIVE_UNSET: u8 = 0;
const ACTIVE_EN: u8 = 1;
const ACTIVE_ZH_CN: u8 = 2;

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(ACTIVE_UNSET);

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub fn resolve(pref: &str) -> Self {
        match normalize_language_pref(pref) {
            "en" => Self::En,
            "zh-CN" => Self::ZhCn,
            _ => detect_system_lang(),
        }
    }

    #[inline]
    pub fn pick<T>(self, en: T, zh: T) -> T {
        match self {
            Self::En => en,
            Self::ZhCn => zh,
        }
    }
}

/// Normalize a user-supplied language preference into `"system"`, `"en"`, or `"zh-CN"`.
pub fn normalize_language_pref(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    if lower == "en" || lower.starts_with("en-") {
        "en"
    } else if lower == "zh" || lower.starts_with("zh-") {
        "zh-CN"
    } else {
        "system"
    }
}

/// Detect the OS UI language (Simplified Chinese -> `ZhCn`, everything else -> `En`).
pub fn detect_system_lang() -> Lang {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // SAFETY: Win32 API takes no parameters and returns the current user's LANGID.
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        let primary = lang_id & 0x03FF;
        // LANG_CHINESE = 0x04
        if primary == 0x04 {
            Lang::ZhCn
        } else {
            Lang::En
        }
    }
    #[cfg(not(windows))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key) {
                let lower = val.trim().to_ascii_lowercase();
                if lower.starts_with("zh") {
                    return Lang::ZhCn;
                }
                if lower.starts_with("en") {
                    return Lang::En;
                }
            }
        }
        Lang::En
    }
}

/// Store the active desktop application language so low-level OS adapters
/// (`windows_bt`, `aap`, `hotkey`, `autostart`) localize error/status messages.
pub fn set_active_lang(lang: Lang) {
    let raw = match lang {
        Lang::En => ACTIVE_EN,
        Lang::ZhCn => ACTIVE_ZH_CN,
    };
    ACTIVE_LANG.store(raw, Ordering::Relaxed);
}

/// Get the active desktop application language, falling back to OS detection.
pub fn current_lang() -> Lang {
    match ACTIVE_LANG.load(Ordering::Relaxed) {
        ACTIVE_EN => Lang::En,
        ACTIVE_ZH_CN => Lang::ZhCn,
        _ => detect_system_lang(),
    }
}

#[inline]
pub fn tr(lang: Lang, en: &'static str, zh: &'static str) -> &'static str {
    lang.pick(en, zh)
}
