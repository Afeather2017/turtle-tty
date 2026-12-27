//! Search logical lines. The index records UTF-8 boundaries and real grid
//! coordinates together, including cells that carry combining characters.
use crate::Screen;
use regex::RegexBuilder;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchSpan {
    pub line: u64,
    pub cols: Range<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub spans: Vec<SearchSpan>,
}

impl Screen {
    pub fn search(
        &self,
        query: &str,
        case_sensitive: bool,
        regex: bool,
    ) -> Result<Vec<SearchHit>, regex::Error> {
        if query.is_empty() {
            return Ok(vec![]);
        }
        let escaped;
        let pattern = if regex {
            query
        } else {
            escaped = regex::escape(query);
            &escaped
        };
        let re = RegexBuilder::new(pattern)
            .case_insensitive(!case_sensitive)
            .build()?;
        let mut hits = Vec::new();
        let mut text = String::new();
        let mut map = Vec::new();
        let mut lines = self.lines_with_ids().peekable();
        while let Some((id, line)) = lines.next() {
            let cells = line.cells();
            let end = if line.wrapped() {
                cells.len()
            } else {
                cells
                    .iter()
                    .enumerate()
                    .rposition(|(i, c)| {
                        !matches!(c.ch, ' ' | '\0') || line.extra(i as u16).is_some()
                    })
                    .map_or(0, |i| i + 1)
            };
            for (i, c) in cells[..end].iter().enumerate() {
                if c.is_spacer() || c.ch == '\0' {
                    continue;
                }
                let col = i as u16;
                map.push((text.len(), id, col, col + 1 + u16::from(c.is_wide())));
                text.push(c.ch);
                if let Some(extra) = line.extra(col) {
                    text.push_str(extra)
                }
            }
            if line.wrapped() && lines.peek().is_some() {
                continue;
            }
            for m in re.find_iter(&text).filter(|m| !m.is_empty()) {
                let start = map.partition_point(|p| p.0 <= m.start()) - 1;
                let end = map.partition_point(|p| p.0 < m.end());
                let mut spans: Vec<SearchSpan> = Vec::new();
                for &(_, line, x, y) in &map[start..end] {
                    if let Some(last) = spans.last_mut().filter(|p| p.line == line) {
                        last.cols.end = y;
                    } else {
                        spans.push(SearchSpan { line, cols: x..y });
                    }
                }
                hits.push(SearchHit { spans });
            }
            text.clear();
            map.clear();
        }
        Ok(hits)
    }

    pub fn reveal(&mut self, hit: &SearchHit) {
        let Some(first) = hit.spans.first() else {
            return;
        };
        if hit.spans.iter().all(|s| self.row_of_line(s.line).is_some()) {
            return;
        }
        let index = self.lines_with_ids().position(|(id, _)| id == first.line);
        if let Some(i) = index {
            let margin = (self.rows() as usize).saturating_sub(hit.spans.len()) / 2;
            self.scroll_offset = self.history_len().saturating_sub(i.saturating_sub(margin));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Terminal;
    #[test]
    fn unicode_offsets_and_regex() {
        let mut t = Terminal::new(22, 3, 20);
        t.feed("中e\u{301}文Ab.12".as_bytes(), &mut vec![]);
        let s = t.screen();
        assert_eq!(
            s.search("\u{301}文", false, false).unwrap()[0].spans[0].cols,
            2..5
        );
        assert_eq!(
            s.search(r"ab\.\d+", false, true).unwrap()[0].spans[0].cols,
            5..10
        );
        assert!(s.search("ab", true, false).unwrap().is_empty());
        assert!(s.search("[", true, true).is_err());
        assert!(s.search("^", true, true).unwrap().is_empty());
    }
    #[test]
    fn soft_wrap_and_scrollback() {
        let mut t = Terminal::new(6, 3, 20);
        t.feed(
            "abcd中文Z\r\nend\r\none\r\ntwo\r\nthree".as_bytes(),
            &mut vec![],
        );
        let s = t.screen_mut();
        let hits = s.search("中文Z", true, false).unwrap();
        assert_eq!(hits[0].spans[0].cols, 4..6);
        assert_eq!(hits[0].spans[1].cols, 0..3);
        assert!(s.search("Zend", true, false).unwrap().is_empty());
        s.reveal(&hits[0]);
        assert!(s.row_of_line(hits[0].spans[0].line).is_some());
    }
}
