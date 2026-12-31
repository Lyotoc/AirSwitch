# AirSwitch

[English](./README.md) | **简体中文**

AirSwitch 是一款运行在 Windows 上的 AirPods 切换工具，连接电脑与 iPhone 之间的使用场景。它可以连接或释放电脑侧蓝牙链路，保留蓝牙配对信息，并通过局域网接口配合 iPhone 快捷指令完成切回手机。

当前版本重点适配 AirPods 3、AirPods 4 和 AirPods 4 主动降噪版。

## 视觉与交互

<table>
  <tr>
    <td align="center" width="52%">
      <img src="./docs/preview-dashboard.png" alt="AirSwitch 主面板" width="340" /><br/>
      <sub>设备状态、电量和噪声控制</sub>
    </td>
    <td align="center" width="48%">
      <img src="./docs/preview-popup.png" alt="AirSwitch 靠近弹窗" width="300" /><br/>
      <sub>靠近弹窗最终画面</sub>
      <br/><br/>
      <img src="./docs/preview-icons.png" alt="AirSwitch 图标" width="300" /><br/>
      <sub>应用图标与托盘图标</sub>
    </td>
  </tr>
</table>

界面使用 Windows WebView2 渲染，预览图使用模拟设备数据生成。玻璃材质的层级和可读性参考 [Apple 材质设计指南](https://developer.apple.com/design/human-interface-guidelines/materials)。靠近弹窗的交互节奏参考 [AirPods 靠近 iPhone 的配对流程](https://support.apple.com/zh-cn/104989)。耳机和充电盒图像是项目原创三维渲染资源。

不同型号目前共用同一套立体动画。型号名称、能力、电量、佩戴、充电和开盖状态会按 BLE 数据更新，动画外形暂以 AirPods 4 风格场景为统一视觉。

## 多语言（I18N）

AirSwitch 内置 **English (`en`)** 与 **简体中文 (`zh-CN`)**，覆盖主面板、靠近弹窗、托盘菜单、提示通知和 HTTP API 消息。

- 默认模式为「跟随系统」，会自动匹配 Windows 界面语言（中文环境使用简体中文，其他语言使用英文）。
- 随时可在 **偏好设置 → 通用 → 语言** 中切换（`跟随系统` / `English` / `简体中文`）。

## 直接运行

仓库已生成 Windows x86_64 Release 包。

~~~text
target/verified/AirSwitch-Windows-x86_64.zip
~~~

解压后运行 `airswitch.exe`。使用 GNU 工具链构建时，`airswitch.exe` 必须和同目录的 `WebView2Loader.dll` 放在一起。

也可以直接运行以下文件。

~~~text
target/verified/release/airswitch.exe
~~~

运行条件是 Windows 10 或 Windows 11，并安装 WebView2 Runtime。程序不会自动启用开机自启，也不会自动修改 Windows 防火墙。

常用参数如下。

~~~powershell
.\airswitch.exe
.\airswitch.exe --minimized
.\airswitch.exe --check-runtime
~~~

`--minimized` 会启动后收起到托盘。`--check-runtime` 只检查 WebView2 是否可加载，不会读取配置、注册快捷键或连接蓝牙。

## 第一次使用

1. 在 Windows 蓝牙设置中配对 AirPods。设备页的「打开蓝牙设置」按钮可以直接进入系统设置。
2. 回到 AirSwitch，点击刷新。多副耳机可以在「偏好设置」中指定目标设备。
3. 点击「连接到此电脑」。默认会尝试将 AirPods 设为 Windows 默认播放输出。
4. 点击「断开此电脑」释放电脑侧链路。该操作保留蓝牙配对信息，方便 iPhone 重新接管。
5. 如果系统连接状态更新较慢，可以点击「强制断开」重试。

## 主面板和靠近弹窗

主面板包含设备连接状态、左右耳和充电盒电量、RSSI、噪声控制状态，以及快捷指令和偏好设置。

靠近弹窗支持以下行为。

- 盒体转正、盒盖打开、双耳升起并分列展示
- 左耳、右耳和充电盒分别显示电量与状态
- 鼠标悬停或键盘操作时暂停自动收起倒计时
- `Esc` 关闭弹窗
- 系统启用减少动态效果时直接显示最终画面
- 普通电量更新不会重新播放入场动画

默认快捷键如下。

| 操作 | 快捷键或入口 |
| --- | --- |
| 连接或断开电脑 | `Ctrl + Alt + A` |
| 释放电脑侧链路 | `Ctrl + Alt + S` |
| 打开主面板 | 左键点击托盘图标 |
| 预览靠近弹窗 | 设备页、偏好设置或托盘菜单 |
| 查看日志 | 偏好设置 → 诊断与日志 |

开关、下拉选择、语言和外观设置会立即保存。文本和数字输入会先形成草稿，点击「保存」后才写入配置。「取消」会恢复上一次保存的值。

## iPhone 快捷指令

让 iPhone 与电脑连接到同一个可信局域网。

1. 打开 AirSwitch 的「快捷指令」页。
2. 启用局域网接口，选择 iPhone 可以访问的电脑 IPv4 地址。
3. 点击「测试」，确认电脑端服务和 Token 正常。
4. 复制「切回手机」地址到 iPhone 快捷指令。
5. 添加「获取 URL 内容」，请求该地址。
6. 添加「设定播放目的地」，选择 AirPods。

如果使用 Bearer 头模式，在请求头中加入 `Authorization`，值为 `Bearer <Token>`。令牌默认隐藏，复制按钮仍会复制完整值。重置令牌后，需要同步更新已有快捷指令。

默认端口是 `17321`。应用不会自动修改防火墙。手机访问超时时，可以在快捷指令页复制与当前端口匹配的 PowerShell 命令，并以管理员身份按需执行。

### HTTP API

| 方法与路径 | 作用 |
| --- | --- |
| `GET /api/status` | 查询连接、型号、电量、佩戴、充电、开盖和噪声控制状态 |
| `GET` 或 `POST /api/connect` | 连接电脑，按配置决定是否切换默认音频输出 |
| `GET` 或 `POST /api/release` | 释放电脑侧链路并保留配对 |
| `POST /api/mode` | 切换 `anc`、`transparency`、`adaptive` 或 `off` |

鉴权支持 `Authorization: Bearer <token>` 请求头，也支持 URL 查询参数 `?token=<token>`。

## 设备、电量与噪声控制

- BLE 电量以 10% 为步进
- `—` 表示设备没有上报电量
- `0%` 表示设备明确上报没电
- 自动模式结合 Windows PnP 型号、信号强度和开盖冷却过滤附近广播
- AirPods 3 和 AirPods 4 标准版不支持降噪模式
- AirPods 4 主动降噪版还需要主机允许 AAP L2CAP 通道

Windows 原生蓝牙栈可能拒绝用户态 AAP L2CAP 连接。遇到这种情况，界面会显示「Windows 受限」，API 会返回明确错误，程序不会伪造模式切换成功。

## 从源码构建

### 环境要求

- Windows 10 或 Windows 11
- WebView2 Runtime
- Rust stable toolchain
- `rustfmt` 和 `clippy`

常规构建不需要 Python、Node.js 或外部图片服务。

~~~powershell
cargo run --locked
cargo build --release --locked
~~~

Release 构建会生成 `airswitch.exe`。GNU 工具链还需要同目录的 `WebView2Loader.dll`。

生成可分发压缩包并检查解压后的运行时。

~~~powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package.ps1
~~~

## 自动验收

运行完整硬检查。

~~~powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify.ps1
~~~

检查内容包含以下项目。

- `cargo fmt` 和 `cargo clippy -D warnings`
- Rust 单元与集成测试（BLE 解析、AAP 编解码、配置、防抖、HTTP API、I18N、IPC 校验等）
- 真实 WebView2 页面、交互和多尺寸布局（覆盖英文与简体中文）
- 64 帧动画的像素边界与透明边缘
- 重复和混合 BLE 广播基准
- IPC 动作类型、权限和配置范围
- `git diff --check`

当前 Release 基准中，重复广播的下游提交从 100,000 次降到 1 次，混合广播从 100,000 次降到 500 次。该数字衡量模拟 BLE 读数到 UI 下游的处理路径，不代表真实蓝牙连接或 iPhone 接管的端到端速度。

更多不变量、反例和可复现口径见 [docs/engineering-checklist.md](./docs/engineering-checklist.md)。需要真实耳机、真实 iPhone 或特定驱动才能完成的项目见 [IMPOSSIBLE.md](./IMPOSSIBLE.md)。

## 项目结构

~~~text
src/i18n.rs                 系统语言检测与中英双语文案辅助
src/service.rs              设备状态、BLE 过滤、连接与释放
src/ui/app.rs               tao、wry、托盘和窗口事件
src/ui/mod.rs               页面嵌入、IPC 动作和偏好校验
ui/dashboard.html           主面板、快捷指令和偏好设置
ui/popup.html               靠近弹窗
ui/shared.css               两个页面共用的玻璃材质与控件样式
ui/shared.js                两个页面共用的主题、多语言、电池和切换逻辑
assets/motion.webp          64 帧弹窗动画
assets/devices.webp         主面板和减少动态效果使用的静帧
scripts/verify.ps1          提交前硬检查
scripts/benchmark.ps1       性能基准
scripts/package.ps1         Release 打包与运行时检查
IMPOSSIBLE.md               实机验收待办
~~~

## License

本项目基于 [MIT Non-Commercial License](./LICENSE) 开源，仅限个人及非商业用途。未经版权人书面许可，不得用于商业用途或售卖。
