//! The UTF-8 bulk path must be identical to byte-by-byte input.
use turtle_tty_vt::Terminal;

#[test]
fn utf8_bulk_matches_streaming_at_wrap_and_encoding_boundaries() {
    let text = concat!(
        "01234567890123456789012345678901\x7f#\r\n",
        "\x1b[34m中文输入一二三四测试\x1b[0m!\u{301}❤😀\r\n",
        "中\x1b[2G文字\x1b[1G界\x1b[2b 𠀀末尾",
        "\x1b[?7l一二三四五六\x1b[?7h\r\n",
        "\x1b[4h插入汉字\x1b[4l\x1b[6n",
        "漢字\u{0301}表情\r\n\x1b[31m終\x1b[0m",
    );
    let mut bytes = text.as_bytes().to_vec();
    bytes.extend_from_slice(b"\xe4\xb8!\xe9\xff\xaf\xe9\xb8");
    for cols in [1, 2, 3, 8, 15, 32, 80] {
        let mut reference = Terminal::new(cols, 4, 128);
        let mut replies = Vec::new();
        for b in &bytes {
            reference.feed(&[*b], &mut replies);
        }
        for chunk_size in [2, 3, 7, 15, 16, 17, 64, bytes.len()] {
            let mut term = Terminal::new(cols, 4, 128);
            let mut out = Vec::new();
            for part in bytes.chunks(chunk_size) {
                term.feed(part, &mut out);
            }
            assert_eq!(out, replies);
            assert_eq!(term.cursor(), reference.cursor());
            let (a, b) = (term.screen(), reference.screen());
            assert_eq!(
                a.history_text(),
                b.history_text(),
                "cols {cols}, chunk {chunk_size}"
            );
            for row in 0..a.rows() {
                assert_eq!(
                    a.visible_line(row),
                    b.visible_line(row),
                    "cols {cols}, chunk {chunk_size}"
                );
            }
        }
    }
}

#[test]
fn recycled_rows_erase_old_wide_cells_and_marks() {
    for capacity in [0, 1, 4, 100] {
        let mut t = Terminal::new(8, 3, capacity);
        for _ in 0..12 {
            t.feed("中文A\u{301}XYZ\r\n".as_bytes(), &mut vec![]);
        }
        t.feed(b"123456789\r\nabc\r\nQ", &mut vec![]);
        assert_eq!(t.screen().text(), "9\nabc\nQ");
        for line in t.screen().iter_visible() {
            assert!(!line.has_extras());
            assert!(!line.cells().iter().any(|c| c.is_spacer() || c.is_wide()));
        }
    }
}

#[test]
fn legacy_input_and_decoder_round_trip() {
    use turtle_tty_vt::Encoding;
    for (encoding, sample) in [
        (Encoding::Gbk, "你好世界"),
        (Encoding::Gb18030, "中文𠀀"),
        (Encoding::Big5, "測試"),
        (Encoding::ShiftJis, "日本語"),
        (Encoding::Windows1252, "café"),
    ] {
        let input = encoding.encode_input(sample.as_bytes());
        assert_ne!(input.as_ref(), sample.as_bytes());
        let mut term = Terminal::new(48, 1, 0);
        term.set_encoding(encoding);
        for byte in input.iter() {
            term.feed(&[*byte], &mut Vec::new());
        }
        assert_eq!(term.screen().text(), sample);
        assert_eq!(encoding.encode_input(b"\x1b[3~").as_ref(), b"\x1b[3~");
    }
}

#[test]
fn ascii_records_in_a_full_history_match_bytewise_input() {
    for (w, h, capacity) in [
        (1, 1, 1),
        (2, 3, 2),
        (5, 6, 10),
        (8, 6, 3),
        (9, 4, 13),
        (80, 24, 1000),
    ] {
        let mut reference = Terminal::new(w, h, capacity);
        let mut t = Terminal::new(w, h, capacity);
        let mut out = vec![];
        for _ in 0..capacity + usize::from(h) {
            for term in [&mut t, &mut reference] {
                term.feed("旧行e\u{301}中\r\n".as_bytes(), &mut out);
            }
        }
        for part in [
            "\r\nabc\r\ndefghijklmnopqrstuvwxyz",
            "\r\nfoo\r\nbar\r\n1\r\n",
            "\x1b[32m\r\nabcde\r\n12345678!",
            "\x1b[2;3r\r\n0123456789\r\n",
            "\x1b[r\x1b[?7l\r\nxyz1234567890\r\n",
        ] {
            t.feed(part.as_bytes(), &mut out);
            for b in part.bytes() {
                reference.feed(&[b], &mut out);
            }
            assert_eq!(t.cursor(), reference.cursor());
            assert_eq!(
                t.screen().frame_info().scroll_delta,
                reference.screen().frame_info().scroll_delta
            );
            assert_eq!(
                t.screen().lines_with_ids().collect::<Vec<_>>(),
                reference.screen().lines_with_ids().collect::<Vec<_>>()
            );
        }
    }
}
