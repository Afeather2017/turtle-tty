# putty-rs 0.1.0 功能实现索引

从这里查找一项功能经过的组件、状态由谁持有，以及怎样验证改动。日常操作见[中文使用手册](../README.md)，默认值和示例见[配置示例](../config.example.toml)。

| 从哪项功能开始 | 重点问题 | 对应组件 |
|---|---|---|
| [窗口和多标签](features/window.md) | 首次启动、第二个进程、后台开页、切换、退出和取消 | app |
| [本地终端](features/local.md) | 命令行拆分、ConPTY 探测、进程和管道寿命 | config、cli、transport |
| [SSH 会话](features/ssh.md) | 主机密钥、认证提示、跳板、shell 与 exec | ssh、transport、app、cli |
| [终端解析与历史](features/terminal.md) | 分块解码、控制序列、宽字符、换行和重排 | model、vt |
| [键盘、鼠标与剪贴板](features/input.md) | 快捷键、中文输入、程序接管鼠标、选择和粘贴 | app、vt、ipc |
| [GDI 绘制](features/rendering.md) | 帧调度、滚动、脏行、字形缓存、对比度和 DPI | render、vt、app |
| [会话配置与主题](features/configuration.md) | 持久化、导入、热重载、主题覆盖顺序 | config、theme、cli、app |
| [命令行与 IPC](features/control.md) | 无窗口运行、命名管道、会话定位、捕获和等待 | cli、ipc、app |

[构建与回归验证](development.md)列出改动对应的测试、运行边界和版本校验值。[绘制与解析实测](performance.md)记录首帧、热缓存和持续变化的工作负载。

## 一条命令怎样变成屏幕上的文字

```mermaid
flowchart LR
    K["键盘、粘贴"] --> A["GUI 线程上的 App 与 Tab"]
    C["CLI 控制命令"] --> P["命名管道与 UI 调度"]
    P --> A
    A -->|输入| W["Session.writer"]
    W --> T["本地进程或 SSH 通道"]
    T --> R["Session.reader"]
    R --> Q["每页 OutputPipe"]
    Q -->|唤醒窗口| A
    A --> V["Terminal.feed"]
    V -->|终端应答| W
    V --> S["Screen 与历史"]
    S --> G["Renderer 与 GDI 位图"]
    S --> D["capture_screen"]
    G --> H["WM_PAINT"]
    D -->|文本或网格| C
```

窗口只绘制活动页。后台页继续解析输出，所以切换回来时和通过 IPC 捕获时都能看到更新。无窗口的 `run` 自己持有会话和终端，复用相同的解析与捕获逻辑，省去窗口和绘制。

## 按现象找入口

| 现象 | 第一步 | 下一步 |
|---|---|---|
| 中文显示成方框 | 对照 `capture` 得到的字符 | 文本正确就查字体覆盖，文本有误就查会话编码和分块解码 |
| 新开页后第一行命令丢了 | 查 `Tab::write_input` 时的会话状态 | 本地看待发送队列，SSH 看认证是否完成 |
| 只有滚动后出现残影 | 对比相同网格的增量绘制和强制全绘 | 查 `scroll_delta`、行记录、光标和选区 |
| 脚本一直等不回来 | 区分等待进程输出结束和 `wait` 正则超时 | 前者查继承的管道句柄，后者查捕获文本、回显与并发请求 |
| 改了配置看不到效果 | 查看实际配置目录、当前标签的 profile 和主题覆盖 | 连接参数要重新开页，窗口外观可重载 |

后续增加功能时，用相应页面记录用户操作、负责状态的组件、失败表现和可以复现的测试。尚未实现的功能与当前行为分开记录，见[项目状态](../STATUS.md)。
