# AirSwitch

**English** | [简体中文](./README.zh-CN.md)

AirSwitch is a lightweight Windows companion and switcher for AirPods used across a PC and an iPhone. It connects or releases the Bluetooth link on the PC side while preserving pairing, and exposes a LAN HTTP API for iPhone Shortcuts to hand audio back to your phone.

The current release focuses on AirPods 3, AirPods 4, and AirPods 4 (ANC).

## Interface & Interaction

<table>
  <tr>
    <td align="center" width="52%">
      <img src="./docs/preview-dashboard.png" alt="AirSwitch Dashboard" width="340" /><br/>
      <sub>Device status, battery levels, and noise control</sub>
    </td>
    <td align="center" width="48%">
      <img src="./docs/preview-popup.png" alt="AirSwitch Proximity Popup" width="300" /><br/>
      <sub>Proximity popup final frame</sub>
      <br/><br/>
      <img src="./docs/preview-icons.png" alt="AirSwitch Icons" width="300" /><br/>
      <sub>App icon and system tray icons</sub>
    </td>
  </tr>
</table>

The UI is rendered with Windows WebView2; screenshots use synthetic device data. Glass layering and readability follow [Apple's Materials guidelines](https://developer.apple.com/design/human-interface-guidelines/materials), and the proximity popup pacing follows the [AirPods pairing flow on iPhone](https://support.apple.com/en-us/104989). The earbuds and charging case graphics are original 3D renders created for this project.

All models currently share the same 3D animation asset. Model name, capabilities, battery levels, in-ear detection, charging, and lid state update from live BLE data, while the animation geometry uses an AirPods 4-style scene.

## Internationalization (i18n)

AirSwitch supports **English (`en`)** and **Simplified Chinese (`zh-CN`)** across the dashboard, proximity popup, system tray menu, notifications, and HTTP API messages.

- Default language mode is **System**, which automatically matches your Windows UI language (Chinese -> Simplified Chinese; others -> English).
- Switch anytime under **Settings → General → Language** (`System` / `English` / `简体中文`).

## Quick Start

A prebuilt Windows x86_64 release package is generated at:

~~~text
target/verified/AirSwitch-Windows-x86_64.zip
~~~

Extract the archive and run `airswitch.exe`. Keep `airswitch.exe` in the same directory as `WebView2Loader.dll` (when built with the GNU toolchain).

You can also run the unpacked binary directly:

~~~text
target/verified/release/airswitch.exe
~~~

Requirements: Windows 10 or Windows 11 with WebView2 Runtime installed. AirSwitch never enables launch-at-startup or modifies Windows Firewall automatically.

Common flags:

~~~powershell
.\airswitch.exe
.\airswitch.exe --minimized
.\airswitch.exe --check-runtime
~~~

`--minimized` starts hidden in the system tray. `--check-runtime` only verifies that WebView2 can be loaded without reading configuration, registering hotkeys, or touching Bluetooth.

## First-Time Setup

1. Pair your AirPods in Windows Bluetooth Settings. The **Open Bluetooth Settings** button on the Device tab opens it directly.
2. Return to AirSwitch and click refresh. If you have multiple pairs, pick a target device in **Settings**.
3. Click **Connect to PC**. By default, AirSwitch attempts to switch the Windows default playback output to your AirPods.
4. Click **Disconnect** to release the PC-side link. Bluetooth pairing is preserved so your iPhone can reclaim the AirPods cleanly.
5. If Windows is slow to update the connection state, click **Force Disconnect** to retry releasing the link.

## Dashboard & Proximity Popup

The dashboard displays connection state, left/right/case battery levels, RSSI, noise control state, iPhone Shortcuts configuration, and app settings.

The proximity popup supports:

- Case rotation, lid opening, and dual-earbud lift-out reveal animation
- Per-component battery level and status for Left, Right, and Case
- Pausing the auto-hide countdown on hover or keyboard focus
- Dismissing with `Esc`
- Skipping directly to the final frame when reduced motion is enabled
- Avoiding entrance animation replays on routine battery updates

Default shortcuts and entry points:

| Action | Shortcut / Entry Point |
| --- | --- |
| Connect or disconnect PC | `Ctrl + Alt + A` |
| Release PC-side link | `Ctrl + Alt + S` |
| Open dashboard | Left-click tray icon |
| Preview proximity popup | Device tab, Settings, or tray menu |
| View logs | Settings → Diagnostics & Logs |

Toggles, dropdowns, language, and appearance apply immediately. Text and number inputs stage as a draft until you click **Save**; **Cancel** reverts to the last saved values.

## iPhone Shortcuts

Connect your iPhone and PC to the same trusted LAN.

1. Open the **Shortcuts** tab in AirSwitch.
2. Enable the LAN API server and choose a PC IPv4 address reachable from your iPhone.
3. Click **Test** to verify the local server and token authentication.
4. Copy the **Switch to iPhone** URL into an iPhone Shortcut.
5. Add **Get Contents of URL** targeting that URL.
6. Add **Set Playback Destination** and choose your AirPods.

When using Bearer header mode, add an `Authorization` header with the value `Bearer <token>`. The token is masked by default while copy buttons always copy the full value. After resetting the token, update your existing Shortcuts.

The default port is `17321`. AirSwitch never changes Windows Firewall automatically. If your phone times out, copy the matching PowerShell command from the Shortcuts tab and run it manually as Administrator if desired.

### HTTP API

| Method & Path | Description |
| --- | --- |
| `GET /api/status` | Query connection, model, battery, in-ear, charging, lid, and noise control state |
| `GET` or `POST /api/connect` | Connect to PC and optionally switch default audio output |
| `GET` or `POST /api/release` | Release PC-side link while keeping Bluetooth pairing |
| `POST /api/mode` | Switch mode to `anc`, `transparency`, `adaptive`, or `off` |

Authentication supports either the `Authorization: Bearer <token>` header or the `?token=<token>` query parameter.

## Devices, Battery & Noise Control

- BLE battery levels are reported in 10% increments
- `—` means the device did not report a battery level
- `0%` means the device explicitly reported 0%
- Automatic filtering combines Windows PnP model ID, RSSI, and lid-open cooldown to ignore nearby broadcasts
- AirPods 3 and standard AirPods 4 do not support ANC
- AirPods 4 (ANC) also requires the host Bluetooth stack to allow AAP L2CAP connections

The native Windows Bluetooth stack may block user-mode AAP L2CAP channels. When that happens, the UI honestly reports **Windows limited**, the API returns a clear error, and AirSwitch never fakes a successful mode switch.

## Build from Source

### Prerequisites

- Windows 10 or Windows 11
- WebView2 Runtime
- Rust stable toolchain
- `rustfmt` and `clippy`

Standard builds do not require Python, Node.js, or external image services.

~~~powershell
cargo run --locked
cargo build --release --locked
~~~

Release builds output `airswitch.exe`. GNU toolchain builds also require `WebView2Loader.dll` in the same directory.

Build a distributable archive and run the extracted runtime check:

~~~powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package.ps1
~~~

## Automated Verification

Run the full verification suite:

~~~powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify.ps1
~~~

Checks include:

- `cargo fmt` and `cargo clippy -D warnings`
- Rust unit & integration tests (BLE parsing, AAP codec, config, debouncer, HTTP API, i18n, IPC guards)
- Real WebView2 page, interaction, and multi-size layout checks (in both `en` and `zh-CN`)
- 64-frame animation sheet bounds and transparency checks
- Repeated and mixed BLE broadcast performance benchmarks
- IPC action types, window permissions, and preference bounds
- `git diff --check`

In current Release benchmarks, downstream submissions drop from 100,000 to 1 for repeated broadcasts and from 100,000 to 500 for mixed broadcasts. These figures measure the simulated BLE-to-UI pipeline, not end-to-end Bluetooth or iPhone handoff latency.

See [docs/engineering-checklist.md](./docs/engineering-checklist.md) for invariants and benchmark methodology. Items requiring physical AirPods, an iPhone, or specific drivers are tracked in [IMPOSSIBLE.md](./IMPOSSIBLE.md).

## Project Structure

~~~text
src/i18n.rs                 Language detection and en / zh-CN translation helpers
src/service.rs              Device state, BLE filtering, connect & release
src/ui/app.rs               tao, wry, tray, and window event loop
src/ui/mod.rs               Embedded pages, IPC actions, and Preferences validation
ui/dashboard.html           Dashboard, Shortcuts, and Settings views
ui/popup.html               Proximity popup
ui/shared.css               Shared glass styling and control styles
ui/shared.js                Shared theme, i18n, battery, and switch logic
assets/motion.webp          64-frame popup animation sheet
assets/devices.webp         Static image for dashboard and reduced motion
scripts/verify.ps1          Pre-commit verification script
scripts/benchmark.ps1       Performance benchmarks
scripts/package.ps1         Release packaging and runtime smoke test
IMPOSSIBLE.md               Hardware-only acceptance checklist
~~~

## License

Licensed under the [MIT Non-Commercial License](./LICENSE) for personal and non-commercial use only. Commercial use or resale is prohibited without written permission from the copyright holder.
