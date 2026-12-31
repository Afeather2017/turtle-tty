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

fn kitty(header: &str, payload: &str) -> String {
    format!("\x1b_G{header};{payload}\x1b\\")
}

#[test]
fn viewer_uses_placed_pixels_and_survives_a_tmux_redraw() {
    use std::sync::Arc;
    let mut t = term();
    feed(&mut t, &kitty("a=t,t=d,f=100,i=49408,q=2", PNG));
    let Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    assert!(t.screen().recent_image().is_none());
    feed(&mut t, "\x1b[2;3H");
    feed(&mut t, &kitty("a=p,i=49408,c=4,r=2,C=1,q=2", ""));
    let image = t.screen().recent_image().unwrap();
    for (col, row) in [(2, 1), (5, 2)] {
        assert!(Arc::ptr_eq(&image, &t.screen().image_at(col, row).unwrap()));
    }
    for (col, row) in [(1, 1), (6, 1), (2, 0), (2, 3)] {
        assert!(t.screen().image_at(col, row).is_none());
    }
    feed(&mut t, "\x1b[H\x1b[2J");
    assert!(t.screen().image_at(2, 1).is_none());
    assert!(Arc::ptr_eq(&image, &t.screen().recent_image().unwrap()));
    t.set_images_enabled(false);
    assert!(t.screen().recent_image().is_none());
}

#[test]
fn viewer_uses_placement_order_and_ignores_deleted_uploads() {
    use std::sync::Arc;
    let mut t = term();
    feed(&mut t, &kitty("a=T,f=100,i=7,c=2,r=1,C=1,q=2", PNG));
    feed(&mut t, "\x1b[3;4H");
    feed(&mut t, &img(2));
    let mut events = t.drain_events();
    for event in events.drain(..).rev() {
        let Event::Image { id, bytes } = event else {
            panic!()
        };
        t.screen_mut()
            .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    }
    let first = t.screen().image_at(0, 0).unwrap();
    let second = t.screen().image_at(3, 2).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(Arc::ptr_eq(&second, &t.screen().recent_image().unwrap()));
    feed(&mut t, &kitty("a=p,i=7,c=2,r=1,C=1,q=2", ""));
    assert!(Arc::ptr_eq(&first, &t.screen().recent_image().unwrap()));
    feed(&mut t, &kitty("a=T,f=100,i=8,c=2,r=1,C=1,q=2", PNG));
    feed(&mut t, &kitty("a=d,d=I,i=8,q=2", ""));
    let Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    assert!(Arc::ptr_eq(&first, &t.screen().recent_image().unwrap()));
    feed(&mut t, "\x1b[3J");
    assert!(t.screen().recent_image().is_none());
}

#[test]
fn codex_chunked_png_preserves_cursor_and_moves_during_decode() {
    let mut t = term();
    let mut replies = Vec::new();
    let first = kitty("a=T,t=d,f=100,c=4,r=2,q=2,i=49408,m=1,C=1", &PNG[..48]);
    let last = kitty("m=0,q=2", &PNG[48..]);
    for byte in format!("AB\x1b7\x1b[2;3H{first}").bytes() {
        t.feed(&[byte], &mut replies);
    }
    assert!(t.drain_events().is_empty());
    for byte in last.bytes() {
        t.feed(&[byte], &mut replies);
    }
    assert!(replies.is_empty());
    assert_eq!((t.cursor().row, t.cursor().col), (1, 2));
    let (p, offset) = t.screen().image_strips(2).next().unwrap();
    assert_eq!((p.col, p.cols, p.rows, offset), (2, 4, 2, 1));
    let Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };

    // Codex removes a placement, then reuses its upload at another position.
    feed(&mut t, "\x1b8!\x1b7\x1b[3;5H");
    feed(&mut t, &kitty("a=d,d=i,i=49408,q=2", ""));
    assert!(t.screen().image_strips(2).next().is_none());
    feed(&mut t, &kitty("a=p,i=49408,c=3,r=2,C=1,q=2", ""));
    feed(&mut t, "\x1b8.");
    assert_eq!(t.screen().live_line(0).text(), "AB!.");
    assert!(t.drain_events().is_empty());
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    let (p, offset) = t.screen().image_strips(3).next().unwrap();
    assert_eq!((p.col, p.cols, p.rows, offset), (4, 3, 2, 1));
    assert_eq!(p.data.as_ref().unwrap().pixels(), [0, 0, 255, 255]);
    assert_eq!(t.screen().history_len(), 0);

    feed(&mut t, &kitty("a=d,d=I,i=49408,q=2", ""));
    feed(&mut t, &kitty("a=p,i=49408,c=3,r=2,C=1,q=2", ""));
    assert!(!t.screen().needs_image(id));
    assert!((0..4).all(|r| t.screen().image_strips(r).next().is_none()));
}

#[test]
fn kitty_queries_are_conditional_and_never_draw() {
    let mut t = term();
    let query = kitty("a=q,t=d,i=31,f=100", PNG);
    for enabled in [false, true] {
        t.set_images_enabled(enabled);
        let mut reply = vec![];
        t.feed(format!("{query}\x1b[c").as_bytes(), &mut reply);
        let expected = if enabled { "\x1b_Gi=31;OK\x1b\\" } else { "" };
        assert_eq!(reply, format!("{expected}\x1b[?62;22c").as_bytes());
        assert!(t.drain_events().is_empty());
        assert!(t.screen().image_strips(0).next().is_none());
        assert_eq!(t.cursor().col, 0);
    }
}

#[test]
fn kitty_id_replacement_and_alternate_screen_isolate_late_results() {
    let mut t = term();
    let send = kitty("a=T,f=100,i=7,c=2,r=1,C=1,q=2", PNG);
    feed(&mut t, &send);
    let Event::Image { id: old, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    feed(&mut t, &send);
    let Event::Image { id, .. } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    assert!(!t.screen().needs_image(old));
    t.screen_mut()
        .complete_image(old, Some(turtle_tty_image::decode(&bytes).unwrap()));
    assert!(t.screen().image_strips(0).next().unwrap().0.data.is_none());
    feed(&mut t, "\x1b[?1049h");
    feed(&mut t, &send);
    feed(&mut t, &kitty("a=d,d=I,i=7,q=2", ""));
    assert!(t.screen().image_strips(0).next().is_none());
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    feed(&mut t, "\x1b[?1049l");
    assert!(t.screen().image_strips(0).next().unwrap().0.data.is_some());
    t.set_images_enabled(false);
    t.set_images_enabled(true);
    feed(&mut t, &kitty("a=p,i=7,C=1,q=2", ""));
    assert!(t.screen().image_strips(0).next().is_none());
}

#[test]
fn kitty_rejects_incomplete_unsupported_and_oversized_transfers() {
    let header = "a=T,t=d,f=100,i=7,c=2,r=1,C=1";
    let continuation = kitty("m=0,q=2", &PNG[48..]);
    for invalid in [
        kitty("a=T,t=f,f=100,i=7", PNG),
        kitty("a=T,t=s,f=100,i=7", PNG),
        kitty("a=T,t=d,f=100,i=7,U=1", PNG),
        kitty("a=T,t=d,f=100,i=7,c=1025", PNG),
        kitty("a=T,t=d,f=100,i=7,r=4097", PNG),
        kitty("a=T,t=d,f=100,i=7,r=0", PNG),
        kitty(header, &format!("{PNG}=")),
        kitty(header, &format!("{PNG}{}", "A".repeat(4096))),
        format!("\x1b_G{header};{PNG}\x18"),
        format!("\x1b_G{header};{PNG}\x1b[0m"),
        format!(
            "\x1b_G{header},m=1;{}\x1b\\\x1b_Gm=1;x\x1a{continuation}",
            &PNG[..48]
        ),
        continuation,
    ] {
        let mut t = term();
        let mut replies = vec![];
        t.feed(format!("a{invalid}b").as_bytes(), &mut replies);
        assert!(replies.is_empty());
        assert!(t.drain_events().is_empty());
        assert_eq!(t.screen().text(), "ab");
    }
}

#[test]
fn kitty_keeps_only_bounded_uploads_and_resets_partial_packets() {
    let mut t = term();
    for i in 1..=257 {
        feed(&mut t, &kitty(&format!("a=t,f=100,i={i},q=2"), PNG));
    }
    feed(&mut t, &kitty("a=p,i=1,C=1,q=2", ""));
    assert!(t.screen().image_strips(0).next().is_none());
    feed(&mut t, &kitty("a=p,i=257,C=1,q=2", ""));
    assert!(t.screen().image_strips(0).next().is_some());
    t.drain_events();
    feed(&mut t, &kitty("a=T,f=100,i=42,m=1", &PNG[..48]));
    t.reset_full();
    feed(&mut t, &kitty("m=0", &PNG[48..]));
    feed(&mut t, &kitty("a=p,i=257,C=1,q=2", ""));
    assert!(t.drain_events().is_empty());
    assert!(t.screen().image_strips(0).next().is_none());
}
