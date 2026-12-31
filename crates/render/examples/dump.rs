//! Renders sample screens to BMP files so the output can be looked at.
//! Run: cargo run --release -p turtle-tty-render --example dump -- <out_dir>

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "This sample renders fixed inputs and fails fast on missing assets or output errors."
)]
#![allow(unsafe_code)]

use std::{env, fs, path::Path};

use turtle_tty_model::{Attrs, Color};
use turtle_tty_render::{RenderOptions, Renderer, ViewSettings};
use turtle_tty_theme::Palette;
use turtle_tty_vt::Screen;

fn u32le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}
fn u16le(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}

/// Writes a 32-bit top-down BMP (negative height) — no compression, no deps.
fn write_bmp(path: &Path, w: i32, h: i32, bgra: &[u8]) -> std::io::Result<()> {
    let stride = (w * 4) as usize;
    let data_len = stride * h as usize;
    let mut out = Vec::with_capacity(54 + data_len);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&u32le((54 + data_len) as u32));
    out.extend_from_slice(&u32le(0));
    out.extend_from_slice(&u32le(54));
    out.extend_from_slice(&u32le(40));
    out.extend_from_slice(&i32::to_le_bytes(w));
    out.extend_from_slice(&i32::to_le_bytes(-h));
    out.extend_from_slice(&u16le(1));
    out.extend_from_slice(&u16le(32));
    out.extend_from_slice(&u32le(0));
    out.extend_from_slice(&u32le(data_len as u32));
    out.extend_from_slice(&i32::to_le_bytes(2835));
    out.extend_from_slice(&i32::to_le_bytes(2835));
    out.extend_from_slice(&u32le(0));
    out.extend_from_slice(&u32le(0));
    out.extend_from_slice(bgra);
    debug_assert_eq!(out.len(), 54 + data_len);
    fs::write(path, out)
}

struct Sample {
    palette: Palette,
}

/// Builds a palette directly (the theme crate in this copy has no loader yet).
fn theme(bg: &str, fg: &str, cursor: &str, ansi: [&str; 16]) -> Sample {
    let rgb = |s: &str| Color::parse(s).unwrap().packed_rgb().unwrap();
    let mut table = [0u32; 256];
    // xterm defaults for slots 16..255: the 6x6x6 cube then the greyscale ramp.
    let levels = [0u8, 95, 135, 175, 215, 255];
    for r in 0..6 {
        for g in 0..6 {
            for b in 0..6 {
                let i = 16 + r * 36 + g * 6 + b;
                table[i] = (u32::from(levels[r]) << 16)
                    | (u32::from(levels[g]) << 8)
                    | u32::from(levels[b]);
            }
        }
    }
    for k in 0..24 {
        let v = 8 + k * 10;
        table[232 + k] = ((v as u32) << 16) | ((v as u32) << 8) | v as u32;
    }
    for (i, c) in ansi.iter().enumerate() {
        table[i] = rgb(c);
    }
    let foreground = rgb(fg);
    let background = rgb(bg);
    Sample {
        palette: Palette::new(
            background,
            foreground,
            rgb(cursor),
            background,
            turtle_tty_render::blend(foreground, background, 0.3),
            None,
            table,
            1.5,
        ),
    }
}

fn shot(
    dir: &Path,
    name: &str,
    cols: u16,
    rows: u16,
    sample: Sample,
    fill: impl FnOnce(&mut Screen),
) -> Result<(), String> {
    let palette = sample.palette;
    let opts = RenderOptions {
        font_family: "Consolas".into(),
        font_size_pt: 11.0,
        dpi: 96,
        pad_x: 6,
        pad_y: 6,
        ..Default::default()
    };
    let mut r = Renderer::new(&opts)?;
    r.set_palette(&palette);
    let (w, h) = r.pixel_size_for(cols, rows);
    let (c, rr) = r.resize_pixels(w, h);
    assert_eq!((c, rr), (cols, rows), "grid did not fit");
    let mut s = Screen::new(cols, rows);
    fill(&mut s);
    let view = ViewSettings {
        show_cursor: true,
        cursor_blink_on: true,
        focused: true,
        ..Default::default()
    };
    r.invalidate();
    r.render(&mut s, &view).map_err(|e| e.to_string())?;
    let buf = r.backbuffer();
    write_bmp(
        &dir.join(format!("{name}.bmp")),
        buf.width(),
        buf.height(),
        buf.pixels(),
    )
    .map_err(|e| e.to_string())?;
    println!("{name}: {}x{} px", buf.width(), buf.height());
    Ok(())
}

fn main() {
    let dir = env::args().nth(1).unwrap_or_else(|| ".".into());
    let dir = Path::new(&dir);
    fs::create_dir_all(dir).ok();

    let mocha = theme(
        "#1e1e2e",
        "#cdd6f4",
        "#f5e0dc",
        [
            "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
            "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
        ],
    );
    let breeze_light = theme(
        "#ffffff",
        "#232629",
        "#232629",
        [
            "#232627", "#ed1515", "#11d116", "#f67400", "#1d99f3", "#8b44b7", "#1abc9c", "#fcfcfc",
            "#7f8c8d", "#c0392b", "#1cdc9a", "#fdbc4b", "#3daee9", "#9b59b6", "#16dbc4", "#ffffff",
        ],
    );
    let dracula = theme(
        "#282a36",
        "#f8f8f2",
        "#f8f8f2",
        [
            "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
            "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
        ],
    );

    // 1. Claude-Code-like interface: truecolour box, CJK, emoji, box drawing, faint text.
    shot(dir, "01_claude_mocha", 110, 30, mocha, |s| {
        let (fg, bg) = (Color::DEFAULT, Color::DEFAULT);
        let t = |r: u8, g: u8, b: u8| Color::rgb(r, g, b);
        s.put_line(
            0,
            "╭─ Welcome to Claude Code ─────────────────────────────╮",
            fg,
            bg,
            Attrs::BOLD,
        );
        s.put_line(
            1,
            "│                                                       │",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            2,
            "│   ✻ Claude Code v2.1.0                                │",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            3,
            "│                                                       │",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            4,
            "│   cwd: E:\\turtle-tty                                 │",
            t(0x89, 0xb4, 0xfa),
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            5,
            "│                                                       │",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            6,
            "╰───────────────────────────────────────────────────────╯",
            fg,
            bg,
            Attrs::BOLD,
        );
        s.put_line(
            8,
            " > 用 Rust 编写终端，支持 24 位真彩色、中文和 emoji 🚀🌟",
            t(0xf9, 0xe2, 0xaf),
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            10,
            "● 我来帮你重构这个终端模拟器。先看一下现有的代码结构：",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            12,
            "  ⎿  Read  crates/vt/src/parser.rs (488 行)",
            t(0xa6, 0xad, 0xc8),
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            13,
            "  ⎿  Read  crates/vt/src/screen.rs (189 行)",
            t(0xa6, 0xad, 0xc8),
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            15,
            "✻ Simmering… (12s · ↓ 1.2k tokens · esc to interrupt)",
            t(0xa6, 0xad, 0xc8),
            bg,
            Attrs::EMPTY,
        );
        // A truecolour bar: 24 distinct colours that do not exist in any 256-colour palette.
        for i in 0..24u32 {
            let r = (i * 11) as u8;
            let g = (255 - i * 10) as u8;
            let b = (i * 7 + 60) as u8;
            s.put(17, (i * 4) as u16, "    ", fg, t(r, g, b), Attrs::EMPTY);
        }
        s.put_line(19, "ANSI: ", fg, bg, Attrs::BOLD);
        for i in 0..8u8 {
            s.put(
                19,
                6 + u16::from(i) * 3,
                "■ ",
                Color::indexed(i),
                bg,
                Attrs::EMPTY,
            );
            s.put(
                20,
                6 + u16::from(i) * 3,
                "■ ",
                Color::indexed(i + 8),
                bg,
                Attrs::EMPTY,
            );
        }
        s.put(19, 6 + 8 * 3, " ← normal / bright →", fg, bg, Attrs::EMPTY);
        s.put_line(22, "Styles: ", fg, bg, Attrs::BOLD);
        s.put(22, 8, "bold", fg, bg, Attrs::BOLD);
        s.put(22, 13, "italic", fg, bg, Attrs::ITALIC);
        s.put(22, 20, "underline", fg, bg, Attrs::UNDERLINE);
        s.put(22, 30, "strike", fg, bg, Attrs::STRIKE);
        s.put(22, 37, "faint", fg, bg, Attrs::FAINT);
        s.put(22, 43, "inverse", fg, bg, Attrs::INVERSE);
        s.put_line(
            24,
            "wide: 中文字符宽 › 中文 中文 中文 ‹  mixed with ascii text",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            25,
            "table ┌──────┬──────┐   progress [████████░░░░░░░░] 50%",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            26,
            "      │ 用户 │ 主机 │   combine  e\u{301} a\u{308} o\u{302}",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put(28, 2, "❯ ", t(0xa6, 0xe3, 0xa1), bg, Attrs::BOLD);
        s.put(28, 4, "ls -la --col", fg, bg, Attrs::EMPTY);
        let mut c = s.cursor();
        c.row = 28;
        c.col = 15;
        s.set_cursor(c);
        // Selection over two lines.
        s.set_selection(Some(turtle_tty_vt::Selection::new(
            turtle_tty_vt::Pos::new(12, 4),
            turtle_tty_vt::Pos::new(13, 20),
        )));
    })
    .unwrap();

    // 2. Light theme, the same kinds of content (checks contrast and dark-on-light).
    shot(dir, "02_light_breeze", 100, 24, breeze_light, |s| {
        let (fg, bg) = (Color::DEFAULT, Color::DEFAULT);
        s.put_line(
            0,
            "user@debian:~/projects/turtle-tty$ ls --color=always",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(
            1,
            "crates  target  Cargo.toml  README.md  中文目录名",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put(1, 0, "crates", Color::indexed(4), bg, Attrs::BOLD);
        s.put(1, 7, "target", Color::indexed(4), bg, Attrs::BOLD);
        s.put(1, 14, "Cargo.toml", Color::indexed(6), bg, Attrs::EMPTY);
        s.put(1, 25, "README.md", Color::DEFAULT, bg, Attrs::EMPTY);
        s.put(1, 35, "中文目录名", Color::indexed(4), bg, Attrs::BOLD);
        s.put_line(
            3,
            "警告: 某些文件未保存 ⚠️   error: something failed ✖   ok ✔",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(5, "git log --oneline --graph", fg, bg, Attrs::BOLD);
        s.put_line(
            6,
            "* a1b2c3d (HEAD -> main) 重写终端模拟器",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.put_line(7, "* 9f8e7d6 添加 SSH 客户端", fg, bg, Attrs::EMPTY);
        s.put_line(8, "|\\", fg, bg, Attrs::EMPTY);
        s.put_line(
            9,
            "| * 7c6b5a4 修复中文乱码问题",
            Color::indexed(2),
            bg,
            Attrs::EMPTY,
        );
        s.put(11, 0, "Dracula 风格 truecolour: ", fg, bg, Attrs::EMPTY);
        s.put(
            11,
            23,
            "████████████████████",
            Color::rgb(0xbd, 0x93, 0xf9),
            Color::rgb(0x28, 0x2a, 0x36),
            Attrs::EMPTY,
        );
    })
    .unwrap();

    // 3. Dracula, a dense htop-like TUI (the worst case for the run-based painter).
    shot(dir, "03_htop_dracula", 100, 26, dracula, |s| {
        let (fg, bg) = (Color::DEFAULT, Color::DEFAULT);
        let bar = |pct: usize, color: Color, s: &mut Screen, row: u16, label: &str| {
            s.put(row, 0, label, fg, bg, Attrs::BOLD);
            for i in 0..40usize {
                let on = i < pct;
                let c = if on { color } else { Color::indexed(8) };
                s.put(
                    row,
                    5 + i as u16,
                    "▓",
                    c,
                    bg,
                    if on { Attrs::BOLD } else { Attrs::EMPTY },
                );
            }
        };
        bar(31, Color::indexed(2), s, 0, "CPU[");
        bar(12, Color::indexed(3), s, 1, "MEM[");
        bar(88, Color::indexed(5), s, 2, "SWP[");
        s.put_line(
            4,
            "  PID USER      PRI  NI  VIRT   RES   SHR S CPU% MEM%   TIME+ Command",
            fg,
            bg,
            Attrs::BOLD.union(Attrs::INVERSE),
        );
        for (i, cmd) in [
            "sshd: root",
            "tmux: server",
            "zsh",
            "python3 app.py",
            "claude",
            "vim src/main.rs",
            "less",
            "node",
        ]
        .iter()
        .enumerate()
        {
            let row = 5 + i as u16;
            let color = match i % 4 {
                0 => Color::DEFAULT,
                1 => Color::indexed(6),
                2 => Color::indexed(3),
                _ => Color::indexed(4),
            };
            s.put(
                row,
                2,
                &format!("{:>5}", 1000 + i * 137),
                color,
                bg,
                Attrs::BOLD,
            );
            s.put(row, 8, "root", fg, bg, Attrs::EMPTY);
            s.put(
                row,
                18,
                &format!("{:>5.1}", 3.7 * i as f32),
                Color::indexed(2),
                bg,
                Attrs::EMPTY,
            );
            s.put(
                row,
                24,
                &format!("{:>6.1}", 12.5 * i as f32),
                Color::indexed(3),
                bg,
                Attrs::EMPTY,
            );
            s.put(row, 34, cmd, color, bg, Attrs::EMPTY);
        }
        s.put_line(
            16,
            "F1Help F2Setup F3Search F4Filter F5Tree F6SortBy F7Nice F8Hide",
            Color::indexed(2),
            Color::indexed(0),
            Attrs::BOLD,
        );
        s.put_line(
            17,
            "中文: 终端模拟器 24位真彩色测试 → ← ↑ ↓ ✓ ✗ ★ ☆ ♥",
            fg,
            bg,
            Attrs::EMPTY,
        );
        s.set_cursor(turtle_tty_vt::Cursor {
            visible: false,
            ..Default::default()
        });
    })
    .unwrap();
}
