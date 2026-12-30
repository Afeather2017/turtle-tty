# Turtle TTY

Turtle TTY —— 一个不吹速度的 Windows 终端 / The terminal that never bragged about speed. 🐢

别人比谁快，我们选了龟速。支持 Windows x64。

双击 **turtle-tty.exe** 即可打开本地终端。首次启动会创建 `local` 配置。未指定 `shell` 或全局 `default_shell` 时，按 PowerShell 7 (`pwsh.exe`)、Nushell (`nu.exe`)、Windows PowerShell (`powershell.exe`)、`cmd.exe` 的顺序在 PATH 中查找。每次启动都打开独立窗口，每个窗口运行一个会话。

这是 Windows 原生的本地终端。文字和窗口内容由 CPU 和 GDI 绘制。程序可直接运行，用户配置默认存在 Windows 账户目录中。无需安装 Rust 或 Python。

- `config path` 显示配置路径，默认是 `%APPDATA%\turtle-tty\config.toml`。`config validate` 检查文件。配置文件使用 UTF-8，中文名称写成 `[profiles."工作机"]`。
- 旧版配置不会自动迁移。要保留旧版的 `config.toml`，首次启动并退出后，在旧配置目录打开命令提示符，执行 `copy /-Y config.toml "%APPDATA%\turtle-tty\config.toml"`，确认后覆盖默认配置。
- [config.example.toml](config.example.toml) 包含三种本地配置。程序不会自动加载示例。已有配置时只复制需要的段落，手动修改后从 **右键菜单 → 重新加载配置** 应用。启动程序、编码等参数在下次开窗时生效。
- `kind = "local"` 可用 `shell = "cmd.exe /d"` 固定 shell。`kind = "command"` 用 `command = "wsl.exe ~"` 启动指定本地程序。
- shell 或命令退出后默认保留窗口，按 Enter 关闭。要自动关窗，在 `[general]` 中设置 `close_on_exit = true`，再从右键菜单重新加载配置。程序启动失败时仍会保留窗口显示错误。
- 可以用 `TURTLE_TTY_CONFIG_DIR` 指定配置目录，用 `TURTLE_TTY_STATE_DIR` 指定运行状态目录。默认状态目录是 `%LOCALAPPDATA%\turtle-tty`。只重定向配置目录时，状态也会跟到该目录。命令行通过状态目录发现当前用户的各个窗口。

**使用 Nushell**

安装 Nushell 并将 `nu.exe` 加入 PATH 后，编辑已有的 `[profiles.local]` 段即可固定使用 nu，即使同时安装了 PowerShell 7。

```toml
[profiles.local]
kind = "local"
shell = "nu"
```

nu 本身不依赖 `TERM`。为了让 ssh、vim、less 等子程序识别终端能力，本地 nu 默认获得 `TERM=xterm-256color` 和 `COLORTERM=truecolor`。在 nu 中运行 `^cmd.exe /d /c set TERM` 可检查子进程收到的值。

**多行粘贴可能立即执行命令。** Windows 版 nu 0.112.2 实测会在按 Enter 前执行第一行。请先检查内容，逐行粘贴。Ctrl+C 和命令捕获的实测行为见 [Nushell 兼容性](docs/features/local.md#nushell-兼容性)。

**键盘和鼠标**

从资源管理器把文件或文件夹拖到终端，完整路径会插入当前光标处。一次拖入多项时，路径之间用空格分隔，含空格的路径会自动加双引号。松开鼠标后可以继续编辑，按 Enter 才会提交。

用鼠标中键点击 **Windows 任务栏上的 Turtle TTY 图标**，会按默认配置打开一个独立窗口。在终端内容区点击中键仍可粘贴。

在 Windows 切换到中文输入法并确认处于中文模式。使用微软拼音时，输入 `nihao`，在终端光标旁用空格或数字选词。按 Esc 取消未确认的拼音。

在 `config.toml` 的 `[keys]` 段中写 `copy = "Ctrl+Alt+C"` 即可改键。每项替换该操作的全部绑定，多个组合用英文逗号分隔。省略的项沿用默认值。可用 Ctrl、Shift、Alt 搭配字母、数字、F1–F24、方向键、编辑键、等号或减号。Alt+F4 和 Alt+Space 留给系统。先运行 `config validate` 检查拼写和冲突，再从右键菜单重新加载配置。

| 操作 | 配置名 | 默认快捷键 |
|---|---|---|
| 复制 | `copy` | Ctrl+Shift+C 或 Ctrl+Insert |
| 粘贴 | `paste` | Ctrl+Shift+V 或 Shift+Insert |
| 全选 | `select_all` | Ctrl+Shift+A |
| 用系统查看器打开最近的图片 | `open_image` | Ctrl+Shift+O |
| 放大、缩小、恢复字号 | `zoom_in`、`zoom_out`、`zoom_reset` | Ctrl+=、Ctrl+-、Ctrl+0 |
| 上下翻阅历史 | `page_up`、`page_down` | Shift+PageUp、Shift+PageDown |
| 新建窗口 | `new_window` | Ctrl+Shift+N |
| 切换全屏 | `fullscreen` | F11 |
| 打开搜索栏 | `search` | Ctrl+Shift+F |
| 下一个、上一个命中 | `find_next`、`find_previous` | F3、Shift+F3 |
| 启动时取消、退出后隐藏横幅 | `dismiss` | Esc |
| 关闭已退出的窗口 | `close_exited` | Enter |

按 **F11** 无边框铺满当前显示器，再按一次还原原来的位置、尺寸或最大化状态。可在 `[keys]` 中设置 `fullscreen = "Ctrl+F11"` 改键。

拖动选择，双击选词，三击选逻辑行，Ctrl+拖动做矩形选择。默认关闭窗口无需确认，`confirm_close = "running"` 可在会话运行时询问。默认选中即复制，`copy_on_select = false` 可关闭自动复制。[右键菜单](docs/menu.png)默认开启，可复制、粘贴、全选（含历史）、调整字号、新建 Turtle TTY 窗口、按配置另开窗口、切换当前主题或重新加载配置。中键粘贴。`right_click = "paste"` 可让右键直接粘贴，`"menu"` 恢复菜单。默认拒绝终端程序通过 OSC 52 读取剪贴板。

右键选择 **清空回滚记录** 会删除当前窗口已滚出屏幕的内容，并回到底部。当前屏幕、光标和 shell 命令历史都会保留。没有回滚记录时，该菜单项为灰色。

右键选择“搜索”或按 Ctrl+Shift+F 可在当前窗口的历史和屏幕中查找。默认按文本搜索并忽略大小写，可切换为区分大小写或正则表达式。软换行视作同一行。搜索栏内 Enter 和 Shift+Enter 循环跳到下一个和上一个命中，Esc 关闭并清除高亮。正则忽略零长度命中。

**静态图片预览**

使用随包 ConPTY 的会话默认开启图片预览。要关闭预览，在配置文件的 `[general]` 段设置 `images = false` 并重新加载。系统 ConPTY 可能改写控制序列，回退时程序会忽略图片请求，并通过 `OutputDebugStringW` 记录原因。

按 **Ctrl+Shift+O** 用 Windows 默认 PNG 查看器打开当前窗口最近显示的图片。要查看指定图片，在图片上按住 **Shift** 右击，选择 **打开此图片**。在空白处右击可选择 **打开最近的图片**。tmux 重绘后即使图片已消失，仍可用快捷键或菜单查看。使用右键粘贴时请用快捷键。

打开时才会把终端收到的预览像素写入本地临时 PNG。预览分辨率由发送程序决定。每个窗口最多保留最近 8 个临时文件，关窗时清理。

```powershell
.\turtle-tty.exe img .\photo.jpg --width 64 2>&1 | Out-Host
.\turtle-tty.exe img .\logo.png 2>&1 | Out-Host
```

`img` 向标准输出写一条 OSC 1337 序列。PowerShell 中使用上面的管道可等待 GUI 子系统程序退出并显示错误。脚本转发原始字节时请单独保留标准错误。`--width` 以单元格为单位，可设 1 到 1024。不指定时按原始像素宽度折算为整列，最多使用光标右侧的可用宽度。图片按比例占用若干行，之后缩窄窗口只裁剪。光标停在最后一行的图后，在右边界时下个可打印字符换行。

**通过 SSH 预览 Linux 上的图片**

从仓库根目录把 [img.bash](scripts/img.bash) 复制到 Linux 主机，将 `user@host` 换成自己的 SSH 登录地址。

```powershell
scp ./scripts/img.bash user@host:~/img.bash
ssh user@host
```

在远端 Bash 或 zsh 中运行下面的命令。要在每次打开终端时都能使用 `img`，可把第一行加入远端的 `~/.bashrc` 或 `~/.zshrc`。zsh 会调用 Bash 运行脚本。只预览一次时也可以直接执行 `bash ~/img.bash ~/wallpaper.jpg`。

```bash
source ~/img.bash
img ~/wallpaper.jpg
img "my photo.webp" --width 40
```

脚本默认显示 64 列，宽度可设为 1 到 1024 列，也可简写为 `img photo.jpg 40`。符合下列限制的 PNG 和 JPEG 用 Bash 和 GNU coreutils 即可原样发送。其他格式或超限文件依次尝试 FFmpeg（`ffmpeg`）、ImageMagick（`magick`）和装有 Pillow 的 Python 3（`python3`）。缺少工具或转换失败时会尝试下一项。只需其中一个工具能读取该文件。转换时取第一帧，按比例缩小到 1280 × 1280 像素以内，生成临时 PNG。

在远端 tmux 的活动窗格中使用相同的命令。交互预览会等到按 **Enter** 或 **q** 后再返回提示符，避免分屏滚动时立刻擦掉图片。切换窗格或重绘后，如果图片消失，可按 **r** 重新显示。脚本会按窗格大小缩小显示宽度，直接把图片写到 tmux 选中的客户端。多个客户端同时连接时，tmux 通常选用最近活动的客户端。窗格尺寸或客户端改变后，请重新运行命令。tmux 回滚记录只保留文字。

### 通过 SSH 在 Codex 中打开图片

Codex CLI 0.180.0 通过 SSH 打开侧栏图片时会根据终端名称选择协议。普通的 `TERM=xterm-256color` 会显示 “Image preview unavailable in this terminal”。在启用图片的新版 Turtle TTY 中，直接 SSH 到 Linux 主机，在启动 Codex 前运行下列命令即可试用。它只为这次运行启用 Kitty 图片传输。

```bash
TERM_PROGRAM=turtle-tty+kitty codex resume
```

在 tmux 中，Codex 0.180.0 还会检查虚拟图片占位符支持，单独设置 `TERM_PROGRAM` 无法启用预览。可在本机仓库根目录执行以下命令，上传 [启动脚本](scripts/codex-ssh.py)。它也能校正 Windows OpenSSH 报告的 640 × 480 和旧版 tmux 报告的零像素尺寸。远端需要 Python 3.7 或更新版本。

```powershell
ssh user@host 'mkdir -p ~/.config/turtle-tty'
scp ./scripts/codex-ssh.py user@host:~/.config/turtle-tty/
```

在远端 `~/.zshrc` 或 `~/.bashrc` 末尾加入以下内容，重新登录后照常使用 `codex` 或 `codex resume`，点击对话中的图片链接即可在侧栏预览。已有同名别名或函数时，可直接执行 `python3 -I ~/.config/turtle-tty/codex-ssh.py resume`。

```bash
# Turtle TTY image previews for Codex over SSH
if [[ -n ${SSH_TTY-}${TMUX-} && -r "$HOME/.config/turtle-tty/codex-ssh.py" ]] &&
   command -v python3 >/dev/null && ! alias codex >/dev/null 2>&1 && ! typeset -f codex >/dev/null 2>&1
then
    function codex {
        python3 -I "$HOME/.config/turtle-tty/codex-ssh.py" "$@"
    }
fi
```

脚本在交互式 SSH 直连或 tmux 活动窗格中探测 Turtle TTY 版本和 PNG 支持。确认后为 Codex 设置 `TERM_PROGRAM=turtle-tty+kitty`，保留现有的 `TERM`。探测失败或直连时已有 `TERM_PROGRAM` 则沿用 Codex 自身检测。可用 `command codex resume` 跳过脚本。

在 tmux 中，脚本从 Codex 子进程的环境中移除 `TMUX` 和 `TMUX_PANE`，让它发送 PNG，再逐块透传并按窗格位置显示。tmux 2.8 可直接使用。提供 `allow-passthrough` 选项的新版 tmux 需要先在目标窗格执行 `tmux set-option -p allow-passthrough on`。启动脚本不会修改 tmux 设置。**tmux 重绘可能清除图片**，此时可按 **Ctrl+Shift+O** 在 Windows 中打开最近的预览，或按 Esc 关闭侧栏后重新点击图片链接。Windows 本地的 `view_image` 工具记录可能只显示路径，可通过上面的 `img` 命令查看。

**图片协议与限制**

终端接收 `OSC 1337;File=inline=1;width=64:BASE64`，以 BEL 或 ST 结束，支持静态 PNG 和 JPEG。还支持 Codex 使用的 Kitty 图形协议子集，包括直接传输 PNG（`t=d,f=100`，每块最多 4096 个 Base64 字符）、按编号显示、移动和删除。每个编号保留一个位置。文件路径、共享内存、动画和虚拟占位符不受支持。

单文件最多 8 MiB，Base64 载荷最多 12 MiB，单边最多 4096 像素，总计最多 800 万像素，解码像素缓冲区最多 32 MiB。`turtle-tty.exe img` 拒绝超限文件并返回非零状态。接收端忽略超限数据，异步解码失败可能留下空行。每个窗口最多保留 256 张、合计 128 MiB 的图片像素预算，达到上限时先移除最早的图片。集中发送过快时，解码队列优先保留最新的预览。

图片跟随所在行滚入历史，覆盖或擦除任一相交单元格会移除整张图片。ED2 清除与当前屏幕相交的图片，ED3 还清除历史。复制、搜索和文本捕获只处理文字。备用屏有自己的图片位置。

**在 Vim 中使用鼠标**

- 在 Vim 中执行 `:set mouse=a`，即可点击定位、拖动选择。要长期启用，在 `~/.vimrc` 加入 `set mouse=a`。
- 要在本地复制文字，按住 **Shift** 再用左键拖选。在启用鼠标上报的程序中，按住 **Shift** 再右击可使用本地右键操作。

**脚本和 AI 工具**

在程序所在目录运行。GUI 子系统程序在部分 Windows shell 中会异步返回，下列 PowerShell 示例通过管道等到命令完成。`run` 可单独运行本地配置。`ping`、`sessions`、`open`、`send`、`wait`、`capture`、`resize`、`close`、`quit` 以及 `theme set/current` 会按需自动启动窗口。

```powershell
$exe = '.\turtle-tty.exe'
& $exe config path | Out-String
& $exe profile list | Out-String
& $exe run local --command 'echo READY' --wait 'READY' --json | Out-String

$opened = & $exe open local --json | ConvertFrom-Json
$session = $opened.result.session.id
& $exe send $session --text 'echo GUI-READY' --enter | Out-Null
& $exe wait $session '(?m)^GUI-READY\s*$' --timeout 8 | Out-Null
& $exe capture $session --scrollback 20 | Out-String
& $exe resize $session --cols 96 --rows 24 | Out-Null
& $exe close $session | Out-Null
```

用 `sessions --json` 获取会话列表。GUI 命令的 JSON 包含 `ok` 和 `result` 或 `error`。同名配置优先用会话 ID。`wait` 搜索整个捕获内容，示例用行首行尾锚点避免匹配命令回显。`send` 默认不按 Enter。`close` 和 `quit` 会直接关闭指定窗口或所有窗口，脚本运行前确认目标。

`run --command` 和 `run --send` 默认附加 Enter，`--no-enter` 可禁止。`run --wait` 会尝试排除输入回显。`run --json` 返回文本、光标和尺寸等，`--cells` 给出网格。`run` 的退出码表示驱动、等待和捕获的结果，子进程状态见 JSON 的 `exit`，仍运行时可能为空。GUI 控制命令用 `capture ID --json` 可取单元格。命令帮助见 `help run`、`help send` 和 `help profile`。

| 退出码 | 含义 |
|---|---|
| 0 | 请求成功 |
| 1 | 参数错误或会话名称有歧义 |
| 2 | 配置、会话或主题不存在 |
| 3 | 无法连接到窗口 |
| 4 | 等待超时 |
| 5 | 连接、权限或其他错误 |

**颜色和中文**

内置 17 个主题。下拉菜单切换当前窗口的外观，`theme set "Tokyo Night"` 还会写入默认主题。`theme list` 可查看全部名称，`theme import FILE` 可导入 Konsole 的 .colorscheme、Windows Terminal 配色或应用的 TOML 主题。用户主题目录是配置目录下的 `themes`。通过主题中的 `minimum_contrast` 可以拉开接近背景的文字颜色，内置默认值为 1.5。

默认编码为 UTF-8。老设备可按配置设置 `encoding = "gbk"`、`"gb18030"`、`"big5"` 或 `"shift_jis"`。先看 `capture` 中的文本。文字正确但窗口缺字时检查字体，优先使用有中文覆盖的 Microsoft YaHei UI 和符号字体。家庭组合、肤色修饰、VS16 和旗帜等 emoji 按字素簇占两列。GDI 以单色绘制，字形覆盖取决于本机字体。区域旗帜显示两位地区代码，复制和捕获保留原始旗帜。JSON 网格的 `ch` 字段在首格包含完整字素簇，续格为空格并标记 `spacer`。

**通过 SSH 在 Windows 10 上打开 Neovim**

通过 SSH 连接 Windows 10 时，即使连接的是 `localhost`，Neovim 也可能在首行显示 `+q4D73`，或在删除自动换行的行尾文字时出现多余空格、相邻行错位。按 Ctrl+L 可临时恢复显示。已打开的会话可先执行 `:set redrawdebug+=nodelta`，再按 Ctrl+L。

在运行 Neovim 的 Windows 账户下，从仓库根目录用 PowerShell 安装或更新[兼容脚本](contrib/nvim/turtle-tty-winssh.lua)，然后重新打开 Neovim。

```powershell
$pluginDir = Join-Path $env:LOCALAPPDATA 'nvim\after\plugin'
New-Item -ItemType Directory -Path $pluginDir -Force | Out-Null
Copy-Item -LiteralPath .\contrib\nvim\turtle-tty-winssh.lua -Destination $pluginDir
```

脚本仅对 Windows 10 上通过 SSH 启动的 Neovim 0.11 及以上版本生效。它关闭 OSC 52 自动探测，保留已有的 `g:termfeatures.osc52` 设置。它还会在 `redrawdebug` 中加入 `nodelta`，让 Neovim 发送重绘行中未变化的单元格，避免旧版控制台从双宽字符的后半格开始重绘。这会增加部分编辑操作的 SSH 输出量。

使用自定义配置目录时，放在 `:echo stdpath('config')` 所示目录下的 `after\plugin` 中。删除该脚本即可卸载。

**SSH 和 tmux 的 Powerline 分隔符**

在运行 Turtle TTY 的 Windows 上安装 [PowerlineExtraSymbols.otf](https://github.com/ryanoasis/powerline-extra-symbols)，再打开一个新窗口。保留原来的等宽主字体。默认后备列表会优先尝试 `PowerlineExtraSymbols`，避免 `Segoe UI Symbol` 把同一码位画成其他图标。自定义过 `[general].fallback_fonts` 时，请把 `"PowerlineExtraSymbols"` 放到 `"Segoe UI Symbol"` 前面，参考 [config.example.toml](config.example.toml)。

在远端 Bash 或 zsh 中运行 `printf '\uE0B0 \uE0B2 \uE0B4 \uE0B6\n'`，应依次看到向右和向左的实心三角、向右和向左的半圆。状态栏使用哪组符号由远端主题决定。

**性能和构建**

开发时可从[功能实现索引](docs/README.md)查找各模块的代码入口、数据流和回归测试。[构建与验证](docs/development.md)列出了分组件测试命令和首版发布文件校验值。

[实测记录](docs/performance.md) 给出了兆芯 KX-U6780A 的冷启动绘制、缓存后重绘和中文解析数据。需要排查解析速度时可运行 `bench parse`。这个命令不测窗口绘制。

图片解码依赖 image 0.25.10，最低需要 Rust 1.88。请使用 Rust 的 `x86_64-pc-windows-msvc` 工具链、MSVC 和 Windows SDK。请从包含 Cargo.toml 的源码根目录执行。

```powershell
cargo build --release --locked -p turtle-tty
cargo test --workspace --no-fail-fast --locked
```

主程序生成在 `target\release\turtle-tty.exe`。本地终端优先使用随程序提供的 Microsoft ConPTY，修复 Windows 10 旧版控制台在 Codex 切换记录等操作中留下中文残字的问题。首次打开本地会话会在状态目录下准备 `conpty` 子目录，无需联网或单独安装 Windows Terminal。如果内嵌组件不可用，程序会尝试系统控制台，详见[本地终端](docs/features/local.md)。当前键盘输入走 VT 序列。尚无窗口内搜索和 OSC 8 链接点击，部分加密 PEM 私钥需转换为受支持的格式。
