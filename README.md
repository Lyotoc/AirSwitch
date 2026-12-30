# AirSwitch (Windows + iPhone)

[![License: MIT-NC](https://img.shields.io/badge/License-MIT--NC-blue.svg)](./LICENSE)
[![Platform: Windows 10/11](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6.svg)](#环境要求)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg)](#构建运行与单元测试)

一款面向 **Windows 10/11 电脑 + iPhone**、重点适配 **AirPods 3 / AirPods 4 / AirPods 4 (主动降噪版)** 的苹果风格无缝音频切换桌面软件。

> **技术选型**：使用 **Rust** 原生构建（官方 Microsoft `windows` WinRT / Win32 / CoreAudio 绑定 + 系统内置 Edge WebView2 `tao`/`wry` 界面 + `tray-icon` 动态托盘 + `axum` 局域网 HTTP 服务），不依赖 .NET Runtime 或闭源付费驱动。

---

## 界面预览

<table>
  <tr>
    <td align="center" width="52%">
      <img src="./docs/preview-dashboard.png" alt="主控制面板预览" width="340" /><br/>
      <sub>苹果风格主控制面板（连接状态、环形电量、噪声控制）</sub>
    </td>
    <td align="center" width="48%">
      <img src="./docs/preview-popup.png" alt="靠近开盖弹窗预览" width="300" /><br/>
      <sub>靠近 / 开盖透明悬浮弹窗（含耳机仓开盖与双耳探出动效）</sub>
      <br/><br/>
      <img src="./docs/preview-icons.png" alt="应用图标与托盘图标预览" width="300" /><br/>
      <sub>macOS 风格应用图标 &amp; 深浅色任务栏自适应托盘图标</sub>
    </td>
  </tr>
</table>

> 以上预览图均由模拟数据渲染，不包含任何真实设备 MAC、IP 或个人隐私信息。

---

## 核心功能

1. **苹果风格托盘常驻 & 全局快捷键一键切换**
   - **自适应 SF-Symbol 托盘图标**：根据 Windows 任务栏深浅色自动切换纯白 / 石墨黑 AirPods 轮廓剪影；已连接时右下角显示精致圆点（电量正常为苹果绿、≤30% 琥珀黄、≤15% 珊瑚红），悬停查看左/右/盒电量摘要。
   - **全局快捷键**（可在偏好设置中自定义并即时生效）：
     - `Ctrl + Alt + A`：智能切换连接 / 释放
     - `Ctrl + Alt + S`：极速释放电脑蓝牙链路，切回 iPhone
   - **不断配对的极速释放**：优先通过 `IOCTL_BTH_DISCONNECT_DEVICE` 断开 ACL 链路，必要时回退至 `BluetoothSetServiceState` 停用 A2DP/HFP 服务，**绝不删除蓝牙配对**；重连时自动恢复音频服务并调用 CoreAudio `IPolicyConfig` 将 AirPods（优先 A2DP 立体声）设为 Windows 默认输出。

2. **iPhone 快捷指令局域网秒切（内置 HTTP API）**
   - 内置轻量局域网 HTTP 服务（默认端口 `17321`，支持开关与端口自定义）。
   - 首次运行自动生成 32 位随机 URL 安全 Token（支持一键重置），兼容 `Authorization: Bearer <token>` 与查询参数 `?token=<token>`。
   - 接口清单：
     - `GET /api/status`：返回连接状态、硬件识别型号、能力标志、左/右/盒电量、充电/入耳/开盖状态、当前降噪模式、AAP 通道状态、版本号。
     - `POST /api/release`（兼容 `GET /api/release`）：极速释放电脑端 AirPods，返回操作结果与耗时（ms）。
     - `POST /api/connect`（兼容 `GET /api/connect`）：触发电脑端连接 AirPods 并设为默认输出。
     - `POST /api/mode`：Body 为 `{"mode":"anc|transparency|adaptive|off"}`，切换聆听模式（不支持或系统受限时诚实返回明确错误码与说明）。

3. **精准型号识别、防串台过滤 & 开盖动效弹窗**
   - **Windows PnP 权威型号识别**：直接读取系统蓝牙设备树 `VID&0001004C_PID&XXXX`（如 `0x201B` → AirPods 4 主动降噪版、`0x2019` → AirPods 4 标准版、`0x2013` → AirPods 3），启动即准确识别型号。
   - **多人环境防串台**：在自动模式下按已配对硬件型号与近距离 RSSI 过滤 BLE 广播（Apple `0x004C / 0x07`），避免办公环境下旁人耳机广播覆盖你的电量或触发误弹窗；亦支持在偏好设置中手动锁定型号。
   - **仿 iOS 开盖悬浮弹窗**：检测到开盖时自动在屏幕右下角弹出无边框透明大圆角卡片，每次展示完整播放**耳机仓翻盖 + 双耳探出**动效，支持防抖冷却、RSSI 阈值、悬停暂停倒计时与手动预览。

4. **AAP 降噪协议封装与诚实降级**
   - 封装 **Apple Accessory Protocol (AAP, L2CAP PSM `0x1001`)** 握手与聆听模式编解码及 `AapTransport` 抽象边界。
   - 自动区分 **AirPods 3 / AirPods 4 标准版**（无降噪硬件）与 **AirPods 4 (主动降噪版)** 等机型；当本机未安装内核级 AAP 驱动导致 Windows 原生蓝牙栈拒绝用户态 L2CAP（`WSA 10050`）时，界面与接口会如实提示，绝不伪造切换成功。

5. **配置持久化与开机自启**
   - 配置自动保存于 `%APPDATA%\AirSwitch\config.json`，支持热更新生效。
   - 开机自启默认**关闭**，仅在用户主动开启时写入当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（带 `--minimized` 参数静默常驻托盘）。

---

## 目录结构

```text
airswitch/
├── Cargo.toml                  # Rust 工程配置（MIT-NC 协议）
├── LICENSE                     # MIT-NC 非商用许可证
├── build.rs                    # 嵌入 Windows 多分辨率应用图标 & 复制 WebView2Loader.dll
├── README.md                   # 项目说明与 iPhone 快捷指令配置指南
├── assets/
│   ├── app-icon.ico            # 多分辨率 Windows 应用图标（16–256px）
│   ├── app-icon.svg            # 应用图标矢量源文件
│   └── app.rc                  # Windows 资源脚本
├── docs/                       # 预览图（纯模拟数据渲染，无隐私信息）
├── examples/
│   └── gen_icons.rs            # 重新生成多分辨率 .ico 图标的工具示例
├── ui/
│   ├── dashboard.html          # 苹果风格主控制面板与偏好设置界面
│   └── popup.html              # 透明悬浮靠近弹窗（含耳机仓开盖动效）
├── src/
│   ├── main.rs                 # Windows 桌面程序入口
│   ├── lib.rs                  # 库导出（供单元测试与集成测试调用）
│   ├── model.rs                # 型号定义、PnP PID 映射、能力矩阵与状态快照
│   ├── config.rs               # config.json 持久化、随机 Token、局域网 IP、防火墙参考命令
│   ├── popup_debounce.rs       # 靠近开盖弹窗防抖、冷却与 RSSI 过滤状态机
│   ├── hotkey.rs               # 全局快捷键解析与 Win32 RegisterHotKey 管理器
│   ├── autostart.rs            # HKCU Run 开机自启读写（仅用户手动触发）
│   ├── http_api.rs             # Axum 局域网 HTTP 服务与 Token 鉴权中间件
│   ├── service.rs              # 核心业务编排（蓝牙/BLE 防串台/AAP/热更新/日志）
│   ├── ble/
│   │   ├── parser.rs           # Apple 0x004C / 0x07 BLE 广播解析与翻转位处理
│   │   └── watcher.rs          # WinRT BluetoothLEAdvertisementWatcher 适配器
│   ├── aap/
│   │   ├── codec.rs            # AAP L2CAP PSM 0x1001 握手与降噪/通透帧编解码
│   │   └── transport.rs        # AapTransport 抽象边界 + Windows AAP 通道探测适配器
│   ├── bluetooth/
│   │   ├── controller.rs       # BluetoothController 抽象边界 + Mock 实现
│   │   ├── windows_bt.rs       # Windows 经典蓝牙枚举、PnP 型号查询、不断配对极速释放与重连
│   │   └── audio.rs            # Windows CoreAudio 默认输出查询与 IPolicyConfig 切换
│   └── ui/
│       ├── icons.rs            # 4×4 超采样 SDF 应用图标与自适应托盘图标渲染器
│       ├── tray.rs             # 系统托盘图标与右键菜单管理
│       └── app.rs              # tao + wry 双窗口（主面板 + 透明弹窗）与 IPC 桥接
└── tests/
    └── core_tests.rs           # BLE / PnP / 防串台 / AAP / HTTP API / 配置 / 防抖 / 热键测试
```

---

## 构建、运行与单元测试

### 环境要求
- Windows 10 (1903+) 或 Windows 11（内置 Edge WebView2）
- Rust 工具链（`cargo` / `rustc`）

### 常用命令

```powershell
# 1. 运行全部单元测试与 HTTP API 集成测试（无需真实蓝牙硬件）
cargo test

# 2. 开发模式运行
cargo run

# 3. 编译 Release 可执行程序（自动嵌入应用图标；GNU 工具链会自动复制 WebView2Loader.dll 到同目录）
cargo build --release

# 4. 启动编译产物（可选 --minimized 静默启动到托盘）
#    如需拷贝到其他文件夹运行，请将 target\release\airswitch.exe 与同目录 WebView2Loader.dll 一起复制
.\target\release\airswitch.exe
.\target\release\airswitch.exe --minimized
```

---

## 托盘与全局快捷键说明

| 操作 | 默认快捷键 / 入口 | 说明 |
|------|------------------|------|
| 切换连接 / 释放 | `Ctrl + Alt + A` | 未连接时连接电脑并设为默认输出；已连接时极速释放给 iPhone |
| 极速释放切回手机 | `Ctrl + Alt + S` | 立即断开电脑端蓝牙音频/ACL 链路，保留配对 |
| 打开主面板与设置 | 左键单击托盘图标 / 右键菜单 | 查看电量、复制快捷指令链接、修改热键与弹窗参数 |
| 预览靠近弹窗 | 主面板按钮 / 托盘右键菜单 | 预览仿 Apple 开盖动效弹窗 |

---

## iPhone 快捷指令（Shortcuts）配置步骤

在电脑端打开 **AirSwitch → 快捷指令**，确保已启用局域网接口，选择与 iPhone 同一 Wi-Fi 网段的电脑局域网 IP（例如 `192.168.1.100`），一键复制「切回手机」调用地址。

### 1. 创建「AirPods 切回手机」快捷指令
打开 iPhone 自带 **快捷指令（Shortcuts）**，新建快捷指令，按顺序添加 **3 个动作**：

1. **获取 URL 内容（Get Contents of URL）**
   - URL：粘贴电脑端复制的 `http://<电脑IP>:17321/api/release?token=<你的Token>`
   - 方法：`POST`（或 `GET`，接口均已兼容）
   - （可选更安全写法：URL 不带 `?token=`，在头部添加 `Authorization`，值为 `Bearer <你的Token>`）
2. **等待（Wait）**
   - 等待 `0.4~1` 秒（若 iOS 仅允许整数秒，可直接进入下一步；HTTP 往返与 Windows 释链通常在 `150~350ms` 完成，若偶发未抢到再加 `等待 1 秒`）。
3. **设定播放目的地（Set Playback Destination）**
   - 选择你的 **AirPods**。

### 2. 推荐触发方式
- **操作按钮（iPhone 15 Pro / 16 系列）**：设置 → 操作按钮 → 快捷指令 → 选择「AirPods 切回手机」。
- **轻点背面**：设置 → 辅助功能 → 触控 → 轻点背面 → 选择「AirPods 切回手机」。
- **桌面 / 控制中心 / 锁屏小组件**：一键点击秒切。
- **App 自动化**：快捷指令 → 自动化 → 「App」→ 勾选常用影音/社交 App → 选择「立即运行」→ 运行「AirPods 切回手机」。

---

## 局域网访问与 Windows 防火墙放行

> **安全说明**：本程序**不会**静默修改你的 Windows 防火墙配置。若同局域网下的 iPhone 访问超时，请按需以**管理员身份**打开 PowerShell 执行以下命令（端口号请与设置中保持一致，默认 `17321`）：

```powershell
# 放行专用网络（家庭/办公 Wi-Fi）TCP 17321 入站
New-NetFirewallRule -DisplayName "AirSwitch LAN API" -Direction Inbound -Protocol TCP -LocalPort 17321 -Profile Private -Action Allow

# 如需撤销规则：
Remove-NetFirewallRule -DisplayName "AirSwitch LAN API"
```

---

## 已知限制与说明

1. **AirPods 3 / AirPods 4 / AirPods 4 ANC 差异**
   - **AirPods 3 (`0x1320` / PnP `0x2013`)** 与 **AirPods 4 标准版 (`0x1920` / PnP `0x2019`)** 硬件不支持主动降噪/通透/自适应模式，软件会自动降级隐藏，`/api/mode` 返回 `422 MODEL_UNSUPPORTED`。
   - **AirPods 4 (主动降噪版) (`0x1B20` / PnP `0x201B`)** 支持 Off / ANC / Transparency / Adaptive。
2. **Windows 上 AAP 降噪控制（L2CAP PSM `0x1001`）的平台限制**
   - Windows 10/11 原生用户态蓝牙栈（`BthPort`）不开放经典蓝牙 L2CAP 直连（`connect()` 到 `PSM 0x1001` 会返回 `WSA 10050 / WSAENETDOWN`）。
   - 本程序已完整封装 AAP 编解码与探测边界，在未安装内核级 AAP 驱动（如 MagicAAP）的常规 Windows 环境下会如实提示「Windows L2CAP 受限」并返回 `501 WINDOWS_L2CAP_UNAVAILABLE`，建议直接长按耳机柄切换降噪模式；电量、靠近弹窗与 Windows/iPhone 无缝切设备功能完全不受影响。
3. **BLE 电量刷新说明**
   - Apple BLE 广播电量以 10% 步进上报（`0x0`–`0xA` 对应 `0%`–`100%`，`0x0F` 表示未上报/离线）。双耳佩戴且盒盖关闭时，充电盒电量不广播属 Apple 固件正常行为。

---

## License

本项目基于 [MIT Non-Commercial License (MIT-NC)](./LICENSE) 开源，仅限个人及非商业用途，未经版权人书面许可不得用于商业用途或售卖。
