use crate::Line;
use regex::Regex;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[expect(
    clippy::expect_used,
    reason = "The Unicode property pattern is a source constant."
)]
static PRESENTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Emoji_Presentation}").expect("valid emoji property"));

pub fn clusters(text: &str) -> impl Iterator<Item = &str> {
    text.graphemes(true)
}

fn emoji(text: &str) -> bool {
    text.contains(['\u{fe0f}','\u{20e3}']) || PRESENTATION.is_match(text)
        // Unicode 17 additions on older Unicode property tables.
        || text.chars().any(|ch|matches!(ch as u32,0x1fa8a|0x1fa8e|0x1fac8|0x1facd|0x1faea|0x1faef|0x1f6d8))
}

pub fn cluster_width(text: &str) -> u16 {
    if text.is_ascii() {
        return text.width().min(2) as u16;
    }
    if emoji(text) {
        2
    } else {
        text.width().min(2) as u16
    }
}

pub fn emoji_cell(line: &Line, col: u16) -> bool {
    let cell = line.get(col);
    cell.is_wide()
        && (emoji(cell.ch.encode_utf8(&mut [0; 4])) || line.extra(col).is_some_and(emoji))
}

/// Are these scalars part of the previous grapheme even across input packets?
pub(crate) fn extends(line: &Line, col: u16, ch: char) -> Option<u16> {
    let base = line.get(col);
    let mut text = base.ch.to_string();
    if let Some(extra) = line.extra(col) {
        text.push_str(extra)
    }
    text.push(ch);
    if clusters(&text).nth(1).is_none() {
        Some(cluster_width(&text))
    } else {
        None
    }
}
