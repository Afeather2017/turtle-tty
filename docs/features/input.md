# 键盘、鼠标与剪贴板

[实现索引](../README.md) · [窗口事件](../../crates/app/src/app.rs) · [虚拟键转换](../../crates/app/src/input.rs) · [VT 编码](../../crates/vt/src/keys.rs) · [剪贴板](../../crates/app/src/clipboard.rs)

## 一次按键只发送一次

`on_key` 先处理应用快捷键，再检查连接中或退出后的 Esc 和 Enter，最后将虚拟键、修饰键、键盘布局产生的字符和终端模式交给 `encode_press`。方向键、小键盘和回车的字节随终端模式变化。AltGr 单独识别，防止把键盘布局产生的字符当成 Ctrl+Alt 快捷键。

普通按键由 `on_key` 处理。消息循环把输入法接管的 `VK_PROCESSKEY` 和 Unicode 输入的 `VK_PACKET` 交给 `TranslateMessage`，跳过终端的按键编码。Windows 负责显示正在编辑的拼音和候选列表。确认后，`on_char` 按收到的顺序处理 `WM_IME_CHAR` 和 `WM_CHAR`，遇到 UTF-16 高代理项时等下一单元到达后再编码。直接处理 `WM_IME_CHAR` 可避免系统把对应的 `WM_CHAR` 排到后续回车之后。

`send_bytes` 可按 `scroll_on_keystroke` 回到屏幕底部，并重置光标闪烁状态。窗口和 IPC 都可通过 `Tab::write_input` 按会话编码发送文本。IPC 按键有自己的[名称解析器](../../crates/ipc/src/keys.rs)，增加特殊键时需要同时检查窗口、`send --keys` 和 `run`。

## 输入法与终端光标

[输入法处理](../../crates/app/src/ime.rs)用标签栏高度、内边距、单元格尺寸和光标行列计算客户区坐标。组词开始时通知 Windows 在光标处显示拼音，候选列表避开光标单元格。组词期间，光标移动或缩放引起位置变化时重新定位。所有标签共用一个窗口，切换、关闭当前页或新开标签时会取消未确认的输入，防止文字进入其他会话。

## 从像素到选区

| 操作 | 窗口处理 |
|---|---|
| 在标签栏滚动 | 横向移动标签栏，终端历史位置保持原值 |
| 程序请求鼠标报告 | `mouse_cell` 扣除标签栏与内边距，按单元格定位。`forward_mouse` 通过 `Terminal::encode_mouse` 生成原始字节并直接写入会话 |
| 点击和拖动 | 按下时决定交给程序或由本地处理。按住 Shift 开始拖选可在本地复制。程序接收按下后，跨单元格才报告移动，拖出窗口按最近的边缘单元格报告松开 |
| 程序接管滚轮 | 每一格向鼠标所在位置发一个向上或向下的报告。tmux 决定滚动行数。切换标签、滚动区域或鼠标模式时丢弃未满一格的滚动量 |
| 普通拖选、Ctrl 拖选 | `pos_at` 把客户区像素换成行 ID 和列。`selection_boundary` 按半格判断端点，可选到末列之后。Ctrl 开启矩形范围 |
| 双击、三击 | 按系统双击间隔及所在单元格累计点击，分别选择词和逻辑行 |
| 备用屏滚轮 | 程序未请求鼠标报告且开启 `alt_screen_scroll` 时，转成方向键。普通历史滚动由 `mouse_wheel_lines` 决定 |

`selection_text` 遍历历史和当前屏幕。起点落在宽字符右半格时退回一格，跳过占位格，附加组合字符。普通复制连接软换行，在真实断行处保留换行。矩形选择保留每行的边界和空格。

## 粘贴与程序发起的剪贴板请求

GUI 从 Unicode 剪贴板读文本。`Terminal::encode_paste` 将 CRLF 和单独的 LF 统一为 CR。括号粘贴模式开启时再添加 `CSI 200 ~` 和 `CSI 201 ~`。脚本的 `send --text` 走直接发送路径。

OSC 52 的读写分开处理。`SetClipboard` 可写入剪贴板。`ReadClipboard` 只有在允许读取、来源为活动页并且窗口有焦点时才回复。`allow_clipboard_read` 默认关闭。

## 回归验证

[终端输入测试](../../crates/vt/tests/input.rs)覆盖按键、鼠标和粘贴协议。[窗口输入单元测试](../../crates/app/src/input.rs)覆盖快捷键、AltGr 和特殊键。`selection_in_history_joins_wrapped_lines_and_preserves_marks` 检查历史选区与组合字符。[窗口回归测试](../../crates/app/tests/gui.rs)混合发送两类字符消息和回车，检查中文、生僻字及英文在 shell 中的顺序。

[鼠标窗口测试](../../crates/app/src/app/mouse_tests.rs)向隐藏窗口发送真实的 Win32 消息，检查会话写入的字节。手动验证时，在远端 tmux 的 shell 里用 `tmux show -gv mouse` 确认输出为 `on`。在一个分屏里执行 `seq 1 200`，在另一个分屏里打开 Vim，确认点击能在两者间切换，滚轮能翻阅前一个分屏的历史。点击状态栏的窗口名应切换 tmux 窗口。

如果分屏能切换、Vim 光标却不动，在 Vim 内用 `:set mouse? term? ttymouse?` 检查鼠标开关和协议。如果 Vim 回退到 `ansi`，可在同一分屏的 shell 用 `infocmp "$TERM"` 检查远端是否有对应的 terminfo 条目。缺失时可安装匹配的条目，或让 tmux 在新分屏中使用已安装的 `screen-256color`。

前台复测时使用微软拼音。用 `send --text` 直接发送文字会跳过输入法。

1. 在本地 shell 输入 `echo `，切到中文模式，键入 `nihao`。确认候选窗出现在光标旁，按 Esc 后命令行仍只有 `echo `。
2. 再输入 `nihao`，用空格选“你好”。输入 `zhongwen`，用数字选“中文”，按回车。检查输出只有一行“你好中文”。
3. 调整字号，在另一行重新组词，检查位置。选词前点其他标签，确认候选窗关闭，两页均未收到未确认的文字。
