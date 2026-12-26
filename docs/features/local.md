# 本地 shell 和指定命令

[实现索引](../README.md) · [配置解析](../../crates/config/src/effective.rs) · [启动参数](../../crates/cli/src/lib.rs) · [传输接口](../../crates/transport/src/lib.rs) · [Windows 实现](../../crates/transport/src/conpty.rs)

## 从配置到进程

窗口的 `open_session` 与无窗口的 `run` 都使用 `putty_cli::spawn_local`。`Profile::local_spawn_spec` 先解析程序和参数，再合并工作目录及环境变量。`SpawnSpec` 把这些信息与网格尺寸交给 `ConPty::spawn`。

| 配置 | 实际行为 |
|---|---|
| `kind = "local"` | 依次查找 profile 的 `shell`、全局 `default_shell`、PATH 里的 `pwsh.exe`、`powershell.exe` 和 `cmd.exe`。识别为 POSIX shell 时预设 `TERM=xterm-256color` |
| `kind = "command"` | 按 Windows 命令行引号规则拆分 `command`，直接启动程序。需要管道或重定向时显式指定解释器。没有可用命令时退回 shell 解析 |
| `env` 和 `cwd` | profile 的环境变量可覆盖自动添加的默认值。工作目录交给新进程 |

## 首次探测

部分 Windows 10 环境能够创建伪控制台和进程，却读不到任何字节。`transport_mode` 用标准 ConPTY 启动一个输出固定标记的 cmd 进程，检查正常退出及标记是否真的到达。退出等待上限为 4 秒，随后读取最多等待 1.5 秒。`OnceLock` 保存进程内的探测结果。窗口将这一步放在启动线程上，避免首次探测卡住消息循环。

| 路径 | 输入和输出 | 调整行列数 |
|---|---|---|
| `Mode::Standard` | 通过伪控制台 API 将子进程接入管道 | `ResizePseudoConsole` |
| `Mode::Legacy` | 由系统 `conhost.exe --headless` 托管命令，标准流接入管道 | 把 `CSI 8 ; rows ; cols t` 排进输入队列，保持操作顺序 |

当前程序在两条路径上都使用文本和 VT 键序列，`win32_input_mode` 为 false。部分旧式 conhost 环境中 Windows PowerShell 5.1 可能提前退出，可指定 cmd 或 PowerShell 7。首版实机验证主要覆盖兼容路径。

## 输入、输出和关闭

- 本地标签尚在启动时，[Tab::write_input](../../crates/app/src/tab.rs) 暂存最多 64 KiB 编码后的输入，超出时返回 `WouldBlock`。`attach_session` 接到会话后先按顺序发送暂存内容。
- 传输层把读端、写端和控制端分开。读取线程等待输出，写入线程从队列分块送入子进程。写队列达到 256 KiB 阈值时生产者等待腾出空间。这个队列与窗口的输出队列方向相反。
- 创建进程时限制继承的句柄，避免另一个标签持有本页的管道写端，导致关闭后读端一直等不到 EOF。子进程先挂起，加入配置了 `KILL_ON_JOB_CLOSE` 的作业对象，再恢复运行。
- 兼容模式尝试跟踪实际客户端的退出码。若短命进程在被跟踪前已经退出，可能只取到 conhost 的退出码。排查时一并查看输出和退出横幅。

## 回归验证

[传输测试](../../crates/transport/tests/conpty.rs)覆盖工作目录、环境变量、两兆字节输出、退出码、结束子进程和释放阻塞读端。[窗口测试](../../crates/app/tests/gui.rs)覆盖开页立即输入、启动中取消、同时存在两个标签和持续输出时退出。修改进程继承规则后，另检查脚本通过管道读取 `ping --json` 能否在窗口仍打开时收到 EOF。
