# 键盘、鼠标与剪贴板

[实现索引](../README.md) · [窗口事件](../../crates/app/src/app.rs) · [虚拟键转换](../../crates/app/src/input.rs) · [VT 编码](../../crates/vt/src/keys.rs) · [剪贴板](../../crates/app/src/clipboard.rs)

## 一次按键只发送一次

`on_key` 先处理应用快捷键，再检查连接中或退出后的 Esc 和 Enter，最后将虚拟键、修饰键、键盘布局产生的字符和终端模式交给 `encode_press`。方向键、小键盘和回车的字节随终端模式变化。AltGr 单独识别，防止把键盘布局产生的字符当成 Ctrl+Alt 快捷键。

普通按键在 `WM_KEYDOWN` 路径处理。消息循环对 `VK_PACKET` 使用 `TranslateMessage` 产生 `WM_CHAR`。`on_char` 保存 UTF-16 高代理项，下一单元到达后再编码。输入法提交文字也走字符路径。验证字符送达与检查输入法候选窗位置是两项独立的工作。

`send_bytes` 可按 `scroll_on_keystroke` 回到屏幕底部，并重置光标闪烁状态。窗口和 IPC 都可通过 `Tab::write_input` 按会话编码发送文本。IPC 按键有自己的[名称解析器](../../crates/ipc/src/keys.rs)，增加特殊键时需要同时检查窗口、`send --keys` 和 `run`。

## 从像素到选区

| 操作 | 窗口处理 |
|---|---|
| 在标签栏滚动 | 横向移动标签栏，终端历史位置保持原值 |
| 程序请求鼠标报告 | `forward_mouse` 调用 `Terminal::encode_mouse`，用原始字节写入会话。按住 Shift 可进行本地选择 |
| 普通拖选、Ctrl 拖选 | `pos_at` 把客户区像素换成行 ID 和列。`selection_boundary` 按半格判断端点，可选到末列之后。Ctrl 开启矩形范围 |
| 双击、三击 | 按系统双击间隔及所在单元格累计点击，分别选择词和逻辑行 |
| 备用屏滚轮 | 程序未请求鼠标报告且开启 `alt_screen_scroll` 时，转成方向键。普通历史滚动由 `mouse_wheel_lines` 决定 |

`selection_text` 遍历历史和当前屏幕。起点落在宽字符右半格时退回一格，跳过占位格，附加组合字符。普通复制连接软换行，在真实断行处保留换行。矩形选择保留每行的边界和空格。

## 粘贴与程序发起的剪贴板请求

GUI 从 Unicode 剪贴板读文本。`Terminal::encode_paste` 将 CRLF 和单独的 LF 统一为 CR。括号粘贴模式开启时再添加 `CSI 200 ~` 和 `CSI 201 ~`。脚本的 `send --text` 走直接发送路径。

OSC 52 的读写分开处理。`SetClipboard` 可写入剪贴板。`ReadClipboard` 只有在允许读取、来源为活动页并且窗口有焦点时才回复。`allow_clipboard_read` 默认关闭。

## 回归验证

[终端输入测试](../../crates/vt/tests/input.rs)覆盖按键、鼠标和粘贴协议。[窗口输入单元测试](../../crates/app/src/input.rs)覆盖快捷键、AltGr 和特殊键。`selection_in_history_joins_wrapped_lines_and_preserves_marks` 检查历史选区与组合字符。真实桌面仍需验证中文输入法候选框、跨屏拖动以及应用接管鼠标时按 Shift 拖选。
