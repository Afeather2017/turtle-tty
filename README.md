# putty-rs · Windows x64

双击 **putty-rs.exe** 即可打开本地终端。首次启动会创建 `local` 配置，优先寻找 PowerShell 7，接着尝试 Windows PowerShell 和 cmd。点标签栏的 **＋** 新开默认配置，点 **⌄** 切换配置、标签或主题。再次启动程序会把请求转给已有窗口。

![Tokyo Night 下的中文、双标签与真彩渐变](docs/night.png)

这是 Windows 原生的多标签 SSH 和本地终端。文字和窗口内容由 CPU 和 GDI 绘制。程序可直接运行，用户配置默认存在 Windows 账户目录中。无需安装 Rust 或 Python。

**第一次连接 SSH**

在程序所在目录打开 PowerShell。把示例地址和用户名换成自己的，再运行下列命令。也可以直接编辑配置文件。

```powershell
.\putty-rs.exe profile add --name dev --host example.org --user developer | Out-String
.\putty-rs.exe open dev | Out-String
```

首次连接时核对主机密钥指纹。确认可信后可以选择保存或仅连接一次。密码在窗口中以掩码显示。需要私钥时可用 `profile set dev identity=D:\Keys\id_ed25519`，再用 `profile set dev auth=key`。支持 OpenSSH 密钥、PuTTY PPK v2/v3、代理和跳板机。每台主机独立配置，在目标配置里写 `jump = "bastion"` 可通过名为 bastion 的 SSH 配置转发。

- `config path` 显示配置路径，默认是 `%APPDATA%\putty-rs\config.toml`。`config validate` 检查文件。配置文件使用 UTF-8，中文名称写成 `[profiles."工作机"]`。
- [config.example.toml](config.example.toml) 包含三种本地配置和两个占位 SSH 配置。程序不会自动加载示例。已有配置时只复制需要的段落，手动修改后从 **⌄ → 重新加载配置** 应用。连接、编码等参数在下次开页时生效。
- `kind = "local"` 可用 `shell = "cmd.exe /d"` 固定 shell。`kind = "command"` 用 `command = "wsl.exe ~"` 启动指定本地程序。SSH 配置可设置 `remote_command = "uname -a"`，连接后通过 SSH exec 直接执行一条命令，输出留在标签页中。
- 可以用 `PUTTY_RS_CONFIG_DIR` 指定配置目录，用 `PUTTY_RS_STATE_DIR` 指定运行状态目录。默认状态目录是 `%LOCALAPPDATA%\putty-rs`。只重定向配置目录时，状态也会跟到该目录。测试不同配置前先退出原窗口，单实例由 Windows 用户身份区分。
- `import putty --dry-run` 和 `import ssh-config --dry-run` 可以预览导入，去掉 `--dry-run` 才写入。命令行修改配置后会通知运行中的窗口。

**键盘和鼠标**

在 Windows 切换到中文输入法并确认处于中文模式。使用微软拼音时，输入 `nihao`，在终端光标旁用空格或数字选词。按 Esc 取消未确认的拼音。切换标签前请先选词，避免丢失正在输入的拼音。

| 操作 | 快捷键 |
|---|---|
| 新建、关闭当前标签 | Ctrl+Shift+T、Ctrl+Shift+W |
| 切换到下一页、上一页 | Ctrl+Tab、Ctrl+Shift+Tab |
| 复制 | Ctrl+Shift+C 或 Ctrl+Insert |
| 粘贴 | Ctrl+Shift+V 或 Shift+Insert |
| 放大、缩小、恢复字号 | Ctrl+=、Ctrl+-、Ctrl+0 |
| 上下翻阅历史 | Shift+PageUp、Shift+PageDown |
| 连接中取消、退出后隐藏横幅 | Esc |
| 关闭已退出的标签 | Enter |

拖动选择，双击选词，三击选逻辑行，Ctrl+拖动做矩形选择。默认选中即复制，右键或中键粘贴。标签太多时在标签栏滚轮横移，也可以用下拉菜单切换。`copy_on_select = false` 可关闭自动复制，`right_click = "menu"` 可把右键改成菜单。默认拒绝终端程序通过 OSC 52 读取剪贴板。

**在远端 tmux 和 Vim 中使用鼠标**

- 在 tmux 分屏的 shell 里执行 `tmux set -g mouse on`。点击分屏切换焦点，点击底部状态栏的窗口名切换窗口。把指针放在有历史输出的分屏上，向上滚动进入复制模式并翻阅历史，向下滚动回到最新输出。要长期启用，在远端 `~/.tmux.conf` 加入 `set -g mouse on`。
- 在 Vim 中执行 `:set mouse=a`，即可点击定位、拖动选择。要长期启用，在远端 `~/.vimrc` 加入 `set mouse=a`。在 tmux 中使用 Vim 时，两边都要开启鼠标。
- 要在本地复制文字，按住 **Shift** 再用左键拖选。

[微软拼音选词](docs/ime.png) · [本地中文输入](docs/local.png) · [Breeze 双标签](docs/tabs.png) · [Solarized Light](docs/light.png)

**脚本和 AI 工具**

在程序所在目录运行。GUI 子系统程序在部分 Windows shell 中会异步返回，下列 PowerShell 示例通过管道等到命令完成。`run` 可单独运行本地或 SSH 配置。`ping`、`sessions`、`open`、`send`、`wait`、`capture`、`resize`、`close`、`quit` 以及 `theme set/current` 会按需自动启动窗口。

```powershell
$exe = '.\putty-rs.exe'
& $exe config path | Out-String
& $exe profile list | Out-String
& $exe run local --command 'echo READY' --wait 'READY' --json | Out-String

$opened = & $exe open local --json | ConvertFrom-Json
$tab = $opened.result.session.id
& $exe send $tab --text 'echo GUI-READY' --enter | Out-Null
& $exe wait $tab '(?m)^GUI-READY\s*$' --timeout 8 | Out-Null
& $exe capture $tab --scrollback 20 | Out-String
& $exe resize $tab --cols 96 --rows 24 | Out-Null
& $exe close $tab | Out-Null
```

用 `sessions --json` 获取会话列表。GUI 命令的 JSON 包含 `ok` 和 `result` 或 `error`。同名标签优先用会话 ID。SSH 打开后若 `connected` 仍为 false，请先完成认证。`wait` 搜索整个捕获内容，示例用行首行尾锚点避免匹配命令回显。`send` 默认不按 Enter。`close` 和 `quit` 会直接关闭指定页或所有页，脚本运行前确认目标。

`run --command` 和 `run --send` 默认附加 Enter，`--no-enter` 可禁止。`run --wait` 会尝试排除输入回显。`run --json` 返回文本、光标和尺寸等，`--cells` 给出网格。`run` 的退出码表示驱动、等待和捕获的结果，子进程状态见 JSON 的 `exit`，仍运行时可能为空。GUI 控制命令用 `capture ID --json` 可取单元格。命令帮助见 `help run`、`help send` 和 `help profile`。

| 退出码 | 含义 |
|---|---|
| 0 | 请求成功 |
| 1 | 参数错误或会话名称有歧义 |
| 2 | 配置、会话或主题不存在 |
| 3 | 无法连接到窗口 |
| 4 | 等待超时 |
| 5 | 连接、权限或其他错误 |

GUI 默认使用 `~/.ssh/known_hosts`，会询问是否信任未知主机。无界面 `run` 默认在配置文件旁使用独立的 `known_hosts`，未指定策略时自动记录新主机并拒绝已变化的密钥。配置里显式设置 `host_key_policy = "tofu"` 时，首次连接需要窗口确认，`run` 无法交互确认。要共用已核对的记录，可在 `[general.ssh]` 指定 `known_hosts_file` 的绝对路径，或给 `run` 传 `--known-hosts PATH`。需要预先验证主机时用 `strict`。无界面认证可用代理、私钥、`--password-file PATH` 或进程环境变量 `PUTTY_RS_PASSWORD`。不要把密码写入配置文件或命令行参数。

**颜色和中文**

内置 17 个主题。下拉菜单切换当前窗口的外观，`theme set "Tokyo Night"` 还会写入默认主题。`theme list` 可查看全部名称，`theme import FILE` 可导入 Konsole 的 .colorscheme、Windows Terminal 配色或应用的 TOML 主题。用户主题目录是配置目录下的 `themes`。通过主题中的 `minimum_contrast` 可以拉开接近背景的文字颜色，内置默认值为 1.5。

默认编码为 UTF-8。老设备可按配置设置 `encoding = "gbk"`、`"gb18030"`、`"big5"` 或 `"shift_jis"`。先看 `capture` 中的文本。文字正确但窗口缺字时检查字体，优先使用有中文覆盖的 Microsoft YaHei UI 和符号字体。Emoji 的实际覆盖取决于本机字体和 GDI。

若 tmux 内色阶比外面少，先核对外部终端的 TERM 和 tmux 的 RGB 能力。tmux 3.2 及以上、外部 TERM 为 `xterm-256color` 时，可以在自己的 tmux 配置中加入下行，再重新连接客户端。

```tmux
set -as terminal-features ",xterm-256color:RGB"
```

**性能和构建**

开发时可从[功能实现索引](docs/README.md)查找各模块的代码入口、数据流和回归测试。[构建与验证](docs/development.md)列出了分组件测试命令和首版发布文件校验值。

[实测记录](docs/performance.md) 给出了兆芯 KX-U6780A 的冷启动绘制、缓存后重绘和中文解析数据。需要排查解析速度时可运行 `bench parse`。这个命令不测窗口绘制。

从源码构建需要 Rust 的 `x86_64-pc-windows-msvc` 工具链、MSVC 和 Windows SDK。请从包含 Cargo.toml 的源码根目录执行。

```powershell
cargo build --release --locked -p putty-app
cargo test --workspace --no-fail-fast --locked
```

主程序生成在 `target\release\putty-rs.exe`。本地终端优先使用随程序提供的 Microsoft ConPTY，修复 Windows 10 旧版控制台在 Codex 切换记录等操作中留下中文残字的问题。首次打开本地会话会在状态目录下准备 `conpty` 子目录，无需联网或单独安装 Windows Terminal。如果内嵌组件不可用，程序会尝试系统控制台，详见[本地终端](docs/features/local.md)。当前键盘输入走 VT 序列。尚无窗口内搜索和 OSC 8 链接点击，部分加密 PEM 私钥需转换为受支持的格式。
