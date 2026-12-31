//! The key-stroke notation table.

use turtle_tty_ipc::{key_notation_help, parse_key_stroke, parse_key_strokes, KeyStroke};

fn stroke(key: &str, ctrl: bool, shift: bool, alt: bool) -> KeyStroke {
    KeyStroke {
        key: key.to_string(),
        ctrl,
        shift,
        alt,
    }
}

#[test]
fn named_keys_parse() {
    assert_eq!(
        parse_key_stroke("enter").expect("enter"),
        stroke("enter", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("ENTER").expect("ENTER"),
        stroke("enter", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("tab").expect("tab"),
        stroke("tab", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("esc").expect("esc"),
        stroke("escape", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("escape").expect("escape"),
        stroke("escape", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("backspace").expect("backspace"),
        stroke("backspace", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("space").expect("space"),
        stroke("space", false, false, false)
    );
    for (name, key) in [
        ("up", "up"),
        ("down", "down"),
        ("left", "left"),
        ("right", "right"),
        ("home", "home"),
        ("end", "end"),
        ("pageup", "pageup"),
        ("pagedown", "pagedown"),
        ("insert", "insert"),
        ("delete", "delete"),
    ] {
        assert_eq!(
            parse_key_stroke(name).expect(name),
            stroke(key, false, false, false)
        );
    }
    for f in 1..=12u8 {
        let name = format!("f{f}");
        assert_eq!(
            parse_key_stroke(&name).expect(&name),
            stroke(&name, false, false, false)
        );
    }
    assert_eq!(
        parse_key_stroke("plus").expect("plus"),
        stroke("+", false, false, false)
    );
}

#[test]
fn single_characters_are_themselves() {
    assert_eq!(
        parse_key_stroke("a").expect("a"),
        stroke("a", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("A").expect("A"),
        stroke("A", false, false, false)
    );
    assert_eq!(
        parse_key_stroke("?").expect("?"),
        stroke("?", false, false, false)
    );
    // The space key has a name; a bare " " is trimmed away and is an error.
    assert_eq!(
        parse_key_stroke("space").expect("space"),
        stroke("space", false, false, false)
    );
    assert!(parse_key_stroke(" ").is_err());
    // Case preserved; uppercase does not imply shift.
    let s = parse_key_stroke("A").expect("A");
    assert!(!s.shift);
}

#[test]
fn modifiers_parse_in_any_case_and_order() {
    assert_eq!(
        parse_key_stroke("ctrl+c").expect("ctrl+c"),
        stroke("c", true, false, false)
    );
    // Single-character keys keep their case, so this is capital C.
    assert_eq!(
        parse_key_stroke("CTRL+C").expect("CTRL+C"),
        stroke("C", true, false, false)
    );
    assert_eq!(
        parse_key_stroke("control+c").expect("control+c"),
        stroke("c", true, false, false)
    );
    assert_eq!(
        parse_key_stroke("ctrl+shift+left").expect("ctrl+shift+left"),
        stroke("left", true, true, false)
    );
    assert_eq!(
        parse_key_stroke("alt+x").expect("alt+x"),
        stroke("x", false, false, true)
    );
    assert_eq!(
        parse_key_stroke("shift+enter").expect("shift+enter"),
        stroke("enter", false, true, false)
    );
    assert_eq!(
        parse_key_stroke("ctrl+alt+delete").expect("ctrl+alt+delete"),
        stroke("delete", true, false, true)
    );
    assert_eq!(
        parse_key_stroke("shift+a").expect("shift+a"),
        stroke("a", false, true, false)
    );
}

#[test]
fn bad_strokes_are_errors() {
    for bad in [
        "",
        "   ",
        "+",
        "ctrl+",
        "ctrl++",
        "c+ctrl",
        "foo+enter",
        "enter+ctrl",
        "ctrl+shift",
        "win+x",
        "f13",
        "ctrk+c",
        "ab",
    ] {
        assert!(parse_key_stroke(bad).is_err(), "{bad:?} must not parse");
    }
}

#[test]
fn stroke_lists_parse() {
    let strokes = parse_key_strokes("ctrl+c, enter").expect("list");
    assert_eq!(strokes.len(), 2);
    assert_eq!(strokes[1].key, "enter");
    assert_eq!(parse_key_strokes("").expect("empty").len(), 0);
    assert_eq!(parse_key_strokes(",,").expect("commas only").len(), 0);
    assert!(parse_key_strokes("ctrl+c,bogus_key").is_err());
}

#[test]
fn notation_roundtrips() {
    for notation in [
        "ctrl+c",
        "shift+enter",
        "a",
        "escape",
        "alt+f4",
        "ctrl+shift+left",
    ] {
        let stroke = parse_key_stroke(notation).expect(notation);
        assert_eq!(stroke.to_notation(), notation);
    }
}

#[test]
fn help_text_mentions_the_pieces() {
    let help = key_notation_help();
    assert!(help.contains("ctrl+c"));
    assert!(help.contains("pagedown"));
    assert!(help.contains("plus"));
}
