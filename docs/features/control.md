# 命令行、IPC 和无窗口运行

[实现索引](../README.md) · [进程入口](../../crates/app/src/main.rs) · [控制命令](../../crates/cli/src/control.rs) · [请求和响应](../../crates/ipc/src/schema.rs) · [无窗口运行器](../../crates/cli/src/run_cmd.rs)

## 命令怎样选择执行位置

| 命令 | 会话寿命和执行位置 |
|---|---|
| `run` | 在本进程建立独立会话，后台线程读输出并驱动终端。命令结束时释放会话 |
| `open`、`send`、`capture`、`wait`、`resize`、`close` 等 | 通过管道操作 GUI 中的标签。`needs_gui` 决定是否按需启动窗口 |
| `config`、`profile`、`import` | 本进程读取或修改配置。涉及修改时可通知窗口重载 |
| `theme set`、`theme current` | 涉及运行中窗口的外观，程序入口会按需启动 GUI |

GUI 子系统程序保留重定向的 stdout 和 stderr。需要启动窗口时，`start_gui_detached` 禁止新进程继承句柄。否则客户端已退出，脚本仍可能等到窗口关闭才读到 EOF。

## 从命令参数到窗口

1. `resolve_session` 优先精确匹配会话 ID。否则合并标题和 profile 的匹配结果并按 ID 去重。匹配多个标签时返回歧义错误。脚本可直接保存 `open --json` 的 `result.session.id`。
2. [管道命名](../../crates/ipc/src/pipe.rs)按当前 Windows 用户 SID 区分。控制通道使用每次启动生成的令牌，保存在状态目录的 `ipc-token` 中。正常停止时删除。会话 ID 仅用于定位标签。
3. [服务端](../../crates/ipc/src/server.rs)读取 4 字节小端长度和 UTF-8 JSON 请求体，拒绝超过 64 MiB 的请求帧。`Envelope` 扁平化请求，包含令牌和 `cmd`。响应使用 `ok` 标记成功与否，携带 `result` 或 `error`。
4. [请求分派](../../crates/ipc/src/dispatch.rs)检查按键名、转换文本换行并调用后端。[UiDispatcher](../../crates/ipc/src/dispatcher.rs)把操作交回窗口线程，[ipc_handle](../../crates/app/src/app.rs)在那里读取或修改标签。管道工作线程不持有窗口中的终端引用。

## 捕获和等待的语义

[capture_screen](../../crates/ipc/src/capture.rs)读取指定数量的历史行及当前活动缓冲区的实时网格。`--last-command` 从区域内最后一个 OSC 133 输出标记开始，缺少标记时保留整个区域。文本捕获按物理行输出，默认去掉末尾空行。单元格 JSON 保留属性和 RGB，索引色按默认调色表展开，不能用来判断当前主题在窗口中显示的最终像素。

GUI 的 `wait` 默认等 10 秒，轮询间隔为 25 ms。服务端仅在一次捕获期间锁住后端，允许另一个管道连接并发执行 `send`。`--absent` 等待正则不再命中。超时响应带最后一份捕获。匹配范围包含命令回显，等待一整行 READY 可用 `(?m)^READY\s*$`。

`run --wait` 根据输入列、终端宽度和输入内容估算回显结束行，尽量从其后匹配。`run --command` 模拟输入，默认附加回车。SSH profile 的 `remote_command` 则在建立通道时请求 exec。`run` 进程退出码表示驱动和匹配是否成功，子进程状态另见 JSON 的 `exit`。

## 增加控制命令时

依次核对 CLI 子命令识别与帮助、GUI 自动启动列表、`Request` 和响应结构、`Backend` 及 UI 转发、窗口的 `ipc_handle`。纯查询可以先用 [CLI 模拟客户端](../../crates/cli/tests/cli_control.rs)验证参数和退出码，再用[命名管道往返测试](../../crates/ipc/tests/roundtrip.rs)检查真实序列化、并发和退出清理。涉及屏幕内容时补充[捕获测试](../../crates/ipc/tests/capture.rs)，涉及窗口状态时运行[窗口测试](../../crates/app/tests/gui.rs)。
