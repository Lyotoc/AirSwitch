use anyhow::Result;
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::i18n::Lang;
use crate::model::{DeviceStatusSnapshot, ListeningMode};

pub const MENU_ID_CONNECT: &str = "connect";
pub const MENU_ID_RELEASE: &str = "release";
pub const MENU_ID_MODE_OFF: &str = "mode_off";
pub const MENU_ID_MODE_ANC: &str = "mode_anc";
pub const MENU_ID_MODE_TRANSPARENCY: &str = "mode_transparency";
pub const MENU_ID_MODE_ADAPTIVE: &str = "mode_adaptive";
pub const MENU_ID_OPEN_DASHBOARD: &str = "open_dashboard";
pub const MENU_ID_PREVIEW_POPUP: &str = "preview_popup";
pub const MENU_ID_AUTOSTART: &str = "toggle_autostart";
pub const MENU_ID_QUIT: &str = "quit";

pub struct TrayController {
    icon_state: IconState,
    pub tray: TrayIcon,
    pub status_item: MenuItem,
    pub connect_item: MenuItem,
    pub release_item: MenuItem,
    pub mode_submenu: Submenu,
    pub mode_off_item: MenuItem,
    pub mode_anc_item: MenuItem,
    pub mode_trans_item: MenuItem,
    pub mode_adaptive_item: MenuItem,
    pub open_item: MenuItem,
    pub preview_item: MenuItem,
    pub autostart_item: CheckMenuItem,
    pub quit_item: MenuItem,
}

impl TrayController {
    pub fn build(
        snapshot: &DeviceStatusSnapshot,
        autostart_enabled: bool,
        lang: Lang,
    ) -> Result<Self> {
        let menu = Menu::new();

        let status_item =
            MenuItem::with_id("status_header", format_header(snapshot, lang), false, None);
        let connect_item = MenuItem::with_id(
            MENU_ID_CONNECT,
            lang.pick("Connect AirPods to PC", "连接 AirPods 到电脑"),
            true,
            None,
        );
        let release_item = MenuItem::with_id(
            MENU_ID_RELEASE,
            lang.pick(
                "Release to iPhone (keep pairing)",
                "极速释放给 iPhone（不断配对）",
            ),
            true,
            None,
        );

        let mode_submenu = Submenu::new(lang.pick("Noise Control", "降噪与通透模式"), true);
        let mode_off_item =
            MenuItem::with_id(MENU_ID_MODE_OFF, lang.pick("Off", "关闭"), true, None);
        let mode_anc_item = MenuItem::with_id(
            MENU_ID_MODE_ANC,
            lang.pick("Noise Cancellation (ANC)", "主动降噪 (ANC)"),
            true,
            None,
        );
        let mode_trans_item = MenuItem::with_id(
            MENU_ID_MODE_TRANSPARENCY,
            lang.pick("Transparency", "通透模式"),
            true,
            None,
        );
        let mode_adaptive_item = MenuItem::with_id(
            MENU_ID_MODE_ADAPTIVE,
            lang.pick("Adaptive Audio", "自适应音频"),
            true,
            None,
        );
        mode_submenu.append_items(&[
            &mode_off_item,
            &mode_anc_item,
            &mode_trans_item,
            &mode_adaptive_item,
        ])?;

        let open_item = MenuItem::with_id(
            MENU_ID_OPEN_DASHBOARD,
            lang.pick("Open Dashboard & Settings", "打开主面板与设置"),
            true,
            None,
        );
        let preview_item = MenuItem::with_id(
            MENU_ID_PREVIEW_POPUP,
            lang.pick("Preview Popup", "预览靠近弹窗"),
            true,
            None,
        );
        let autostart_item = CheckMenuItem::with_id(
            MENU_ID_AUTOSTART,
            lang.pick("Launch at Startup", "开机自启"),
            true,
            autostart_enabled,
            None,
        );
        let quit_item = MenuItem::with_id(
            MENU_ID_QUIT,
            lang.pick("Quit AirSwitch", "退出 AirSwitch"),
            true,
            None,
        );

        menu.append_items(&[
            &status_item,
            &PredefinedMenuItem::separator(),
            &connect_item,
            &release_item,
            &PredefinedMenuItem::separator(),
            &mode_submenu,
            &PredefinedMenuItem::separator(),
            &open_item,
            &preview_item,
            &autostart_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])?;

        let icon_state = IconState::current(snapshot);
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format_tooltip(snapshot, lang))
            .with_icon(icon_state.render())
            .build()?;

        let mut ctrl = Self {
            icon_state,
            tray,
            status_item,
            connect_item,
            release_item,
            mode_submenu,
            mode_off_item,
            mode_anc_item,
            mode_trans_item,
            mode_adaptive_item,
            open_item,
            preview_item,
            autostart_item,
            quit_item,
        };
        ctrl.refresh(snapshot, autostart_enabled, lang);
        Ok(ctrl)
    }

    pub fn refresh(
        &mut self,
        snapshot: &DeviceStatusSnapshot,
        autostart_enabled: bool,
        lang: Lang,
    ) {
        self.status_item.set_text(format_header(snapshot, lang));
        self.connect_item
            .set_text(lang.pick("Connect AirPods to PC", "连接 AirPods 到电脑"));
        self.release_item.set_text(lang.pick(
            "Release to iPhone (keep pairing)",
            "极速释放给 iPhone（不断配对）",
        ));
        self.mode_submenu
            .set_text(lang.pick("Noise Control", "降噪与通透模式"));
        self.open_item
            .set_text(lang.pick("Open Dashboard & Settings", "打开主面板与设置"));
        self.preview_item
            .set_text(lang.pick("Preview Popup", "预览靠近弹窗"));
        self.autostart_item
            .set_text(lang.pick("Launch at Startup", "开机自启"));
        self.quit_item
            .set_text(lang.pick("Quit AirSwitch", "退出 AirSwitch"));
        self.autostart_item.set_checked(autostart_enabled);

        let supports_anc = snapshot
            .capabilities
            .map(|c| c.supports_anc)
            .unwrap_or(true);
        let supports_adaptive = snapshot
            .capabilities
            .map(|c| c.supports_adaptive)
            .unwrap_or(true);

        let available = snapshot.connected && snapshot.aap.can_control_on_host;
        self.mode_off_item.set_enabled(available && supports_anc);
        self.mode_anc_item.set_enabled(available && supports_anc);
        self.mode_trans_item.set_enabled(
            available
                && snapshot
                    .capabilities
                    .is_none_or(|c| c.supports_transparency),
        );
        self.mode_adaptive_item
            .set_enabled(available && supports_adaptive);

        let mark = |m: ListeningMode, label: &str| {
            if available && snapshot.listening_mode == m {
                format!("● {}", label)
            } else {
                label.to_string()
            }
        };
        self.mode_off_item
            .set_text(mark(ListeningMode::Off, lang.pick("Off", "关闭")));
        self.mode_anc_item.set_text(mark(
            ListeningMode::Anc,
            lang.pick("Noise Cancellation (ANC)", "主动降噪 (ANC)"),
        ));
        self.mode_trans_item.set_text(mark(
            ListeningMode::Transparency,
            lang.pick("Transparency", "通透模式"),
        ));
        self.mode_adaptive_item.set_text(mark(
            ListeningMode::Adaptive,
            lang.pick("Adaptive Audio", "自适应音频"),
        ));

        let _ = self.tray.set_tooltip(Some(format_tooltip(snapshot, lang)));
        let next = IconState::current(snapshot);
        if self.icon_state != next && self.tray.set_icon(Some(next.render())).is_ok() {
            self.icon_state = next;
        }
    }
}

fn format_header(snap: &DeviceStatusSnapshot, lang: Lang) -> String {
    let conn = if snap.connected {
        lang.pick("Connected", "已连接")
    } else {
        lang.pick("Disconnected", "未连接")
    };
    let name = if snap.model.is_some() {
        &snap.model_display_name
    } else {
        &snap.device_name
    };
    format!("{} · {}", name, conn)
}

fn format_tooltip(snap: &DeviceStatusSnapshot, lang: Lang) -> String {
    let conn = if snap.connected {
        lang.pick("Connected", "已连接")
    } else {
        lang.pick("Disconnected / Standby", "已断开/待机")
    };
    let fmt_bat = |lvl: Option<u8>, chg: bool| -> String {
        match lvl {
            Some(v) if chg => format!("{}%⚡", v),
            Some(v) => format!("{}%", v),
            None => "--".to_string(),
        }
    };
    let l = fmt_bat(snap.left.level, snap.left.charging);
    let r = fmt_bat(snap.right.level, snap.right.charging);
    let c = fmt_bat(snap.case.level, snap.case.charging);
    lang.pick(
        format!(
            "AirSwitch ({})\n{}\nL: {}  R: {}  Case: {}",
            conn, snap.model_display_name, l, r, c
        ),
        format!(
            "AirSwitch ({})\n{}\n左: {}  右: {}  盒: {}",
            conn, snap.model_display_name, l, r, c
        ),
    )
}

fn min_pod_battery(snap: &DeviceStatusSnapshot) -> Option<u8> {
    match (snap.left.level, snap.right.level) {
        (Some(l), Some(r)) => Some(l.min(r)),
        (Some(l), None) => Some(l),
        (None, Some(r)) => Some(r),
        (None, None) => snap.case.level,
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct IconState {
    connected: bool,
    battery: Option<u8>,
    light: bool,
}

impl IconState {
    fn current(snapshot: &DeviceStatusSnapshot) -> Self {
        Self {
            connected: snapshot.connected,
            battery: min_pod_battery(snapshot),
            light: crate::ui::icons::is_windows_taskbar_light(),
        }
    }

    fn render(self) -> Icon {
        const SIZE: u32 = 64;
        let rgba =
            crate::ui::icons::render_tray_icon_rgba(SIZE, self.connected, self.battery, self.light);
        Icon::from_rgba(rgba, SIZE, SIZE).expect("valid 64x64 RGBA tray icon")
    }
}

pub fn render_tray_icon(connected: bool, battery_pct: Option<u8>) -> Icon {
    IconState {
        connected,
        battery: battery_pct,
        light: crate::ui::icons::is_windows_taskbar_light(),
    }
    .render()
}
