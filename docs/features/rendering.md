# GDI 绘制、刷新和字体

[实现索引](../README.md) · [窗口刷新](../../crates/app/src/app.rs) · [渲染器](../../crates/render/src/renderer.rs) · [位图](../../crates/render/src/surface.rs) · [实测数据](../performance.md)

## 一帧怎样产生

1. 每页读取线程把字节写入 [OutputPipe](../../crates/app/src/inbox.rs)。每页最多暂存 1 MiB，满时读取线程等待。`notified` 合并窗口消息。`take` 在同一把锁内取数据、清除通知标志、检查余量并按需重新通知，避免错过刚到的输出。
2. `App::drain_output` 一次最多取 256 KiB，更新终端、处理事件并写回应答。消息循环处理输出通知后优先取最多 16 条输入消息，给持续输出时的键鼠操作留出机会。
3. 活动页的 `output_frame` 按约 16 ms 的间隔合并突发输出，必要时设置尾帧定时器。`CSI ? 2026 h` 开始同步输出后，`Renderer::render` 暂停提交并保留滚动增量。若程序漏发结束序列，`Terminal::tick` 和窗口定时器在约 150 ms 后解除等待。
4. `refresh_terminal` 根据焦点、滚动位置、光标和闪烁状态构造视图。`render` 返回变化区域。窗口加上标签栏高度后调用 `InvalidateRect`。`WM_PAINT` 从后台位图复制相应矩形，再绘制横幅和标签栏。

## 减少重复绘制

| 层次 | 可复用的内容 | 失效或回退条件 |
|---|---|---|
| 滚动 | 主屏向上滚动时同时平移像素和行记录 | 回看历史和备用屏不提供这类滚动增量 |
| 行 | `RowStamp` 记录行内容、选区、光标、反色、有效闪烁相位、调色板版本与列数 | 任一参与项变化就重新分析该行。仅改变组合字符也必须重绘 |
| 短文本 | `SpanCache` 按样式、像素宽度和 UTF-16 文本保存两代像素 | 超过 40 个 UTF-16 单元、面积超过 8192 像素或装饰可能越界时走直接绘制 |
| 等宽字形 | [Atlas](../../crates/render/src/atlas.rs) 重用合适的等宽字形 | 需逐字符调整步进、含下划线或使用灰度抗锯齿时跳过这条路径 |
| 批量绘制 | 符合条件的 ClearType 短文本集中画到临时位图再回填 | 灰度抗锯齿、含光标或组合字符的行保留原有绘制路径，避免边界差异 |

`invalidate` 清除行记录并标记边缘区域需要重绘，仍然可以复用文本像素。`set_palette` 检测到调色板变化时，还清空文本、字形和对比度缓存。因此强制全屏重画和首次绘制耗时不同。

## 字体、颜色和缩放

`resolve_cell` 解析前景和背景，依次处理全屏反色、选区或单元格反色、淡化、隐藏与闪烁，再为可见文字选择字体和[校正对比度](../../crates/render/src/contrast.rs)。[字体缓存](../../crates/render/src/font.rs)与后备字体决定实际字形。`ExtTextOutW` 按网格裁剪并在需要时显式指定步进。宽字符的两格、附加字符和光标需分别检查。

Powerline 和 Segoe UI Symbol 的私用码位有重叠。主字体缺字时，默认先尝试已安装的 `PowerlineExtraSymbols`。该字体的分隔符用前景色衔接相邻的背景色，因此保留应用指定的颜色，跳过最小对比度校正。同色时分隔符自然消失。

单独设置 GDI 步进仍可能裁掉图形。[符号绘制](../../crates/render/src/symbols.rs)从选中的字体读取灰度字形，把分隔符铺满单元格。过宽的 Powerline 图标和 Segoe UI Symbol 的单格箭头、技术符号、装饰符号按比例缩小后居中。常规绘制复用短文本缓存，块光标下使用相同的字形边界。无法读取字形时回退到原有的 `ExtTextOutW` 路径。

`apply_font` 把 profile 字号与窗口缩放量相加，最终限制为 4 到 96 磅。`on_dpi_changed` 更新 DPI，重新应用外观，采用系统建议矩形后重新布局。尺寸改变同时影响本地网格、后备位图和会话行列数。

## 怎样验证优化

[像素回归测试](../../crates/render/tests/render_tests.rs)包含以下对照。

- `scroll_frame_matches_full_repaint_byte_for_byte` 与带光标的版本对照滚动和完整重绘。
- `unchanged_rows_are_not_repainted` 与 `combining_mark_alone_dirties_the_row` 分别检查多画和漏画。
- `clear_type_batches_match_native_rows_including_wide_and_styled_text` 检查批量绘制保真度，`changing_coloured_digits_and_punctuation_match_native_pixels` 检查高频替换的数字与标点。

首版兆芯实测中，200×50、12 磅密集界面预热后全屏平均 7.039 ms，首帧 58.188 ms。两者都只计 GDI 内存位图绘制。修改缓存策略时分别复测首帧、重复画面、持续新文本和滚动。
