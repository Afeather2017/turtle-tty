use turtle_tty_vt::{Event, Terminal};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

fn img(width: u16) -> String {
    format!("\x1b]1337;File=inline=1;width={width}:{PNG}\x07")
}
fn term() -> Terminal {
    let mut t = Terminal::new(8, 4, 6);
    t.set_images_enabled(true);
    t.set_cell_pixel_size(8, 16);
    t
}
fn feed(t: &mut Terminal, s: &str) {
    t.feed(s.as_bytes(), &mut vec![])
}

#[test]
fn split_bel_and_st() {
    for end in ["\x07", "\x1b\\", "\u{9c}"] {
        let mut t = term();
        let s = format!("a\x1b]1337;File=name=eA==;inline=1;width=4:{PNG}{end}b");
        for b in s.bytes() {
            t.feed(&[b], &mut vec![]);
        }
        let events = t.drain_events();
        let [Event::Image { id, bytes }] = events.as_slice() else {
            panic!("{events:?}")
        };
        let (p, offset) = t.screen().image_strips(1).next().unwrap();
        assert_eq!((p.id, p.col, p.cols, p.rows, offset), (*id, 1, 4, 2, 1));
        assert_eq!(p.anchor, t.screen().line_id(0));
        assert_eq!(
            turtle_tty_image::decode(bytes).unwrap().pixels(),
            [0, 0, 255, 255]
        );
        assert_eq!(t.screen().visible_line(1).get(5).ch, 'b');
    }
}

#[test]
fn truncated_cancelled_or_invalid_never_placed() {
    for end in [
        "", "\x1b", "\x18", "\x1a", "\x1b[32m", "A\x07", "===\x07", "!\x07",
    ] {
        let mut t = term();
        feed(&mut t, &format!("\x1b]1337;File=inline=1:{PNG}{end}"));
        assert!(t.drain_events().is_empty());
        assert_eq!(t.screen().image_strips(0).count(), 0);
    }
    let mut t = term();
    feed(&mut t, &format!("\x1b]1337;File=inline=1:{PNG}\x1b[2;3HX"));
    assert_eq!(t.screen().live_line(1).get(2).ch, 'X');
}

#[test]
fn disabled_or_bad_width_has_no_effect() {
    for (enabled, width) in [(false, 4), (true, 0), (true, 1025)] {
        let mut t = term();
        t.set_images_enabled(enabled);
        feed(&mut t, &format!("a{}b", img(width)));
        assert_eq!(t.screen().live_line(0).text(), "ab");
        assert!(t.drain_events().is_empty());
    }
}

#[test]
fn payload_file_and_plain_osc_caps() {
    for (c, n) in [(b' ', 12 * 1024 * 1024), (b'A', 4 * 2_796_203)] {
        let mut t = term();
        feed(&mut t, &format!("\x1b]1337;File=inline=1:{PNG}"));
        t.feed(&vec![c; n], &mut vec![]);
        feed(&mut t, "\x07ok");
        assert!(t.drain_events().is_empty());
        assert_eq!(t.screen().live_line(0).text(), "ok");
    }
    let mut t = term();
    feed(&mut t, &format!("\x1b]2;{}\x07", "a".repeat(65536)));
    assert!(t.title().is_empty());
    feed(
        &mut t,
        &format!("\x1b]1337;File=inline=1:{}{PNG}\x07", " ".repeat(65536)),
    );
    assert!(matches!(t.drain_events().as_slice(), [Event::Image { .. }]));
}

#[test]
fn wraps_before_and_after_and_keeps_geometry() {
    let mut t = term();
    feed(&mut t, &format!("12345678{}!", img(8)));
    assert_eq!(t.screen().history_len(), 2);
    assert_eq!(t.screen().live_line(3).text(), "!");
    t.screen_mut().scroll_lines(-1);
    let anchor = t.screen().image_strips(0).next().unwrap().0.anchor;
    t.resize(4, 4);
    t.resize(8, 4);
    let (p, _) = t.screen().image_strips(0).next().unwrap();
    assert_eq!((p.cols, p.rows, p.anchor), (8, 4, anchor));
}

#[test]
fn history_ed2_ed3_and_eviction() {
    let mut t = term();
    feed(&mut t, &format!("{}\r\n\r\n\r\n\r\n{}", img(4), img(2)));
    assert!(t.screen().image_strips(3).next().is_some());
    feed(&mut t, "\x1b[2J");
    assert!(t.screen().image_strips(3).next().is_none());
    t.screen_mut().scroll_lines(-2);
    assert!(t.screen().image_strips(0).next().is_some());
    feed(&mut t, "\x1b[3J");
    assert_eq!(t.screen().history_len(), 0);
    feed(&mut t, &format!("\x1b[H{}\r\n\r\n\r\n\r\n", img(4)));
    t.screen_mut().set_history_lines(1);
    t.screen_mut().scroll_lines(-1);
    assert!(t.screen().image_strips(0).next().is_none());
}

#[test]
fn first_intersection_removes_all_rows_and_ignores_late_completion() {
    for edit in ["x", "测", "\x1b[K", "\x1b[X", "\x1b[P", "\x1b[@"] {
        let mut t = term();
        feed(&mut t, &format!("{}z", img(4)));
        assert!(t.screen().image_strips(0).next().is_some());
        let Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
            panic!()
        };
        feed(&mut t, &format!("\x1b[2;2H{edit}"));
        t.screen_mut()
            .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
        assert!((0..2).all(|r| t.screen().image_strips(r).next().is_none()));
    }
}

#[test]
fn alternate_placements_are_independent() {
    let mut t = term();
    feed(&mut t, &img(2));
    let anchor = t.screen().line_id(0);
    feed(&mut t, "\x1b[?1049h");
    assert!(t.screen().image_strips(0).next().is_none());
    feed(&mut t, &img(2));
    assert_ne!(t.screen().image_strips(0).next().unwrap().0.anchor, anchor);
    feed(&mut t, "\x1b[2J\x1b[?1049l");
    assert_eq!(t.screen().image_strips(0).next().unwrap().0.anchor, anchor);
}

#[test]
fn raw_st_and_padded_base64() {
    let mut t = term();
    let mut data = format!("\x1b]1337;File=inline=1:{PNG}Zg==").into_bytes();
    data.push(0x9c);
    t.feed(&data, &mut Vec::new());
    assert!(
        matches!(t.drain_events().as_slice(),[Event::Image{bytes,..}] if bytes.ends_with(b"f"))
    );
}
