# 本地 shell 和指定命令

[实现索引](../README.md) · [配置解析](../../crates/config/src/effective.rs) · [启动参数](../../crates/cli/src/lib.rs) · [传输接口](../../crates/transport/src/lib.rs) · [Windows 实现](../../crates/transport/src/conpty.rs)

## 从配置到进程

窗口的 `open_session` 与无窗口的 `run` 都使用 `turtle_tty_cli::spawn_local`。`Profile::local_spawn_spec` 先解析程序和参数，再合并工作目录及环境变量。`SpawnSpec` 把这些信息与网格尺寸交给 `ConPty::spawn`。

| 配置 | 实际行为 |
|---|---|
| `kind = "local"` | 依次查找 profile 的 `shell`、全局 `default_shell`、PATH 里的 `pwsh.exe`、`nu.exe`、`powershell.exe` 和 `cmd.exe`。POSIX shell 和 Nushell 都预设 `TERM=xterm-256color` |
| `kind = "command"` | 按 Windows 命令行引号规则拆分 `command`，直接启动程序。需要管道或重定向时显式指定解释器。没有可用命令时退回 shell 解析 |
| `env` 和 `cwd` | profile 的环境变量可覆盖自动添加的默认值。工作目录交给新进程 |

## Nushell 兼容性

首次启动创建的 `local` 配置省略 `shell`，每次开窗都按上表解析。要固定使用 Nushell，可在 `[profiles.local]` 中写 `shell = "nu"`。以下行为在 Windows 版 nu 0.112.2 和随包 ConPTY 下验证。

- ↑ 和 ↓ 可切换历史记录。Ctrl+C 可取消当前输入，但实测未能提前结束 nu 内置的 `sleep`。空行按 Ctrl+D 退出时横幅显示退出码 0，`exit 7` 显示 7。按 Enter 关窗。
- 即使 `$env.config.bracketed_paste` 为 `true`，用中键粘贴两行命令时，第一行也会立即执行，第二行留在编辑区。LF 和 CRLF 都有这一现象。请逐行粘贴，或先在编辑器里检查脚本。
- `capture ID --last-command` 使用 OSC 133 的输出标记。此版本默认发送标记。需要恢复时可在 nu 的 `config.nu` 中设置 `$env.config.shell_integration.osc133 = true`。捕获范围内没有输出标记时，返回与普通 `capture` 相同的内容。
- 随包 ConPTY 默认支持 OSC 1337 内联图片和 Kitty 直接传输的 PNG。可在仓库根目录用 `^target\release\turtle-tty.exe img photo.png --width 10` 预览图片。远端 Codex 的侧栏预览见 [SSH 使用说明](../../README.md#通过-ssh-在-codex-中打开图片)。

## 本地中文重绘

在 Windows 10 19044 的本地 shell 里，Codex 用 `Ctrl+T` 打开记录再返回，表格的“标签”旁可能多出“规 模”，“作者”旁可能多出带颜色的“实 现 文 档”。这些字来自上一帧相同位置的“提交规模”和“功能实现文档”。

汉字占两格。应用增量更新时，有时只向其中一格写空格。旧版系统 `conhost.exe` 重新输出这一行时带回了另一格关联的旧字和样式。直接读取宿主的输出管道即可看到错字，`capture` 和窗口会显示同样的内容。

## 宿主选择

本地会话优先使用[内嵌的 Microsoft ConPTY](../../crates/transport/src/conpty/bundled.rs)。首次打开本地标签或执行本地 `run` 时，程序在[状态目录](configuration.md)的 `conpty\<版本>\<架构>` 下准备 `conpty.dll`、`OpenConsole.exe` 和许可文件。它逐字节核对缓存，文件缺失或损坏时通过同目录临时文件替换。程序按绝对路径加载 DLL，在使用期间保持二进制文件只读共享。运行时无需下载。

每个进程首次启动本地会话时，`provider` 按下表顺序尝试。前两项用 `cmd /d /c echo` 探测，要求命令正常退出、输出管道收到固定标记并到达 EOF。窗口在后台线程探测，`OnceLock` 保存选择。

| 路径 | 输入和输出 | 调整行列数 |
|---|---|---|
| `Provider::Bundled` | 随程序提供的 DLL 启动同版本的 OpenConsole | `ConptyResizePseudoConsole` |
| `Provider::System` | 系统伪控制台 API | `ResizePseudoConsole` |
| 兼容路径 | 系统 `conhost.exe --headless` 托管命令，标准流接入管道 | 把 `CSI 8 ; rows ; cols t` 排进输入队列 |

前两项把 `HPCON` 句柄值直接交给 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`，并显式留空客户端的标准句柄，由控制台初始化时填入，避免继承命令行工具重定向的输出。内嵌版本在客户端接入后调用 `ConptyReleasePseudoConsole`，使最后一个客户端退出时读端能收到 EOF。调整尺寸只在兼容路径使用输入队列，否则窗口大小可能变成输入文字。

若状态目录不可写或系统禁止加载内嵌组件，程序会尝试系统路径。旧系统的重绘问题可能再次出现。可在任务管理器中检查 Turtle TTY 启动的 `OpenConsole.exe` 的路径。应用输入使用文本和 VT 键序列。输入框出现可删除的模式查询回复时，参见[模式查询与输入框](terminal.md#模式查询与输入框)。

## 输入、输出和关闭

- 本地标签尚在启动时，[Tab::write_input](../../crates/app/src/tab.rs) 暂存最多 64 KiB 编码后的输入，超出时返回 `WouldBlock`。`attach_session` 接到会话后先按顺序发送暂存内容。
- 传输层把读端、写端和控制端分开。读取线程等待输出，写入线程从队列分块送入子进程。写队列达到 256 KiB 阈值时生产者等待腾出空间。这个队列与窗口的输出队列方向相反。
- 创建进程时限制继承的句柄，避免另一个标签持有本页的管道写端，导致关闭后读端一直等不到 EOF。子进程先挂起，加入配置了 `KILL_ON_JOB_CLOSE` 的作业对象，再恢复运行。
- 兼容模式尝试跟踪实际客户端的退出码。若短命进程在被跟踪前已经退出，可能只取到 conhost 的退出码。排查时一并查看输出和退出横幅。

## 回归验证

- `cargo test --locked -p turtle-tty-transport --test conpty replacing_one_half` 用真实子进程写两帧，经过宿主和 VT 解析后检查两行完整文字。无需 Codex 会话。
- 实机可在 140×31 的本地窗口恢复包含上述表格的 Codex 会话，用 `capture` 保存原始画面。按一次 `Ctrl+T` 确认切换到记录，再按一次返回。核对表格空白、输入框和原来一致。调整窗口尺寸后再次检查输入框。

[传输测试](../../crates/transport/tests/conpty.rs)覆盖工作目录、环境变量、两兆字节输出、退出码、结束子进程和释放阻塞读端。[窗口测试](../../crates/app/tests/gui.rs)覆盖开页立即输入、启动中取消、同时存在两个标签和持续输出时退出。修改进程继承规则后，另检查脚本通过管道读取 `ping --json` 能否在窗口仍打开时收到 EOF。
