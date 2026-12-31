//! Byte-to-character decoding: an incremental UTF-8 decoder for the hot path
//! and `encoding_rs` for the legacy encodings.

/// What a call to [`Utf8Decoder::next`] produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// A decoded scalar value.
    Char(u32),
    /// The sequence is incomplete; the bytes consumed so far are held back.
    Incomplete,
    /// A malformed sequence: emit U+FFFD.
    Invalid,
}

/// Incremental UTF-8 decoder.
///
/// Holds a partially decoded sequence across chunks: a truncated sequence at
/// the end of a `feed()` is completed by the next call. Malformed input yields
/// [`Decoded::Invalid`] per maximal subpart (the WHATWG rule), never a panic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Utf8Decoder {
    /// Continuation bytes still expected (0 = between characters).
    need: u8,
    /// Accumulated code point.
    cp: u32,
    /// Allowed range of the first continuation byte (rejects overlong forms
    /// and surrogates early, as the WHATWG encoder requires).
    lo: u8,
    hi: u8,
}

impl Utf8Decoder {
    /// True while a truncated sequence is being held back.
    #[inline]
    pub fn pending(&self) -> bool {
        self.need != 0
    }

    /// Decodes the next character from the start of `bytes`.
    ///
    /// Returns the result and how many bytes were consumed. `0` means nothing
    /// was consumed: either the input ended inside a sequence (the state is
    /// kept) or the byte that ends a truncated sequence must be re-read as a
    /// new start. An empty input is `Incomplete`.
    #[inline]
    pub fn next(&mut self, bytes: &[u8]) -> (Decoded, usize) {
        let Some(&b) = bytes.first() else {
            return (Decoded::Incomplete, 0);
        };
        if self.need == 0 {
            match b {
                0x00..=0x7F => return (Decoded::Char(u32::from(b)), 1),
                0xC2..=0xDF => {
                    self.need = 1;
                    self.cp = u32::from(b & 0x1F);
                    self.lo = 0x80;
                    self.hi = 0xBF;
                }
                0xE0 => {
                    self.need = 2;
                    self.cp = 0;
                    self.lo = 0xA0;
                    self.hi = 0xBF;
                }
                0xE1..=0xEC | 0xEE..=0xEF => {
                    self.need = 2;
                    self.cp = u32::from(b & 0x0F);
                    self.lo = 0x80;
                    self.hi = 0xBF;
                }
                0xED => {
                    self.need = 2;
                    self.cp = 0xD;
                    self.lo = 0x80;
                    self.hi = 0x9F;
                }
                0xF0 => {
                    self.need = 3;
                    self.cp = 0;
                    self.lo = 0x90;
                    self.hi = 0xBF;
                }
                0xF1..=0xF3 => {
                    self.need = 3;
                    self.cp = u32::from(b & 0x07);
                    self.lo = 0x80;
                    self.hi = 0xBF;
                }
                0xF4 => {
                    self.need = 3;
                    self.cp = 4;
                    self.lo = 0x80;
                    self.hi = 0x8F;
                }
                // 0x80..=0xBF stray continuation, 0xC0/0xC1 overlong leads, 0xF5..=0xFF.
                _ => return (Decoded::Invalid, 1),
            }
            return (Decoded::Incomplete, 1);
        }
        if b < self.lo || b > self.hi {
            // Not a valid continuation: the sequence is truncated. This byte
            // is re-read as a new start by the caller.
            self.need = 0;
            return (Decoded::Invalid, 0);
        }
        // Only the first continuation byte is range-checked.
        self.lo = 0x80;
        self.hi = 0xBF;
        self.cp = (self.cp << 6) | u32::from(b & 0x3F);
        self.need -= 1;
        if self.need != 0 {
            return (Decoded::Incomplete, 1);
        }
        (Decoded::Char(self.cp), 1)
    }
}

/// Appends the decoded text of `bytes` to `out`.
///
/// The decoder keeps an incomplete multi-byte sequence across calls, so a
/// GBK or Big-5 character split between two chunks survives.
pub(crate) fn decode_chunk(dec: &mut encoding_rs::Decoder, bytes: &[u8], out: &mut String) {
    let mut read = 0;
    loop {
        let rest = &bytes[read..];
        if rest.is_empty() {
            return;
        }
        // `decode_to_string` never grows the String: give it the room it asks for.
        let max = dec
            .max_utf8_buffer_length(rest.len())
            .unwrap_or_else(|| rest.len() * 4);
        let spare = out.capacity() - out.len();
        out.reserve(max.saturating_sub(spare));
        let (result, used, _) = dec.decode_to_string(rest, out, false);
        read += used;
        match result {
            encoding_rs::CoderResult::InputEmpty => return,
            // Only possible if the estimate was too small: loop and reserve more.
            encoding_rs::CoderResult::OutputFull => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes `chunks` one after another, as `feed()` would, and finally
    /// flushes a sequence left incomplete by the end of the stream.
    fn run(chunks: &[&[u8]]) -> String {
        let mut d = Utf8Decoder::default();
        let mut s = String::new();
        for chunk in chunks {
            let mut i = 0;
            while i < chunk.len() {
                match d.next(&chunk[i..]) {
                    (Decoded::Char(c), n) => {
                        i += n;
                        s.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
                    }
                    // An incomplete sequence consumes its lead (or continuation)
                    // byte and carries over to the rest of the chunk; nothing is
                    // lost because `next` never asks the caller to stop early.
                    (Decoded::Incomplete, n) => i += n,
                    (Decoded::Invalid, n) => {
                        i += n;
                        s.push('\u{FFFD}');
                    }
                }
            }
        }
        if d.pending() {
            s.push('\u{FFFD}');
        }
        s
    }

    #[test]
    fn ascii_and_multibyte() {
        assert_eq!(run(&[b"ab\xE4\xB8\xAD"]), "ab中");
        assert_eq!(run(&[b"\xF0\x9F\x98\x80"]), "😀");
        assert_eq!(run(&[b"\xC2\xA3"]), "£");
    }

    #[test]
    fn split_across_every_boundary() {
        let bytes = "a中😀z".as_bytes();
        for cut in 0..=bytes.len() {
            let got = run(&[&bytes[..cut], &bytes[cut..]]);
            assert_eq!(got, "a中😀z", "cut at {cut}");
        }
        for cut1 in 0..=bytes.len() {
            for cut2 in cut1..=bytes.len() {
                assert_eq!(
                    run(&[&bytes[..cut1], &bytes[cut1..cut2], &bytes[cut2..]]),
                    "a中😀z"
                );
            }
        }
    }

    #[test]
    fn malformed_follows_whatwg() {
        // The WHATWG replacement algorithm: one U+FFFD per maximal subpart,
        // and one per stray continuation byte.
        let cases: &[(&[u8], &str)] = &[
            (b"\x80", "\u{FFFD}"),
            (b"\xBF", "\u{FFFD}"),
            (b"\xC0\x80", "\u{FFFD}\u{FFFD}"),
            (b"\xC1\xBF", "\u{FFFD}\u{FFFD}"),
            (b"\xE0\x80\x80", "\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xF5\x80\x80\x80", "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xED\xA0\x80", "\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xED\xBF\xBF", "\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xF4\x90\x80\x80", "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xE1\x80", "\u{FFFD}"),
            (b"\xE1\x80\x41", "\u{FFFD}A"),
            (b"\xC2\x41", "\u{FFFD}A"),
            (b"\xE0\x41", "\u{FFFD}A"),
            (b"\xF0\x80\x80\x80", "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xF0\x8F\xBF\xBF", "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"),
            (b"\xF0\x90\x80\x41", "\u{FFFD}A"),
            (b"\xFF", "\u{FFFD}"),
            (b"\xFE", "\u{FFFD}"),
            (b"\xC2", "\u{FFFD}"),
            (b"a\xFFb", "a\u{FFFD}b"),
        ];
        for (input, want) in cases {
            // Same result whichever way the bytes are split into chunks.
            for cut in 0..=input.len() {
                assert_eq!(
                    run(&[&input[..cut], &input[cut..]]),
                    *want,
                    "{input:02x?} cut {cut}"
                );
            }
            assert_eq!(run(&[input]), *want, "{input:02x?}");
        }
        // A sequence truncated by the end of the stream yields one replacement.
        assert_eq!(run(&[b"\xE4\xB8"]), "\u{FFFD}");
    }

    #[test]
    fn truncated_lead_at_chunk_end_is_held() {
        let mut d = Utf8Decoder::default();
        assert_eq!(d.next(b"\xE4"), (Decoded::Incomplete, 1));
        assert!(d.pending());
        assert_eq!(d.next(b"\xB8"), (Decoded::Incomplete, 1));
        assert_eq!(d.next(b"\xAD"), (Decoded::Char(0x4E2D), 1));
        assert!(!d.pending());
        // ... and a non-continuation after a held lead produces one replacement.
        let mut d = Utf8Decoder::default();
        assert_eq!(d.next(b"\xE4"), (Decoded::Incomplete, 1));
        assert_eq!(d.next(b"x"), (Decoded::Invalid, 0));
        assert_eq!(d.next(b"x"), (Decoded::Char(u32::from(b'x')), 1));
    }
}
