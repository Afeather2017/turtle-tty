# 窗口与多标签

[实现索引](../README.md) · [进程入口](../../crates/app/src/main.rs) · [窗口与消息处理](../../crates/app/src/app.rs) · [标签数据](../../crates/app/src/tab.rs)

## 启动和转发

`main` 区分命令行子命令、普通 GUI 启动和内部的 `--start-for-cli`。普通启动把第一个参数当作要打开的配置名。`gui_main` 以用户管道名的末段构造本地命名互斥量，并探测已有窗口。首个进程在消息循环期间保留句柄。后续启动通过 `forward_to_running` 发送 `Open`，最多等待约 8 秒让对方完成初始化。自动启动遇到已有实例时直接返回，避免额外开页。

`App::start` 先尝试初始配置，再建立 `UiDispatcher` 和管道服务。控制服务启动失败时窗口仍可用。标签标题、悬停、横向滚动和横幅布局见 [chrome.rs](../../crates/app/src/chrome.rs)。实际控件命中与绘制共用窗口保存的标签矩形。

## 每页独立持有的状态

`App::open_profile` 克隆配置，应用字体以计算网格，调用 `new_tab` 创建终端、调色板和输出队列，再由 `open_session` 启动后台工作。内部递增的 `id` 用于线程事件，`ipc_id` 给外部命令使用。`active` 是可变化的数组下标，异步返回时要用 ID 重新定位。

| 事件 | 状态和可见行为 |
|---|---|
| 开页 | `Connecting` 显示启动信息。此时 `open` 已可返回会话 ID |
| 后台交回会话 | `attach_session` 提交本地待发送输入，启动读取线程，保存写端和控制端，进入 `Running`。窗口按最新网格再次通知尺寸 |
| 启动报错、读取结束 | `Exited` 保留终端内容，显示错误或退出信息。Esc 隐藏横幅，Enter 请求关页 |
| 开页后立即取消 | 释放该页资源。迟到的成功连接由 `handle_events` 主动终止 |

## 切换、关闭与重入

`activate` 结束旧页的拖选，切换字体和调色板，让绘制记录失效。`relayout` 根据当前客户区调整活动页终端和底层会话。窗口最小化时跳过布局。后台页保留各自的尺寸，重新激活时再适配窗口。

用户关页经过 `request_close_tab` 和 `confirm_close` 策略。需要确认的操作进入动作队列，窗口通过消息执行模态交互，避免在持有可变借用时重入。IPC 的 `close` 直接按 ID 关页。`close_tab` 取消该页认证问题、关闭输出队列并终止会话，随后校正活动下标。最后一页关闭时退出。`shutdown` 释放等待提示的线程、终止剩余会话并停止管道服务。

## 回归验证

[真实窗口测试](../../crates/app/tests/gui.rs)使用独立路径和管道。`local_window_round_trip` 验证双标签、尺寸、主题和输入输出。`send_immediately_after_open_and_cancel_startup` 验证开页后立即输入和取消。`closing_the_last_chatty_tab_exits` 覆盖持续输出时关掉最后一页。[队列测试](../../crates/app/src/inbox.rs)另覆盖满队列关闭和提示等待者释放。
