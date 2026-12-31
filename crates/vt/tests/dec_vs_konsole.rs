use turtle_tty_vt::Terminal;

/// Konsole's `vt100_graphics[32]` (konsole/src/Vt102Emulation.cpp line 67), byte 0x5f..=0x7e.
const KONSOLE: [u16; 32] = [
    0x0020, 0x25C6, 0x2592, 0x2409, 0x240c, 0x240d, 0x240a, 0x00b0, 0x00b1, 0x2424, 0x240b, 0x2518,
    0x2510, 0x250c, 0x2514, 0x253c, 0x23ba, 0x23bb, 0x2500, 0x23bc, 0x23bd, 0x251c, 0x2524, 0x2534,
    0x252c, 0x2502, 0x2264, 0x2265, 0x03C0, 0x2260, 0x00A3, 0x00b7,
];

#[test]
fn dec_special_graphics_matches_konsole_for_every_byte() {
    let mut mismatches = Vec::new();
    for (i, &want) in KONSOLE.iter().enumerate() {
        let byte = 0x5fu8 + u8::try_from(i).unwrap();
        let mut t = Terminal::new(20, 3, 0);
        let mut out = Vec::new();
        t.feed(&[0x1b, b'(', b'0', byte], &mut out);
        let got = u32::from(t.screen().visible_line(0).cells()[0].ch);
        // Konsole's own table has `` ` `` -> U+25C6, and leaves 0x5f as a space.
        if got != u32::from(want) {
            mismatches.push(format!(
                "{:#x} -> U+{:04X}, Konsole U+{:04X}",
                byte, got, want
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "differences from Konsole: {mismatches:?}"
    );
}
