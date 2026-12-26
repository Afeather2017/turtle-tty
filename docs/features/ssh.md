# SSH 会话、认证与跳板

[实现索引](../README.md) · [目标解析](../../crates/cli/src/lib.rs) · [连接流程](../../crates/ssh/src/connect.rs) · [主机密钥记录](../../crates/ssh/src/known_hosts.rs) · [会话读写](../../crates/ssh/src/session.rs)

## 从 profile 建立通道

1. `Profile::ssh_target` 给端口、用户名、终端类型和编码补默认值。`putty_cli::ssh_target` 合并全局 SSH 设置、窗口尺寸和逐跳配置，沿 `jump` 名称查找其他 SSH profile，再从末端组装 `SshTarget`。未知名称、非 SSH 跳板、空主机和超过 8 层的跳板会报错。
2. GUI 通过 [tab.rs](../../crates/app/src/tab.rs) 的启动线程装入主机记录并连接。`establish_inner` 先建立最外层跳板，再通过 `direct-tcpip` 连接下一台主机。内置检查器按每一跳的策略核验，目标接受新密钥时，严格模式的跳板仍保持严格检查。
3. `authenticate` 获取服务器接受的认证方式。显式指定方式时走对应分支。自动模式结合服务器支持和配置依次尝试代理、身份文件、密码和键盘交互。私钥格式和解密错误由 [keys.rs](../../crates/ssh/src/keys.rs) 处理，代理交互见 [agent.rs](../../crates/ssh/src/agent.rs)。
4. `open_channel` 按需申请 PTY，尝试传递环境变量，再按 `remote_command` 选择 exec 或交互 shell。等待确认期间先收到的数据保存在队列中。读写任务将通道包装成统一的 `Session`，尺寸变化通过控制端转发，结束时传递退出状态或信号。

## 首次连接和再次连接

| 场景 | GUI | 无界面 `run` |
|---|---|---|
| 默认记录文件 | 用户目录下的 `.ssh/known_hosts` | 配置目录下的 `known_hosts` |
| 未指定主机密钥策略 | `tofu`，未知主机先询问 | `accept_new`，记录首次见到的密钥，拒绝同类型密钥冲突 |
| 自定义记录文件 | `general.ssh.known_hosts_file` | 优先 `--known-hosts`，其次读取同一全局设置 |
| 收到认证问题 | [原生对话框](../../crates/app/src/prompt.rs)通过消息队列在 UI 线程显示，后台连接等待回复 | [CliPrompter](../../crates/cli/src/run_cmd.rs)按可用输入回答，无法代替用户确认主机指纹 |

显式配置 `strict` 时，未知主机和不匹配的密钥都会被拒绝。显式配置 `tofu` 时，首次信任需要确认。已撤销的密钥始终拒绝。GUI 关闭标签时会取消该页问题，窗口退出时会唤醒其余等待者。密码和私钥口令不写入 profile。主机密钥文件保存对端公钥记录。

## 排查与验证

先区分主机密钥检查、用户认证、通道请求和进程退出。若 GUI 可用而 `run` 失败，优先核对实际使用的记录文件、策略和认证输入。远程进程未接受某个环境变量时，通道仍可能正常打开。

[进程内 SSH 测试](../../crates/ssh/tests/inproc.rs)覆盖密码、公钥、键盘交互、跳板独立策略、exec、调整尺寸、批量传输和断线。`strict_jump_refuses_unknown_key_even_if_destination_accepts_new` 专门验证逐跳策略。[主机记录测试](../../crates/ssh/tests/known_hosts.rs)覆盖未知、变化和撤销的记录。[代理测试](../../crates/ssh/tests/agent.rs)和[密钥文件测试](../../crates/ssh/tests/keys.rs)覆盖各自的接口。日常回归使用默认测试，真实设备的用例保留为手动测试。
