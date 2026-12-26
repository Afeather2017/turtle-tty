# 终端解析、编码与历史

[实现索引](../README.md) · [Terminal](../../crates/vt/src/terminal.rs) · [控制序列状态机](../../crates/vt/src/parser.rs) · [Screen](../../crates/vt/src/screen.rs) · [重排](../../crates/vt/src/reflow.rs)

## 字节进入终端后

`Terminal::feed` 可以接收任意分块。UTF-8 解码器会保留末尾不完整的字符。旧编码由 `encoding_rs` 增量转换后进入相同的解析流程。`Encoding::from_name` 识别 UTF-8、GBK、GB18030、Big5、Shift JIS、Latin1 和 Windows-1252 等名称。Latin1 映射到 Windows-1252。旧编码的用户输入在发送前经 `encode_input` 处理。

普通字符写入网格，ESC、CSI、OSC 等控制序列由状态机跨块解析。以 `ESC [ 38 ; 2 ; 255 ; 0 ; 0 m` 为例，SGR 改变后续写入时的前景色。此后写入“中”会生成带 RGB 前景色的宽字符和占位格。`ESC [ 0 m` 重置后续样式，已经写入的字保留原色。GDI 在绘制时决定实际字体和最低对比度。

解析有三类结果。

| 结果 | 接收方 | 示例 |
|---|---|---|
| `Screen` 和终端模式变化 | 绘制、键盘、捕获 | 光标的位置、备用屏、应用方向键、括号粘贴 |
| `feed` 和 `tick` 的输出字节 | 写回同一个会话 | 光标位置查询、设备属性回复 |
| `drain_events` 提取的事件 | GUI 的 `apply_events` | 标题、调色板变化、响铃、剪贴板请求 |

[OSC 处理](../../crates/vt/src/osc.rs)识别的事件在不同前端有不同效果。无窗口运行器消费事件但不操作桌面剪贴板。OSC 8 序列可被解析，首版窗口尚无点击链接功能。

## 字符、行与坐标

[Cell](../../crates/model/src/cell.rs) 保存字符、前景、背景和属性。[Line](../../crates/model/src/line.rs) 另存组合字符和换行等标记。双宽字符的右半格标记为 `SPACER`，导出文本时跳过占位格并追加组合字符。复制、重排和缓存命中都要考虑这些额外内容。

- `live_line` 按程序当前网格取行。`visible_line` 还考虑用户向上滚动的距离。排查捕获内容与当前视口不同时，先区分这两个坐标系。
- 主屏滚出内容进入有限历史，备用屏独立。如果用户正在回看历史，或已切到备用屏，`frame_info` 返回的滚动增量为零，避免把主屏像素搬到错误位置。
- `resize_inner` 分别调整主屏与备用屏。主屏按软换行标记重排行，并映射光标和待换行状态。宽字符不得跨越行尾。选择锚点使用行 ID 和列，避免仅凭视口行号追踪移动中的文字。

## 性能与验证

连续 ASCII、汉字有批量写入路径。`append_plain_rows` 仅在主屏位于底部、历史区已满及滚动区等条件满足时复用旧行。复用时必须分配新的行 ID，并擦除旧的宽字符和组合标记。

[分块测试](../../crates/vt/tests/chunking.rs)对照整块和逐字节输入，[历史测试](../../crates/vt/tests/history.rs)覆盖容量、滚动和稳定行号，[模式测试](../../crates/vt/tests/modes_sgr.rs)覆盖真彩和备用屏。[应答测试](../../crates/vt/tests/osc_replies.rs)验证跨块回复顺序，[回放测试](../../crates/vt/tests/replay.rs)覆盖全屏刷新、彩色目录和原地更新。
