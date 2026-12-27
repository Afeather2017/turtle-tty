use turtle_tty_vt::{cluster_width, Terminal};
const SAMPLES: &[&str] = &["👨‍👩‍👧‍👦", "👩🏽‍💻", "🇨🇳", "❤️", "🫨", "🫪", "1️⃣", "👍🏽"];
#[test]
fn fragmented_clusters_have_one_lead_and_one_spacer() {
    for &s in SAMPLES {
        assert_eq!(cluster_width(s), 2, "{s}");
        let mut t = Terminal::new(20, 4, 10);
        for byte in format!("A{s}Z").bytes() {
            t.feed(&[byte], &mut vec![])
        }
        let screen = t.screen();
        assert_eq!(screen.cursor().col, 4, "{s}");
        assert_eq!(screen.live_line(0).text(), format!("A{s}Z"));
        assert!(screen.live_line(0).get(2).is_spacer());
        assert_eq!(
            screen.search(s, true, false).unwrap()[0].spans[0].cols,
            1..3
        );
        t.feed(b"\x08\x08", &mut vec![]);
        assert_eq!(t.screen().cursor().col, 1, "{s}");
        t.feed(b"\x1b[C", &mut vec![]);
        assert_eq!(t.screen().cursor().col, 3, "{s}");
        t.feed(b"\x1b[D\x1b[P", &mut vec![]);
        assert_eq!(t.screen().live_line(0).text(), "AZ");
    }
}
#[test]
fn reflow_history_and_right_margin() {
    let mut t = Terminal::new(6, 3, 30);
    t.feed("12345❤️🇨🇳👨‍👩‍👧‍👦\r\nB\r\nC\r\nD".as_bytes(), &mut vec![]);
    assert_eq!(t.screen().history_line(1).text(), "❤️🇨🇳👨‍👩‍👧‍👦");
    t.resize(4, 3);
    t.resize(12, 3);
    assert!(t.screen().history_text().contains("❤️🇨🇳👨‍👩‍👧‍👦"));
}
