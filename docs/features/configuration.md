# 会话配置、导入与主题

[实现索引](../README.md) · [配置示例](../../config.example.toml) · [结构与校验](../../crates/config/src/lib.rs) · [局部更新](../../crates/config/src/store.rs) · [主题库](../../crates/theme/src/library.rs)

## 配置读取与保存

`Config::load_from` 读取 UTF-8 TOML，文件不存在时使用默认配置。`[general]` 保存窗口与终端通用设置，`[general.ssh]` 保存连接默认值，`[profiles.<名称>]` 保存每个会话的差异。未知键产生警告，语法解析和结构校验分开。`validate` 检查默认配置、必要字段和跳板引用等问题。

| 用途 | 默认位置 | 覆盖方式 |
|---|---|---|
| 用户配置 | `%APPDATA%\putty-rs\config.toml` | `PUTTY_RS_CONFIG_DIR` 指定目录 |
| 用户主题 | 配置目录下的 `themes` | 随配置目录变化 |
| 运行状态 | `%LOCALAPPDATA%\putty-rs` | 优先 `PUTTY_RS_STATE_DIR`。仅设配置目录时跟随配置目录 |

`ConfigStore` 用 `toml_edit` 修改目标字段，保留其他表、注释和顺序。`ProfilePatch` 区分保持、设置和移除字段。`write_atomic` 在目标目录写临时文件再重命名，降低中断时留下半份配置的风险。

## 导入和覆盖规则

- [PuTTY 导入器](../../crates/config/src/putty_import.rs)读取当前用户保存的会话，解码注册表子键名称，将 SSH 主机、用户、端口、密钥路径、字体和配色映射到 profile 与主题。
- [OpenSSH 导入器](../../crates/config/src/ssh_config.rs)从明确写出的 Host 别名创建配置，按匹配顺序保留先得到的值。通配规则提供默认值。遇到不支持的 Match 条件会跳过相应块并给出警告。
- [导入命令](../../crates/cli/src/import_cmd.rs)支持 `--dry-run` 预览。实际合并时跳过已有同名 profile。导入配置时可以用临时注册表项和示例文件测试，无需修改真实会话。

## 主题和重载

内置的 17 份 [TOML 主题](../../crates/theme/src/themes)通过 `include_str!` 编入程序。`ThemeLibrary::load` 按路径顺序读取用户 TOML、Windows Terminal JSON 和 Konsole 配色，跳过并记录损坏的文件。名称匹配忽略 ASCII 大小写，用户同名主题优先。

[窗口外观解析](../../crates/app/src/settings.rs)先选全局默认主题，找不到时回退到 Breeze。窗口的 `profile_theme` 优先使用本次手动切换的主题，然后查 profile 的主题，最后使用全局外观。新页会把主题颜色同时写进终端和绘制调色板。

| 操作 | 生效范围 |
|---|---|
| 菜单切换主题 | 设置窗口临时覆盖，更新各页调色板和活动页绘制 |
| [theme set](../../crates/cli/src/theme_cmd.rs) | 写入 `general.theme`，再通知窗口切换。重新加载后显式的 profile 主题仍然优先 |
| `reload_config` | 成功解析后替换配置、清除临时主题、重载主题库并刷新外观。解析失败保留现有配置 |
| 修改主机、shell、编码、启动命令 | 新建标签时读取，运行中的连接继续使用原参数 |

## 回归验证

[配置命令测试](../../crates/cli/tests/cli_config.rs)覆盖 profile 增删改名、默认项、导入和主题操作。配置组件另测注释保留、原子替换和引用错误。[内置主题测试](../../crates/theme/tests/builtin_themes.rs)在找到 Konsole 参考文件时额外对照 Breeze、Solarized 和 Campbell。缺少参考目录时跳过对应的外部配色对照。
