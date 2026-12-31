//! Built-in theme integration tests.
//!
//! Built-ins that ship a scheme the user's Konsole clone also ships are
//! verified against the *real* Konsole files:
//!
//! * `Breeze.colorscheme`      -> "Breeze": whole-struct equality.
//! * `Solarized.colorscheme`   -> "Solarized Dark": palette-slot exact,
//!    except slots 8 and 10 where Konsole's copy deviates from the official
//!    Solarized palette (see the test for both values).
//! * `SolarizedLight.colorscheme` -> "Solarized Light": palette-slot exact,
//!    no deviations.
//! * `Campbell.colorscheme`    -> "Campbell": palette-slot exact, except
//!    slot 8 where Konsole's copy deviates from Microsoft's Campbell.
//!
//! "Palette-slot exact" means background, foreground and all 16 ANSI slots
//! (plus the contrast default) must equal `parse_konsole(file)`, except at
//! explicitly listed deviation slots — where BOTH sides are pinned (our
//! upstream value and Konsole's value), so any change on either side fails
//! the test and forces a conscious re-review. Attribution, cursor and
//! selection colours have no counterpart in Konsole files; they are pinned
//! to the built-in's documented upstream values instead.
//!
//! The reference directory can live in two layouts:
//!   * work dirs:   `<root>/.work/<dir>/crates/theme` -> `<root>/konsole/…`
//!   * canonical:   `<root>/crates/theme`             -> `<root>/konsole/…`
//! and both `data/color-schemes` and `src/color-schemes` spellings are tried.

use turtle_tty_theme::{Color, Theme, ThemeLibrary, DEFAULT_THEME_NAME};

/// Candidate directories that may contain the Konsole reference schemes.
fn konsole_scheme_dirs() -> Vec<std::path::PathBuf> {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs = Vec::new();
    for up in ["../../../../konsole", "../../../konsole", "../../konsole"] {
        for sub in ["data/color-schemes", "src/color-schemes"] {
            let dir = manifest.join(up).join(sub);
            if dir.is_dir() {
                dirs.push(dir);
            }
        }
    }
    dirs
}

fn read_reference(file: &str) -> Option<String> {
    for dir in konsole_scheme_dirs() {
        let path = dir.join(file);
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some(text);
        }
    }
    None
}

/// One documented deviation of a built-in from the Konsole copy of the same
/// scheme: (ANSI slot, reason, the built-in's upstream value, Konsole's
/// value). Both sides are asserted so neither can drift silently.
type Deviation = (usize, &'static str, Color, Color);

/// Asserts `builtin`'s palette equals the `parsed` Konsole scheme, except
/// at the explicitly listed `deviations`, where the built-in must carry the
/// exact upstream value and the parsed file must carry Konsole's value.
fn assert_konsole_palette(builtin: &Theme, parsed: &Theme, deviations: &[Deviation]) {
    assert_eq!(builtin.background, parsed.background, "background");
    assert_eq!(builtin.foreground, parsed.foreground, "foreground");
    assert_eq!(
        builtin.minimum_contrast, parsed.minimum_contrast,
        "minimum_contrast (built-ins and Konsole imports both use 1.5)"
    );
    for slot in 0..16usize {
        match deviations.iter().find(|(s, _, _, _)| *s == slot) {
            None => {
                assert_eq!(
                    builtin.ansi.get(slot),
                    parsed.ansi.get(slot),
                    "ansi slot {slot} differs from the Konsole file"
                );
            }
            Some((_, reason, ours, konsoles)) => {
                assert_eq!(
                    builtin.ansi.get(slot),
                    Some(ours),
                    "ansi slot {slot}: built-in must keep its upstream value ({reason})"
                );
                assert_eq!(
                    parsed.ansi.get(slot),
                    Some(konsoles),
                    "ansi slot {slot}: Konsole reference changed ({reason}); re-review the built-in"
                );
            }
        }
    }
}

#[test]
fn builtin_count_and_shape() {
    let lib = ThemeLibrary::load(std::path::Path::new(""));
    let names = lib.names();
    assert_eq!(
        names.len(),
        17,
        "exactly 17 built-ins expected, got {names:?}"
    );
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 17, "names must be unique: {names:?}");

    for name in &names {
        let theme = lib
            .get(name)
            .unwrap_or_else(|| panic!("theme {name} missing"));
        assert!(
            theme.source.is_some(),
            "{name}: built-ins must carry a source"
        );
        assert!(
            theme
                .source
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            "{name}: empty source"
        );
        assert!(
            (theme.minimum_contrast - 1.5).abs() < f32::EPSILON,
            "{name}: minimum_contrast must be 1.5"
        );
        assert_eq!(theme.ansi.len(), 16, "{name}: 16 ansi slots expected");
        assert!(!theme.name.is_empty());
    }
}

#[test]
fn every_builtin_roundtrips_through_toml() {
    let lib = ThemeLibrary::load(std::path::Path::new(""));
    for name in lib.names() {
        let theme = lib.get(&name).expect("name from names() must resolve");
        let again = Theme::from_toml_str(&theme.to_toml())
            .unwrap_or_else(|e| panic!("{name}: to_toml output does not parse: {e}"));
        assert_eq!(again, *theme, "{name}: round-trip must be identity");
    }
}

#[test]
fn default_theme_is_breeze() {
    let lib = ThemeLibrary::load(std::path::Path::new(""));
    assert_eq!(lib.default().name, "Breeze");
    assert_eq!(DEFAULT_THEME_NAME, "Breeze");
    assert_eq!(lib.get("bREEZE").map(|t| t.name.as_str()), Some("Breeze"));
}

#[test]
fn breeze_matches_konsole_reference() {
    let Some(text) = read_reference("Breeze.colorscheme") else {
        eprintln!("NOTE: Konsole reference dir not found; skipping exact Breeze comparison");
        return;
    };
    let expected = Theme::parse_konsole(&text).expect("reference Breeze parses");
    let lib = ThemeLibrary::load(std::path::Path::new(""));
    let builtin = lib.get("Breeze").expect("Breeze built-in");
    assert_eq!(
        builtin, &expected,
        "built-in Breeze must equal parse_konsole(Breeze.colorscheme)"
    );
}

#[test]
fn solarized_dark_matches_konsole_reference_except_upstream_slots() {
    let Some(text) = read_reference("Solarized.colorscheme") else {
        eprintln!("NOTE: Konsole reference dir not found; skipping Solarized Dark comparison");
        return;
    };
    let parsed = Theme::parse_konsole(&text).expect("reference Solarized parses");
    // Konsole calls it just "Solarized"; the built-in carries the
    // conventional product name "Solarized Dark".
    assert_eq!(parsed.name, "Solarized");

    let lib = ThemeLibrary::load(std::path::Path::new(""));
    let builtin = lib.get("Solarized Dark").expect("Solarized Dark built-in");

    // Two slots where Konsole's copy deviates from the official Solarized
    // palette (ethanschoonover.com, MIT; the canonical X resources list
    // `*color8: #002b36` (base03) and `*color10: #586e75` (base01)):
    //
    // slot 8 (bright black): Konsole #6a7779 — not a Solarized base colour
    //                        at all; ours is base03 #002b36 per upstream.
    // slot 10 (bright green): Konsole #859900 — a duplicate of the *normal*
    //                        green; ours is base01 #586e75 per upstream.
    let deviations: [Deviation; 2] = [
        (
            8,
            "upstream base03",
            Color::rgb(0x00, 0x2b, 0x36),
            Color::rgb(106, 119, 121),
        ),
        (
            10,
            "upstream base01",
            Color::rgb(0x58, 0x6e, 0x75),
            Color::rgb(133, 153, 0),
        ),
    ];
    assert_konsole_palette(builtin, &parsed, &deviations);

    // No Konsole counterpart; pinned to the common Solarized terminal ports.
    assert_eq!(
        builtin.cursor,
        Some(Color::rgb(0x93, 0xa1, 0xa1)),
        "cursor (base1)"
    );
    assert_eq!(
        builtin.selection_background,
        Some(Color::rgb(0x07, 0x36, 0x42)),
        "selection (base02)"
    );
}

#[test]
fn solarized_light_matches_konsole_reference() {
    let Some(text) = read_reference("SolarizedLight.colorscheme") else {
        eprintln!("NOTE: Konsole reference dir not found; skipping Solarized Light comparison");
        return;
    };
    let parsed = Theme::parse_konsole(&text).expect("reference Solarized Light parses");
    assert_eq!(parsed.name, "Solarized Light");

    let lib = ThemeLibrary::load(std::path::Path::new(""));
    let builtin = lib
        .get("Solarized Light")
        .expect("Solarized Light built-in");
    // Konsole's light copy carries the canonical intense values, so every
    // colour slot matches the built-in with no deviations.
    assert_konsole_palette(builtin, &parsed, &[]);

    // No Konsole counterpart; pinned to the common Solarized terminal ports.
    assert_eq!(
        builtin.cursor,
        Some(Color::rgb(0x58, 0x6e, 0x75)),
        "cursor (base01)"
    );
    assert_eq!(
        builtin.selection_background,
        Some(Color::rgb(0xee, 0xe8, 0xd5)),
        "selection (base2)"
    );
}

#[test]
fn campbell_matches_konsole_reference_except_upstream_slot() {
    let Some(text) = read_reference("Campbell.colorscheme") else {
        eprintln!("NOTE: Konsole reference dir not found; skipping Campbell comparison");
        return;
    };
    let parsed = Theme::parse_konsole(&text).expect("reference Campbell parses");
    assert_eq!(parsed.name, "Campbell");

    let lib = ThemeLibrary::load(std::path::Path::new(""));
    let builtin = lib.get("Campbell").expect("Campbell built-in");

    // One slot where Konsole's copy deviates from Microsoft's Campbell
    // (microsoft/terminal, MIT; `Campbell.json` sets brightBlack #767676):
    //
    // slot 8 (bright black): Konsole #7c7c7c; ours is the upstream #767676.
    let deviations: [Deviation; 1] = [(
        8,
        "upstream brightBlack",
        Color::rgb(0x76, 0x76, 0x76),
        Color::rgb(124, 124, 124),
    )];
    assert_konsole_palette(builtin, &parsed, &deviations);

    // No Konsole counterpart; from Windows Terminal's Campbell scheme.
    assert_eq!(
        builtin.cursor,
        Some(Color::rgb(0xff, 0xff, 0xff)),
        "cursorColor"
    );
    assert_eq!(
        builtin.selection_background,
        Some(Color::rgb(0xff, 0xff, 0xff)),
        "selectionBackground"
    );
}
