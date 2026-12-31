# AirSwitch 验收清单

## 先确认不变量和反例

| 不变量 | 会被拦截的反例 |
| --- | --- |
| 断开保留配对，连接和释放允许重试。受限设备不能显示降噪成功 | 断开失败却把按钮改为连接，或 Windows 拒绝通道后仍勾选降噪 |
| 型号、信号过滤和开盖冷却始终有效。未上报与 0% 分开显示 | 邻居的耳机覆盖本机电量，切换设备仍显示旧电量，信号每次变化 1 dBm 永远不更新 |
| 每次有效开盖和手动预览播放一次。普通推送保留播放进度和倒计时 | 新电量让动画从头开始，鼠标悬停时弹窗消失，减少动态效果后看不到操作按钮 |
| 设备、左右耳及充电盒信息和操作在首屏可见 | 长名称挤掉关闭键，紧凑窗口裁掉噪声控制，仓盖超出单帧边缘 |
| 弹窗只收展示字段。保存成功才清除草稿 | 弹窗拿到令牌，隐藏后的 URL 提示仍暴露令牌，改主题顺带保存未确认的端口，替换失败损坏原文件 |

## 最小方案

1. BLE 入口始终保留最新读数。电量、佩戴、开盖等变化立即产生界面版本，信号相对上次通知累计变化 3 dBm 再刷新。识别出新型号时探测 AAP，主动刷新与 4 秒周期刷新继续复查。
2. 窗口就绪且可见时才组装状态。版本相同跳过编码，内容相同跳过提交。显式展示独立传递，失败可重试。弹窗仅接收 `PopupState`。
3. 两个窗口共享外观、按钮和电池状态逻辑。弹窗用 1.44 秒播放 64 帧原创三维渲染，减少动态效果时和主面板共用静帧。设置按改动字段合并，同目录临时文件写入后再替换。

## 按收益与成本排序

在仓库根目录执行 `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify.ps1`。任一子命令退出码非零都会中止。仓库提供同一入口的 `.githooks/pre-push`，本地启用命令为 `git config --local core.hooksPath .githooks`。

| 顺序 | 直接执行 | 硬检查和产物 |
| --- | --- | --- |
| 1 | `cargo fmt --all -- --check` 和 `cargo clippy --locked --all-targets --all-features -- -D warnings` | 编译、格式、全部目标的警告和示例代码 |
| 2 | `cargo test --locked --all` | BLE 防串台和冷却、音频切换、AAP 降级、HTTP 鉴权、IPC 窗口权限、设置范围、快捷键冲突及文件替换失败 |
| 3 | `cargo run --locked --example check_ui` | 隐藏 WebView2 运行生产页面，检查 64 帧像素边界、主题、布局、可访问性、交互及发往 Rust 的真实消息。截图在 `target/ui-check` |
| 4 | `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/benchmark.ps1` | 两种广播流都要求提交次数至少减少 100 倍，每次真实变化必须提交。单次弹窗参数至少缩小 50% |
| 5 | `git diff --check HEAD` | 检查已跟踪文件的空白和冲突标记 |
| 延后 | [IMPOSSIBLE.md](../IMPOSSIBLE.md) | 实机蓝牙、iPhone 接管时延、受限驱动和跨设备视觉验证 |

## 数字怎么读

基准在 Release 下各跑五轮，每轮 100,000 个解码后的 BLE 样本，时间戳前进且 RSSI 有 ±1 dBm 抖动。重复流只需首次提交。混合流每 200 个样本改变一项电量、充电、佩戴或开盖状态，共需提交 500 次。基准关闭自动弹出以单独衡量持续刷新，真实触发规则与显式重播分别由 Rust 和 WebView2 测试覆盖。

两组路径使用同一服务和模拟设备。基线对每条读数序列化完整快照和配置，新路径按版本、内容去重后序列化精简状态。输出包含参数字节数、提交次数和两条路径的耗时中位数。计时从处理已解析读数开始，止于提交回调，不含硬件、系统蓝牙栈与 WebView 绘制。耗时随机器负载波动，固定阈值针对工作量和字节数。

## 只有更新美术资源时才需要的工具

- `py scripts/art/render.py` 使用支持 OpenMP 的 g++ 和 Pillow 离线生成 `assets/motion.webp` 与 `assets/devices.webp`，逐帧验证透明边缘和最终分离。中间 RGBA 使用临时目录。
- `cargo run --release --locked --example check_ui -- --frames` 后执行 `py scripts/art/preview.py`，从 WebView2 实际画面更新说明图，输出 `target/ui-check/popup.webp`。应用和正常校验无需 Python 或 g++。
