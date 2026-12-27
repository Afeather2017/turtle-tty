# 构建与回归验证

[实现索引](README.md) · [使用手册](../README.md) · [项目状态](../STATUS.md) · [性能记录](performance.md)

## 从源码构建

工作区使用 [Cargo.toml](../Cargo.toml) 和 [Cargo.lock](../Cargo.lock)。在 Windows x64 上安装 Rust 的 `x86_64-pc-windows-msvc` 工具链、MSVC 和 Windows SDK。完整回归还需要 PowerShell 7 和 Python。全量测试前先退出正在运行的 putty-rs，`default_start_and_connect_use_the_state_dir` 要用当前用户的默认管道，重定向状态目录不会改变管道名。从源码根目录打开单独的 PowerShell 运行下列命令。临时文件和测试设置都放在当前仓库的忽略目录内。

```powershell
$testRoot = Join-Path -Path (Get-Location).Path -ChildPath '.tmp\dev-test'
New-Item -ItemType Directory -Path $testRoot -Force | Out-Null
$env:TEMP = $testRoot
$env:TMP = $testRoot
$env:PUTTY_RS_CONFIG_DIR = Join-Path -Path $testRoot -ChildPath 'config'
$env:PUTTY_RS_STATE_DIR = Join-Path -Path $testRoot -ChildPath 'state'
cargo check --workspace --all-targets --locked
cargo test --workspace --no-fail-fast --locked
cargo build --release --locked -p putty-app
```

[build.rs](../crates/app/build.rs)用 Windows SDK 的 `rc.exe` 把图标和 Cargo 版本写入程序。产物默认为 `target\release\putty-rs.exe`。缺少资源编译器时检查构建警告。用户控制管道按 SID 命名，调试不同配置时可采用窗口测试里的独立管道。

[本地宿主](features/local.md)由 `conpty-bin-vendored` 随程序嵌入，无需另外安装 Windows Terminal。升级依赖时固定确切版本，把 x64 文件与 [Microsoft.Windows.Console.ConPTY 1.25.261218001](https://www.nuget.org/packages/Microsoft.Windows.Console.ConPTY/1.25.261218001) 或对应新版本的 NuGet 包对照，检查微软签名和 SHA-256。包中的 `runtimes/win-x64/native/conpty.dll` 和 `build/native/runtimes/x64/OpenConsole.exe` 要配套更新，并保留两份 MIT 许可。验证新版本时运行中文重绘测试、调整行列数并检查进程退出和 EOF。

## 按改动选测试

| 改动范围 | 在仓库根目录执行 | 主要检查 |
|---|---|---|
| 窗口、多页和启动 | `cargo test --locked -p putty-app --test gui` | 关页、调整尺寸、中文上屏顺序和并发等待 |
| 键盘和选择 | `cargo test --locked -p putty-app --lib` | 虚拟键、输入法定位、选区、事件队列和布局 |
| 本地进程 | `cargo test --locked -p putty-transport --test conpty` | 读写、尺寸、进程结束和句柄释放 |
| SSH | `cargo test --locked -p putty-ssh --test inproc --test known_hosts` | 进程内服务器、逐跳策略和主机记录 |
| 网格和控制序列 | `cargo test --locked -p putty-model -p putty-vt` | 单元格、分块输入、历史、重排和应答 |
| 绘制 | `cargo test --locked -p putty-render` | 增量与全量像素比较、缓存和宽字符 |
| 配置与主题 | `cargo test --locked -p putty-config -p putty-theme` | 默认值、导入、局部保存和颜色映射 |
| 脚本控制 | `cargo test --locked -p putty-cli -p putty-ipc` | 参数、退出码、捕获、超时及并发 |

默认套件保留了手动测试。真实 SSH 设备需单独授权，避免对整个工作区统一执行 `--ignored`。性能复测只运行[指定的渲染或 VT 基准](performance.md)。构建和计时分开进行，记录字体、DPI、窗口行列数、冷帧和预热后平均值。

## v0.1.0 首版记录

首次发布前工作区测试通过 436 项，失败 0 项，默认跳过 21 项。另外单独通过 10 项本机 OpenSSH 测试。Windows 10 上的窗口回归覆盖多页和中文输出。前台输入法候选框、跨 DPI 显示器拖动和标准 ConPTY 路径仍缺单独的实机证据。

发布文件位于开发机的 `dist` 目录，Git 标签保留源码、测试、图标、17 个内置主题和文档。下表用于核对 2026-12-26 交付的原始文件。重新编译或压缩后文件哈希可能变化。

| 文件 | SHA-256 |
|---|---|
| `putty-rs.exe` | `a1f469034402d2ed55b1e99550e812ae68b8b9b936e3bc45a3ac73971e08f99e` |
| `putty-rs-0.1.0-windows-x64.zip` | `30377ba36407ffd3c568f8de6ea83edea4a1e6aab8240d84fde7f2904cb53052` |

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath '.\dist\putty-rs.exe', '.\dist\putty-rs-0.1.0-windows-x64.zip'
```
