use anyhow::Result;
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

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
    pub tray: TrayIcon,
    pub status_item: MenuItem,
    pub autostart_item: CheckMenuItem,
    pub mode_off_item: MenuItem,
    pub mode_anc_item: MenuItem,
    pub mode_trans_item: MenuItem,
    pub mode_adaptive_item: MenuItem,
}

impl TrayController {
    pub fn build(snapshot: &DeviceStatusSnapshot, autostart_enabled: bool) -> Result<Self> {
        let menu = Menu::new();

        let status_item = MenuItem::with_id("status_header", format_header(snapshot), false, None);
        let connect_item = MenuItem::with_id(MENU_ID_CONNECT, "连接 AirPods 到电脑", true, None);
        let release_item =
            MenuItem::with_id(MENU_ID_RELEASE, "极速释放给 iPhone（不断配对）", true, None);

        let mode_submenu = Submenu::new("降噪与通透模式", true);
        let mode_off_item = MenuItem::with_id(MENU_ID_MODE_OFF, "关闭", true, None);
        let mode_anc_item = MenuItem::with_id(MENU_ID_MODE_ANC, "主动降噪 (ANC)", true, None);
        let mode_trans_item = MenuItem::with_id(MENU_ID_MODE_TRANSPARENCY, "通透模式", true, None);
        let mode_adaptive_item =
            MenuItem::with_id(MENU_ID_MODE_ADAPTIVE, "自适应音频", true, None);
        mode_submenu.append_items(&[
            &mode_off_item,
            &mode_anc_item,
            &mode_trans_item,
            &mode_adaptive_item,
        ])?;

        let open_item = MenuItem::with_id(MENU_ID_OPEN_DASHBOARD, "打开主面板与设置", true, None);
        let preview_item = MenuItem::with_id(MENU_ID_PREVIEW_POPUP, "预览靠近弹窗", true, None);
        let autostart_item =
            CheckMenuItem::with_id(MENU_ID_AUTOSTART, "开机自启", true, autostart_enabled, None);
        let quit_item = MenuItem::with_id(MENU_ID_QUIT, "退出 AirSwitch", true, None);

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

        let icon = render_tray_icon(snapshot.connected, min_pod_battery(snapshot));
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format_tooltip(snapshot))
            .with_icon(icon)
            .build()?;

        let ctrl = Self {
            tray,
            status_item,
            autostart_item,
            mode_off_item,
            mode_anc_item,
            mode_trans_item,
            mode_adaptive_item,
        };
        ctrl.refresh(snapshot, autostart_enabled);
        Ok(ctrl)
    }

    pub fn refresh(&self, snapshot: &DeviceStatusSnapshot, autostart_enabled: bool) {
        self.status_item.set_text(format_header(snapshot));
        self.autostart_item.set_checked(autostart_enabled);

        let supports_anc = snapshot
            .capabilities
            .map(|c| c.supports_anc)
            .unwrap_or(true);
        let supports_adaptive = snapshot
            .capabilities
            .map(|c| c.supports_adaptive)
            .unwrap_or(true);

        self.mode_off_item.set_enabled(supports_anc);
        self.mode_anc_item.set_enabled(supports_anc);
        self.mode_trans_item.set_enabled(supports_anc);
        self.mode_adaptive_item.set_enabled(supports_adaptive);

        let mark = |m: ListeningMode, label: &str| {
            if snapshot.listening_mode == m {
                format!("● {}", label)
            } else {
                label.to_string()
            }
        };
        self.mode_off_item.set_text(mark(ListeningMode::Off, "关闭"));
        self.mode_anc_item
            .set_text(mark(ListeningMode::Anc, "主动降噪 (ANC)"));
        self.mode_trans_item
            .set_text(mark(ListeningMode::Transparency, "通透模式"));
        self.mode_adaptive_item
            .set_text(mark(ListeningMode::Adaptive, "自适应音频"));

        let _ = self.tray.set_tooltip(Some(format_tooltip(snapshot)));
        let _ = self
            .tray
            .set_icon(Some(render_tray_icon(snapshot.connected, min_pod_battery(snapshot))));
    }
}

fn format_header(snap: &DeviceStatusSnapshot) -> String {
    let conn = if snap.connected { "已连接" } else { "未连接" };
    let name = if snap.model.is_some() {
        &snap.model_display_name
    } else {
        &snap.device_name
    };
    format!("{} · {}", name, conn)
}

fn format_tooltip(snap: &DeviceStatusSnapshot) -> String {
    let conn = if snap.connected { "已连接" } else { "已断开/待机" };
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
    format!(
        "AirSwitch ({})\n{}\n左: {}  右: {}  盒: {}",
        conn, snap.model_display_name, l, r, c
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

/// Render an Apple SF-Symbol-style Windows system tray icon (64x64 supersampled RGBA)
/// adapting to Light/Dark taskbar and reflecting connection status & battery level.
pub fn render_tray_icon(connected: bool, battery_pct: Option<u8>) -> Icon {
    const SIZE: u32 = 64;
    let light_taskbar = crate::ui::icons::is_windows_taskbar_light();
    let rgba = crate::ui::icons::render_tray_icon_rgba(SIZE, connected, battery_pct, light_taskbar);
    Icon::from_rgba(rgba, SIZE, SIZE).expect("valid 64x64 RGBA tray icon")
}
