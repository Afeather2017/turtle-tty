//! Minimal base64 for OSC 52 (clipboard). Standard alphabet, padding
//! optional, whitespace ignored; never panics.

const PAD: u8 = 0xFF;

#[inline]
pub(crate) fn value(b: u8) -> u8 {
    match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => PAD,
    }
}

/// Decodes base64 `text`, returning `None` if it is malformed or decodes to
/// more than `max` bytes.
pub(crate) fn decode(text: &str, max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    let mut padding = false;
    let mut pads = 0u32;
    for &b in text.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            padding = true;
            pads += 1;
            continue;
        }
        if padding {
            // Data after `=`: not base64.
            return None;
        }
        let v = value(b);
        if v == PAD {
            return None;
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            if out.len() > max {
                return None;
            }
        }
    }
    // More than two `=` characters, or a dangling single symbol, are malformed.
    if pads > 2 || bits >= 6 {
        return None;
    }
    Some(out)
}

/// Appends the base64 encoding of `data` to `out`.
pub(crate) fn encode(data: &[u8], out: &mut Vec<u8>) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63]);
        out.push(ALPHABET[(n >> 12) as usize & 63]);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63]);
        } else {
            out.push(b'=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63]);
        } else {
            out.push(b'=');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar", "你好"] {
            let mut enc = Vec::new();
            encode(text.as_bytes(), &mut enc);
            let enc = String::from_utf8(enc).unwrap();
            assert_eq!(
                decode(&enc, 1 << 20).as_deref(),
                Some(text.as_bytes()),
                "{text:?}"
            );
        }
        assert_eq!(encode_str("foobar"), "Zm9vYmFy");
        assert_eq!(encode_str("f"), "Zg==");
        assert_eq!(encode_str("fo"), "Zm8=");
    }

    fn encode_str(text: &str) -> String {
        let mut out = Vec::new();
        encode(text.as_bytes(), &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tolerates_and_rejects() {
        assert_eq!(
            decode("Zm9vYmFy", 100).as_deref(),
            Some(b"foobar".as_slice())
        );
        assert_eq!(
            decode("Zm9v\nYmFy\t", 100).as_deref(),
            Some(b"foobar".as_slice())
        );
        assert_eq!(decode("Zm9vYmF", 100).as_deref(), Some(b"fooba".as_slice()));
        assert_eq!(decode("", 100).as_deref(), Some(b"".as_slice()));
        assert_eq!(decode("====", 100), None, "more than two pads is malformed");
        assert_eq!(decode("Zm9v*", 100), None);
        assert_eq!(decode("Zg=", 100).as_deref(), Some(b"f".as_slice()));
        assert_eq!(decode("Zg=A", 100), None, "data after padding");
        assert_eq!(
            decode("Z", 100),
            None,
            "a single symbol is not a whole group"
        );
        assert_eq!(decode("Zg===", 100), None, "not a whole group");
        assert_eq!(decode("Zm9vYmFy", 3), None, "over the cap");
    }
}
