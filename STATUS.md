# putty-rs 状态记录

更新于 2026-12-27。Windows x64 原生窗口、本地 shell、配置、终端渲染、IPC 和 CLI 已集成到 `crates` 正式工作区。首版标签为 `v0.1.0`。参见[功能实现索引](docs/README.md)、[中文使用手册](README.md)、[示例配置](config.example.toml)和[实测记录](docs/performance.md)。

开发机上的 `dist/putty-rs-0.1.0-windows-x64.zip` 内含 `putty-rs.exe`、使用手册、配置示例、四张截图、性能记录及 SHA-256 清单。已在含空格的临时路径解压并验证校验值、配置、中文命令、GUI 自动启动和 CLI 控制。发布文件保存在本地，校验值见[构建与回归验证](docs/development.md)。

**已完成的功能**

- Win32 原生窗口支持多标签、关闭确认、配置切换、主题切换和重载、缩放、每屏 DPI、历史滚动、矩形选择以及中文复制粘贴。真实窗口截图见 [中文](docs/local.png)、[双标签](docs/tabs.png)、[浅色](docs/light.png)、[深色](docs/night.png)。
- 本地 shell和指定命令 在后台启动。首个本地终端探测期间可接收输入，管道只由对应的子进程继承。CLI 自动启动 GUI 时会释放调用脚本的标准输出。Python 对关闭状态的窗口执行 `ping --json` 实测约 0.28 秒返回，窗口继续运行。
- CLI 支持 `run`、`open`、`send`、`wait`、`capture`、`resize`、`close`、`sessions` 与 JSON。修改配置后窗口可直接打开新增或改名的 profile。运行令牌随窗口退出清理。错误码和脚本实例见 README。
- GDI 渲染使用行更新检查、滚动搬运、短文本缓存、等宽字形像素复用和批量绘制，覆盖组合字符、宽字符及后备字体。VT 优化了 ASCII、中文连续输入和历史缓冲区复用。默认启用 24 位颜色、17 个内置主题和最低文字对比度。可按 profile 配置 UTF-8 和旧编码。
- GUI 使用每页 1 MiB 的有界输出队列，每次取最多 256 KiB，约 16 ms 合并刷新，持续输出时优先处理键鼠输入。中断的同步输出帧会在约 150 ms 后解除。默认禁止 OSC 52 读取剪贴板。

**2026-12-27 回归验证**

Windows 10 19044，Codex CLI 0.180.0，本地窗口 140×31。恢复包含中文表格的会话，多次按 `Ctrl+T` 打开记录并返回，每次返回后 31 行文本与切换前一致。输入框无[模式查询残留](docs/features/terminal.md#模式查询与输入框)，中文输入、退格和调整尺寸通过。全工作区测试通过 448 项，失败 0 项，默认跳过 21 项。

**v0.1.0 首版测试证据**

`cargo test --workspace --no-fail-fast --locked` 通过 436 项，0 项失败，21 项默认跳过。主日志在 `.tmp/verified.log`，包含文档测试。各组件计数如下。

| 组件 | 通过 | 默认跳过 |
|---|---:|---:|
| app | 29 | 1 |
| cli | 29 | 5 |
| config | 39 | 0 |
| ipc | 26 | 3 |
| model | 22 | 0 |
| render | 31 | 2 |
| theme | 35 | 0 |
| transport | 26 | 1 |
| vt | 151 | 4 |
| 合计 | 436 | 21 |


- 开发机 Windows 10 19044。使用真实 Win32 窗口、进程定向的键鼠消息、PrintWindow 截图和 IPC。已测试中文输入、拖选复制、粘贴、双标签、滚轮、字号、右端宽字符选择、连接中关闭、退出码横幅、配置热更新及自动启动。开发机桌面处于断开状态，未验证实体键盘输入法候选窗。本轮截图没有模拟终端画面。
- 192.168.2.43 的兆芯电脑上，发布程序的文件哈希与本机一致。独立 GUI 测试 3 项通过，实际程序另通过窗口 IPC 与两种 shell 中文输出验证。未使用 RDP。远端测试目录与程序已清理。日志在 `.tmp/gui-final-weak.log`、`.tmp/weak-window-final.log`、`.tmp/cli-final-weak.log`。
- 性能原始记录见 `.tmp/r0.log`、`.tmp/r10.log`、`.tmp/ri10.log`、`.tmp/vt0.log`、`.tmp/vt8.log`。200×50、12 pt 密集全屏平均从 156.695 ms 降至 7.039 ms，首次绘制为 58.188 ms。11 pt 同场景为 5.417 ms，首次为 50.920 ms。没有测过与原版 PuTTY 的端到端速度差。

**构建和排查**

正式代码以 `crates` 为准。`.work` 是历史草稿，`konsole` 与 `putty` 是参考源码。`.tmp` 下的构建日志、隔离配置和历史备份仅用于本地调试，不要分发。此开发机 C 盘空间有限，构建、临时文件和测试配置均放 E 盘。一次运行一个 Cargo 命令，避免全量清理构建缓存。

```powershell
Set-Location E:\putty-rs
$env:TMP = 'E:\putty-rs\.tmp'
$env:TEMP = $env:TMP
$env:CARGO_TARGET_DIR = 'E:\putty-rs\target'
$env:CARGO_BUILD_JOBS = '4'
$env:PUTTY_RS_CONFIG_DIR = 'E:\putty-rs\.tmp\test-home\config'
$env:PUTTY_RS_STATE_DIR = 'E:\putty-rs\.tmp\test-home\state'
cargo build --release --locked -p putty-app
cargo test --workspace --no-fail-fast --locked
```


**后续仍可改善**

- 继续降低首次密集绘制与高频新文本的开销。现有基准不包含远程桌面、网络或显示刷新。前台实机 IME、不同 DPI 显示器间的拖动和长时间交互仍需实际桌面验证。
- Windows 10 19044 已验证[内嵌 Microsoft ConPTY](docs/features/local.md) 下的 Codex 中文重绘、输入框、尺寸调整和进程退出。若内嵌组件不可用，程序回退到系统宿主，旧版 conhost 仍可能出现中文残字或 Windows PowerShell 5.1 提前退出。
- 尚无搜索、可点击 OSC 8 超链接、DEC 双宽双高行。Emoji 形态取决于 GDI 和系统字体。部分加密 PEM 格式仍需转换。
