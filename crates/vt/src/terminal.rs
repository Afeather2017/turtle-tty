//! The terminal: a [`Screen`] plus everything the parser needs.
//!
//! [`Terminal::feed`] is the hot path. For UTF-8 it decodes bytes itself,
//! printing runs of plain ASCII straight into the grid, and only falls back
//! to the general state machine in `parser.rs` for escapes, controls and
//! non-ASCII text.

use turtle_tty_model::{mark, Attrs, Cell, Color, Line, LineFlags, MAX_COLS};
use unicode_width::UnicodeWidthChar;

use crate::charset::Charsets;
use crate::decode::{decode_chunk, Decoded, Utf8Decoder};
use crate::events::{Event, Modes, MouseMode};
use crate::screen::Slot;
use crate::{CursorShape, Screen, Underline};

/// Byte encodings other than UTF-8 that the terminal can decode.
///
/// Only UTF-8 is decoded by the terminal's own incremental decoder; the
/// others go through `encoding_rs`, which also keeps a multi-byte character
/// that is split between two chunks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// UTF-8, the default.
    #[default]
    Utf8,
    /// GBK (CP936), what a Chinese Windows `sshd` tends to emit.
    Gbk,
    /// GB18030, a superset of GBK.
    Gb18030,
    /// Big5 (CP950).
    Big5,
    /// Shift_JIS (CP932).
    ShiftJis,
    /// ISO-8859-1.
    Latin1,
    /// Windows-1252.
    Windows1252,
}

impl Encoding {
    /// The encoding for a config or IANA name, case-insensitively: `"utf-8"`,
    /// `"gbk"`, `"gb18030"`, `"big5"`, `"shift_jis"`/`"sjis"`, `"latin1"`
    /// /`"iso-8859-1"`, `"windows-1252"`/`"cp1252"`.
    pub fn from_name(name: &str) -> Option<Encoding> {
        let key = name.trim().to_ascii_lowercase().replace(['-', '_'], "");
        Some(match key.as_str() {
            "utf8" | "" => Encoding::Utf8,
            "gbk" | "cp936" | "gb2312" | "936" => Encoding::Gbk,
            "gb18030" | "54936" => Encoding::Gb18030,
            "big5" | "cp950" | "950" => Encoding::Big5,
            "shiftjis" | "sjis" | "cp932" | "mskanji" | "932" => Encoding::ShiftJis,
            "latin1" | "iso88591" | "isolatin1" | "88591" | "28591" => Encoding::Latin1,
            "windows1252" | "cp1252" | "1252" => Encoding::Windows1252,
            _ => return None,
        })
    }

    /// Encode user input for the same peer as the output decoder.
    /// ASCII keys and VT sequences have the same representation in all
    /// supported encodings. Never transcode a binary mouse report.
    pub fn encode_input(self, bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
        use std::borrow::Cow;
        if self == Self::Utf8 || bytes.is_ascii() {
            return Cow::Borrowed(bytes);
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Cow::Borrowed(bytes);
        };
        let (encoded, _, _) = self.rs().encode(text);
        encoded
    }

    pub(crate) fn rs(self) -> &'static encoding_rs::Encoding {
        match self {
            Encoding::Utf8 => encoding_rs::UTF_8,
            Encoding::Gbk => encoding_rs::GBK,
            Encoding::Gb18030 => encoding_rs::GB18030,
            Encoding::Big5 => encoding_rs::BIG5,
            Encoding::ShiftJis => encoding_rs::SHIFT_JIS,
            Encoding::Latin1 => encoding_rs::WINDOWS_1252,
            Encoding::Windows1252 => encoding_rs::WINDOWS_1252,
        }
    }
}

/// The current SGR pen: what the next printed cell looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,
}

/// A cursor saved with DECSC (`ESC 7`, `CSI s`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedCursor {
    row: u16,
    col: u16,
    pending: bool,
    pen: Pen,
    origin: bool,
    autowrap: bool,
    charsets: Charsets,
}

/// Parser states, after the state diagram on `vt100.net`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
    /// Printing text.
    #[default]
    Ground,
    /// After `ESC`.
    Escape,
    /// After `ESC` and one or more intermediates.
    EscapeIntermediate,
    /// After `ESC [`.
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    /// A malformed CSI; swallowed up to its final byte.
    CsiIgnore,
    /// Collecting an OSC string.
    OscString,
    Image,
    ImageEscape,
    /// Application program command, possibly a Kitty graphics packet.
    Apc,
    ApcEscape,
    /// Inside a DCS: discarded up to ST.
    Dcs,
    /// Inside SOS, PM or an ignored APC: discarded up to ST.
    SosPmApc,
}

/// Upper bound on a parameter value (xterm's).
pub(crate) const MAX_PARAM: u32 = 65535;
/// Parameters kept per sequence; further ones are consumed but ignored.
pub(crate) const MAX_PARAMS: usize = 32;
/// Sub-parameters (after `:`) kept per parameter.
pub(crate) const MAX_SUBS: usize = 8;
/// Largest OSC body that is kept; a longer one is dropped when it ends.
pub(crate) const OSC_MAX: usize = 64 * 1024;
/// A synchronized-output frame ends by itself after this long.
pub(crate) const SYNC_TIMEOUT_MS: u64 = 150;
/// What `XTVERSION` reports.
pub const VERSION_TEXT: &str = "turtle-tty 0.1";

/// The parameters of the sequence being parsed.
///
/// `n == 0` means no parameter was given; every `get` then reads 0, which is
/// the default for the sequences that treat 0 as "omitted".
#[derive(Clone, Debug)]
pub(crate) struct Params {
    v: [u32; MAX_PARAMS],
    subs: [[u32; MAX_SUBS]; MAX_PARAMS],
    sub_n: [u8; MAX_PARAMS],
    n: usize,
    overflow: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params {
            v: [0; MAX_PARAMS],
            subs: [[0; MAX_SUBS]; MAX_PARAMS],
            sub_n: [0; MAX_PARAMS],
            n: 0,
            overflow: false,
        }
    }
}

impl Params {
    pub(crate) fn clear(&mut self) {
        self.n = 0;
        self.overflow = false;
    }

    #[inline]
    pub(crate) fn last(&self) -> usize {
        self.n.saturating_sub(1)
    }

    #[inline]
    pub(crate) fn begin(&mut self) {
        if self.n == 0 {
            self.n = 1;
            self.v[0] = 0;
            self.sub_n[0] = 0;
        }
    }

    pub(crate) fn digit(&mut self, d: u32) {
        self.begin();
        if self.overflow {
            return;
        }
        let i = self.last();
        if self.sub_n[i] == 0 {
            // Digits after a `:` belong to the sub-parameter only; the main
            // value keeps what it had (so `4:3` is param 4, sub 3).
            self.v[i] = (self.v[i] * 10 + d).min(MAX_PARAM);
        } else {
            let s = self.sub_n[i] as usize - 1;
            self.subs[i][s] = (self.subs[i][s] * 10 + d).min(MAX_PARAM);
        }
    }

    /// `;`: starts the next parameter.
    pub(crate) fn next(&mut self) {
        self.begin();
        if self.n < MAX_PARAMS {
            self.n += 1;
            self.v[self.last()] = 0;
            self.sub_n[self.last()] = 0;
        } else {
            self.overflow = true;
        }
    }

    /// `:`: starts a sub-parameter of the current parameter.
    pub(crate) fn colon(&mut self) {
        self.begin();
        let i = self.last();
        let n = self.sub_n[i];
        if (n as usize) < MAX_SUBS {
            self.sub_n[i] = n + 1;
            self.subs[i][n as usize] = 0;
        }
    }

    /// Parameter `i`, or 0 when it was omitted.
    #[inline]
    pub fn get(&self, i: usize) -> u32 {
        if i < self.n {
            self.v[i]
        } else {
            0
        }
    }

    /// Parameter `i`, or 1 when it was omitted or is 0.
    #[inline]
    pub fn one(&self, i: usize) -> u32 {
        self.get(i).max(1)
    }

    /// Number of parameters that were given.
    pub fn count(&self) -> usize {
        self.n
    }

    /// Sub-parameter `j` of parameter `i`.
    pub fn sub(&self, i: usize, j: usize) -> Option<u32> {
        if i < self.n && j < self.sub_n[i] as usize {
            Some(self.subs[i][j])
        } else {
            None
        }
    }

    /// Number of sub-parameters of parameter `i`.
    pub fn sub_count(&self, i: usize) -> usize {
        if i < self.n {
            self.sub_n[i] as usize
        } else {
            0
        }
    }
}

pub(crate) enum Decoder {
    Utf8(Utf8Decoder),
    Legacy(Box<encoding_rs::Decoder>),
}

impl Default for Decoder {
    fn default() -> Decoder {
        Decoder::Utf8(Utf8Decoder::default())
    }
}

const fn default_palette() -> [Color; 256] {
    let mut p = [Color::DEFAULT; 256];
    let base = [
        0x000000u32,
        0xcd0000,
        0x00cd00,
        0xcdcd00,
        0x0000ee,
        0xcd00cd,
        0x00cdcd,
        0xe5e5e5,
        0x7f7f7f,
        0xff0000,
        0x00ff00,
        0xffff00,
        0x5c5cff,
        0xff00ff,
        0x00ffff,
        0xffffff,
    ];
    let mut i = 0;
    while i < 16 {
        p[i] = Color::from_packed_rgb(base[i]);
        i += 1;
    }
    let levels = [0u32, 95, 135, 175, 215, 255];
    let mut r = 0;
    while r < 6 {
        let mut g = 0;
        while g < 6 {
            let mut b = 0;
            while b < 6 {
                p[16 + 36 * r + 6 * g + b] =
                    Color::rgb(levels[r] as u8, levels[g] as u8, levels[b] as u8);
                b += 1;
            }
            g += 1;
        }
        r += 1;
    }
    i = 0;
    while i < 24 {
        let v = (8 + 10 * i) as u8;
        p[232 + i] = Color::rgb(v, v, v);
        i += 1;
    }
    p
}

/// xterm's 256-colour palette.
pub const DEFAULT_PALETTE: [Color; 256] = default_palette();

/// A VT/ANSI terminal: a screen, the parser that fills it, and the modes that
/// decide what input to send back.
///
/// Must be fed from one thread at a time, but owns no thread affinity: it is
/// `Send`, so it can be moved between threads.
#[derive(Debug)]
pub struct Terminal {
    /// The screen this terminal writes to.
    pub(crate) screen: Screen,
    /// Parser state.
    pub(crate) state: State,
    pub(crate) images_enabled: bool,
    pub(crate) image: Option<crate::images::Payload>,
    pub(crate) kitty_upload: Option<crate::images::Upload>,
    pub(crate) params: Params,
    /// Private marker byte (`?`, `>`, `=`, `<`) or 0.
    pub(crate) private: u8,
    /// Intermediate bytes 0x20..=0x2F, in order.
    pub(crate) inter: [u8; 2],
    pub(crate) n_inter: u8,
    /// Body of the OSC string or bounded APC packet being collected.
    pub(crate) osc: Vec<u8>,
    pub(crate) osc_truncated: bool,
    /// The last OSC string ended with BEL rather than ST; replies use the same.
    pub(crate) osc_bel: bool,
    /// Replies to the application, handed to the caller of [`feed`](Self::feed).
    pub(crate) reply: Vec<u8>,
    /// Decoded text of a chunk in a legacy encoding.
    pub(crate) legacy_buf: String,
    pub(crate) decoder: Decoder,
    pub(crate) encoding: Encoding,
    /// The settable modes.
    pub(crate) modes: Modes,
    pub(crate) pen: Pen,
    /// Scroll region, inclusive, 0-based.
    pub(crate) top: u16,
    pub(crate) bottom: u16,
    /// Tab stops, as a bit per column.
    pub(crate) tabs: [u64; 16],
    /// Saved cursor per buffer: primary, alternate.
    pub(crate) saved: [SavedCursor; 2],
    pub(crate) charsets: Charsets,
    /// The cursor sits in the last column and the next printed character
    /// wraps to the next line first.
    pub(crate) pending_wrap: bool,
    /// The last graphic character printed, for REP.
    pub(crate) last_char: Option<char>,
    pub(crate) title: String,
    pub(crate) icon_title: String,
    pub(crate) title_stack: Vec<(String, String)>,
    pub(crate) events: Vec<Event>,
    /// When the synchronized-output frame started, at the first `tick` after
    /// it was requested.
    pub(crate) sync_since: Option<u64>,
    pub(crate) cell_px: (u16, u16),
    /// Default colours seeded from the theme by [`set_default_colors`](Self::set_default_colors).
    pub(crate) theme_fg: Option<Color>,
    pub(crate) theme_bg: Option<Color>,
    /// Default colours set by OSC 10/11; `None` while the theme's are in use.
    pub(crate) fg: Option<Color>,
    pub(crate) bg: Option<Color>,
    pub(crate) palette: [Color; 256],
}

/// One full-width store per cell. In x86-64 the C-layout Cell consists
/// of four u32 lanes, with the Unicode scalar in the first. Preserve
/// every other lane, including RGB and SGR attributes.
#[inline]
fn write_ascii(cells: &mut [Cell], bytes: &[u8], template: Cell) {
    debug_assert_eq!(cells.len(), bytes.len());
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{
            __m128i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_or_si128, _mm_setzero_si128,
            _mm_storeu_si128, _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi16,
            _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm_unpacklo_epi8,
        };
        const {
            assert!(std::mem::size_of::<Cell>() == 16 && std::mem::offset_of!(Cell, ch) == 0);
        }
        debug_assert_eq!(template.ch, '\0');
        // SAFETY: Cell has 16 initialised bytes with no padding. SSE2 is
        // baseline on x86-64. OR of an ASCII code with a zero scalar
        // produces a valid char and leaves the other three lanes intact.
        // Iterators bound every 16-byte unaligned store to its own Cell.
        unsafe {
            let attrs = _mm_loadu_si128(std::ptr::from_ref(&template).cast());
            if bytes.len() >= 16 && is_x86_feature_detected!("ssse3") {
                return expand_ascii_ssse3(cells, bytes, attrs);
            }
            // Expand four consecutive bytes to four cells with one source load.
            let (dst, dst_tail) = cells.as_chunks_mut::<4>();
            let (src, src_tail) = bytes.as_chunks::<4>();
            for (chunk, b) in dst.iter_mut().zip(src) {
                let word = i32::from_ne_bytes(*b);
                let lanes = _mm_cvtsi32_si128(word);
                let lanes = _mm_unpacklo_epi8(lanes, _mm_setzero_si128());
                let lanes = _mm_unpacklo_epi16(lanes, _mm_setzero_si128());
                let ptr = chunk.as_mut_ptr().cast::<__m128i>();
                let zero = _mm_setzero_si128();
                let lo = _mm_unpacklo_epi32(lanes, zero);
                let hi = _mm_unpackhi_epi32(lanes, zero);
                _mm_storeu_si128(ptr, _mm_or_si128(attrs, _mm_unpacklo_epi64(lo, zero)));
                _mm_storeu_si128(
                    ptr.add(1),
                    _mm_or_si128(attrs, _mm_unpackhi_epi64(lo, zero)),
                );
                _mm_storeu_si128(
                    ptr.add(2),
                    _mm_or_si128(attrs, _mm_unpacklo_epi64(hi, zero)),
                );
                _mm_storeu_si128(
                    ptr.add(3),
                    _mm_or_si128(attrs, _mm_unpackhi_epi64(hi, zero)),
                );
            }
            for (cell, &b) in dst_tail.iter_mut().zip(src_tail) {
                let value = _mm_or_si128(attrs, _mm_cvtsi32_si128(i32::from(b)));
                _mm_storeu_si128(std::ptr::from_mut(cell).cast(), value);
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (cell, &b) in cells.iter_mut().zip(bytes) {
        *cell = Cell {
            ch: char::from(b),
            ..template
        };
    }
}

/// Expand eight ASCII cells with one input load and eight byte shuffles.
/// The runtime feature check leaves the SSE2 fallback for older CPUs.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn expand_ascii_ssse3(cells: &mut [Cell], bytes: &[u8], attrs: std::arch::x86_64::__m128i) {
    use std::arch::x86_64::{
        __m128i, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_or_si128, _mm_set_epi32, _mm_shuffle_epi8,
        _mm_storeu_si128,
    };
    // SAFETY: as in write_ascii, the low byte of the scalar is the only
    // lane written on top of the zero-codepoint template.
    unsafe {
        let (dst, dst_tail) = cells.as_chunks_mut::<8>();
        let (src, src_tail) = bytes.as_chunks::<8>();
        for (chunk, b) in dst.iter_mut().zip(src) {
            let word = _mm_loadl_epi64(b.as_ptr().cast());
            let ptr = chunk.as_mut_ptr().cast::<__m128i>();
            for i in 0..8 {
                let mask = _mm_set_epi32(-1, -1, -1, -256 + i as i32);
                let ch = _mm_shuffle_epi8(word, mask);
                _mm_storeu_si128(ptr.add(i), _mm_or_si128(attrs, ch));
            }
        }
        for (cell, &b) in dst_tail.iter_mut().zip(src_tail) {
            let v = _mm_or_si128(attrs, _mm_cvtsi32_si128(b.into()));
            _mm_storeu_si128(std::ptr::from_mut(cell).cast(), v);
        }
    }
}

/// Number of consecutive printable ASCII bytes. Signed comparisons reject
/// non-ASCII at the same time as C0 controls. SSE2 is baseline on x86-64.
#[inline]
fn ascii_run(bytes: &[u8]) -> usize {
    let mut i = 0;
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{
            _mm_cmpeq_epi8, _mm_cmplt_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128,
            _mm_set1_epi8,
        };
        // SAFETY: each unaligned load stays within bytes, and every
        // x86-64 processor supports the SSE2 intrinsics used here.
        unsafe {
            while i + 16 <= bytes.len() {
                let v = _mm_loadu_si128(bytes.as_ptr().add(i).cast());
                let bad = _mm_or_si128(
                    _mm_cmplt_epi8(v, _mm_set1_epi8(32)),
                    _mm_cmpeq_epi8(v, _mm_set1_epi8(127)),
                );
                let mask = _mm_movemask_epi8(bad);
                if mask != 0 {
                    return i + mask.trailing_zeros() as usize;
                }
                i += 16;
            }
        }
    }
    while i < bytes.len() && (0x20..0x7f).contains(&bytes[i]) {
        i += 1;
    }
    i
}

impl Terminal {
    /// A terminal of `cols`×`rows` that keeps up to `history_lines`
    /// scrolled-off lines (`0` = no scrollback).
    pub fn new(cols: u16, rows: u16, history_lines: usize) -> Terminal {
        Terminal {
            screen: Screen::with_history(cols, rows, history_lines),
            state: State::Ground,
            images_enabled: false,
            image: None,
            kitty_upload: None,
            params: Params::default(),
            private: 0,
            inter: [0; 2],
            n_inter: 0,
            osc: Vec::new(),
            osc_truncated: false,
            osc_bel: false,
            reply: Vec::new(),
            legacy_buf: String::new(),
            decoder: Decoder::default(),
            encoding: Encoding::Utf8,
            modes: Modes::default(),
            pen: Pen::default(),
            top: 0,
            bottom: rows.max(1).saturating_sub(1),
            tabs: default_tabs(),
            saved: [SavedCursor::default(); 2],
            charsets: Charsets::default(),
            pending_wrap: false,
            last_char: None,
            title: String::new(),
            icon_title: String::new(),
            title_stack: Vec::new(),
            events: Vec::new(),
            sync_since: None,
            cell_px: (0, 0),
            theme_fg: None,
            theme_bg: None,
            fg: None,
            bg: None,
            palette: DEFAULT_PALETTE,
        }
    }

    // ---- driving -----------------------------------------------------------

    /// Decodes and applies `bytes` from the application; the terminal's
    /// replies (to DA, DSR, OSC queries, ...) are appended to `out`, for the
    /// caller to send back.
    ///
    /// Never panics, whatever the bytes are. A multi-byte character or escape
    /// sequence cut in half by the end of `bytes` is completed by the next
    /// call.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mut decoder = std::mem::take(&mut self.decoder);
        match &mut decoder {
            Decoder::Utf8(d) => self.feed_utf8(bytes, d),
            Decoder::Legacy(d) => {
                self.legacy_buf.clear();
                decode_chunk(d, bytes, &mut self.legacy_buf);
                let text = std::mem::take(&mut self.legacy_buf);
                let mut utf8 = Utf8Decoder::default();
                self.feed_utf8(text.as_bytes(), &mut utf8);
                self.legacy_buf = text;
            }
        }
        self.decoder = decoder;
        if !self.reply.is_empty() {
            out.extend_from_slice(&self.reply);
            self.reply.clear();
        }
    }

    /// Called once per frame. Ends a synchronized-output frame (`CSI ?2026 h`)
    /// that the application has not closed itself after 150 ms. `out` takes
    /// the same kind of replies as [`feed`](Self::feed).
    pub fn tick(&mut self, now_ms: u64, out: &mut Vec<u8>) {
        if self.screen.sync_active {
            let since = *self.sync_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= SYNC_TIMEOUT_MS {
                self.screen.set_sync_active(false);
            }
        } else {
            self.sync_since = None;
        }
        if !self.reply.is_empty() {
            out.extend_from_slice(&self.reply);
            self.reply.clear();
        }
    }

    /// The events collected since the last call.
    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Mutable access to the screen. Callers only change the scroll offset
    /// and the selection: the grid belongs to the parser.
    pub fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screen
    }

    /// The cursor of the active buffer.
    pub fn cursor(&self) -> crate::Cursor {
        self.screen.cursor()
    }

    /// The scroll region as `(top, bottom)` rows, inclusive and 0-based.
    pub fn margins(&self) -> (u16, u16) {
        (self.top, self.bottom)
    }

    /// Changes the grid size, keeping the cursor on the same character.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.max(1);
        if cols == self.screen.cols && rows == self.screen.rows {
            return;
        }
        let mut pending = self.pending_wrap;
        self.screen.resize_inner(cols, rows, &mut pending);
        self.pending_wrap = pending;
        self.top = 0;
        self.bottom = rows - 1;
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn icon_title(&self) -> &str {
        &self.icon_title
    }

    pub fn modes(&self) -> &Modes {
        &self.modes
    }

    /// The byte encoding used to decode the application's output.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Decodes the application's output with `encoding` instead of UTF-8.
    /// Switching also drops any half-decoded character of the old encoding.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        if encoding == self.encoding {
            return;
        }
        self.encoding = encoding;
        self.decoder = if encoding == Encoding::Utf8 {
            Decoder::Utf8(Utf8Decoder::default())
        } else {
            Decoder::Legacy(Box::new(encoding.rs().new_decoder_without_bom_handling()))
        };
    }

    /// Seeds the colours that OSC 10/11 queries report until the application
    /// sets its own. Call it whenever the theme changes.
    pub fn set_default_colors(&mut self, fg: Color, bg: Color) {
        self.theme_fg = Some(fg);
        self.theme_bg = Some(bg);
    }

    /// The size of a cell in pixels, for `CSI 14/16 t` replies.
    pub fn set_cell_pixel_size(&mut self, w: u16, h: u16) {
        self.cell_px = (w, h);
    }

    /// The current colour of palette slot `index`: changed by OSC 4, else
    /// from [`set_palette`](Self::set_palette), else xterm's default.
    pub fn palette_color(&self, index: u8) -> Color {
        self.palette[index as usize]
    }

    /// The current default foreground (`fg = true`) or background colour:
    /// what OSC 10/11 queries report. The application's OSC choice wins over
    /// the theme seed; with neither, the classic VGA defaults.
    pub(crate) fn default_color(&self, fg: bool) -> Color {
        let chosen = if fg {
            self.fg.or(self.theme_fg)
        } else {
            self.bg.or(self.theme_bg)
        };
        chosen.unwrap_or(if fg {
            Color::rgb(0xC0, 0xC0, 0xC0)
        } else {
            Color::rgb(0, 0, 0)
        })
    }

    /// Sets one palette slot, as the theme defines it. OSC 4 reports use it.
    pub fn set_palette_color(&mut self, index: u8, color: Color) {
        self.palette[index as usize] = color;
    }

    /// Sets the whole palette, as the theme defines it.
    pub fn set_palette(&mut self, palette: &[Color; 256]) {
        self.palette.copy_from_slice(palette);
    }

    /// Full reset (`ESC c`): modes, pen, character sets, tab stops, margins,
    /// cursor and both screens, including the scrollback.
    pub fn reset_full(&mut self) {
        let rows = self.screen.rows;
        self.state = State::Ground;
        self.params.clear();
        self.private = 0;
        self.n_inter = 0;
        self.image = None;
        self.kitty_upload = None;
        self.osc.clear();
        self.osc_truncated = false;
        self.decoder = Decoder::default();
        self.encoding = Encoding::Utf8;
        self.modes = Modes::default();
        self.pen = Pen::default();
        self.top = 0;
        self.bottom = rows - 1;
        self.tabs = default_tabs();
        self.saved = [SavedCursor::default(); 2];
        self.charsets.reset();
        self.pending_wrap = false;
        self.last_char = None;
        self.sync_since = None;
        self.screen.set_alternate(false);
        self.screen.clear_everything();
        self.screen.set_sync_active(false);
        self.screen.cursor = crate::Cursor {
            blinking: true,
            visible: true,
            ..Default::default()
        };
    }

    // ---- input encoding ----------------------------------------------------

    /// Encodes pasted text for the application: `\r\n` and `\n` become `\r`;
    /// when bracketed paste is on (mode 2004) the text is wrapped in
    /// `ESC [ 200 ~` ... `ESC [ 201 ~`.
    pub fn encode_paste(&self, text: &str, out: &mut Vec<u8>) {
        if self.modes.bracketed_paste {
            out.extend_from_slice(b"\x1b[200~");
        }
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                // `\r\n` collapses into a single `\r`.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(b'\r');
            } else if c == '\n' {
                // A bare `\n` becomes `\r` too.
                out.push(b'\r');
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        if self.modes.bracketed_paste {
            out.extend_from_slice(b"\x1b[201~");
        }
    }

    /// Encodes a mouse event for the application: `None` when the application
    /// did not request mouse reporting, or when the event does not belong to
    /// the requested mode, or when the coordinates do not fit the encoding.
    ///
    /// Preference order matches xterm: SGR (1006), urxvt (1015), UTF-8
    /// (1005), then the classic byte encoding.
    pub fn encode_mouse(&self, event: crate::MouseEvent) -> Option<Vec<u8>> {
        use crate::events::{MouseKind, MouseMode};
        // Which events the mode wants.
        match self.modes.mouse {
            MouseMode::None => return None,
            // Mode 9: button presses only, no wheel.
            MouseMode::X10 if event.kind != MouseKind::Down => return None,
            MouseMode::Normal
                if !matches!(
                    event.kind,
                    MouseKind::Down | MouseKind::Up | MouseKind::WheelUp | MouseKind::WheelDown
                ) =>
            {
                return None
            }
            // Mode 1002: motion only while a button is held.
            MouseMode::ButtonEvent if event.kind == MouseKind::Move && event.button >= 3 => {
                return None
            }
            _ => {}
        }
        let (cols, rows) = (u32::from(event.col) + 1, u32::from(event.row) + 1);
        // Button bits: 0..2 buttons, 3 release, 32 motion, 64/65 wheel. SGR
        // reports the pressed button on release; the other encodings report
        // button state 3.
        let pressed = match event.kind {
            MouseKind::Down | MouseKind::Move | MouseKind::Up => event.button.min(3),
            MouseKind::WheelUp => 64,
            MouseKind::WheelDown => 65,
        };
        let mut b = match event.kind {
            MouseKind::Up if !self.modes.sgr_mouse => 3,
            _ => pressed,
        };
        if event.kind == MouseKind::Move {
            b += 32;
        }
        if event.mods.shift {
            b += 4;
        }
        if event.mods.alt {
            b += 8;
        }
        if event.mods.ctrl {
            b += 16;
        }
        // In the non-SGR encodings a release reports button state 3 with the
        // modifier bits kept; SGR reports the pressed button with `m`.
        let mut out = Vec::with_capacity(12);
        if self.modes.sgr_mouse {
            out.extend_from_slice(b"\x1b[<");
            self.push_decimal_into(&mut out, u32::from(b));
            out.push(b';');
            self.push_decimal_into(&mut out, cols);
            out.push(b';');
            self.push_decimal_into(&mut out, rows);
            out.push(if event.kind == MouseKind::Up {
                b'm'
            } else {
                b'M'
            });
            return Some(out);
        }
        // For the non-SGR encodings a release already reports button state 3
        // plus the modifier bits (SGR returned above with the pressed button).
        let mut out = Vec::with_capacity(12);
        if self.modes.urxvt_mouse {
            out.push(0x1B);
            out.push(b'[');
            self.push_decimal_into(&mut out, u32::from(b) + 32);
            out.push(b';');
            self.push_decimal_into(&mut out, cols);
            out.push(b';');
            self.push_decimal_into(&mut out, rows);
            out.push(b'M');
            return Some(out);
        }
        if self.modes.utf8_mouse {
            if cols > 2015 || rows > 2015 {
                return None;
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice(b"\x1b[M");
            out.push(b + 32);
            // Mode 1005 encodes the 1-based coordinates as Unicode characters.
            out.extend_from_slice(char::from_u32(cols + 32)?.encode_utf8(&mut buf).as_bytes());
            out.extend_from_slice(char::from_u32(rows + 32)?.encode_utf8(&mut buf).as_bytes());
            return Some(out);
        }
        if cols <= 223 && rows <= 223 {
            let b = if self.modes.mouse == MouseMode::X10 {
                event.button.min(3)
            } else {
                b
            };
            out.extend_from_slice(b"\x1b[M");
            out.push(b + 32);
            out.push(cols as u8 + 32);
            out.push(rows as u8 + 32);
            return Some(out);
        }
        None
    }

    /// Encodes a focus change for the application: `None` when mode 1004 is off.
    pub fn encode_focus(&self, focused: bool) -> Option<Vec<u8>> {
        if !self.modes.focus_events {
            return None;
        }
        Some(if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        })
    }

    /// The reply to an OSC 52 clipboard query: `52;c;<base64>` with the same
    /// terminator style the query used. The caller decides what the
    /// application may see.
    pub fn encode_clipboard_reply(&self, data: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b]52;c;");
        crate::base64::encode(data, out);
        if self.osc_bel {
            out.push(0x07);
        } else {
            out.extend_from_slice(b"\x1b\\");
        }
    }

    // ---- feeding -----------------------------------------------------------

    pub(crate) fn feed_utf8(&mut self, bytes: &[u8], dec: &mut Utf8Decoder) {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if self.state == State::Ground && !dec.pending() {
                if (0x20..0x7F).contains(&b) {
                    // The hot path: a run of plain ASCII with no character set
                    // in the way goes straight into the grid.
                    if self.charsets.is_plain() {
                        let n = ascii_run(&bytes[i..]);
                        self.print_ascii(&bytes[i..i + n]);
                        i += n;
                    } else {
                        i += 1;
                        let ch = self.charsets.map(b as char);
                        self.print(ch);
                    }
                    continue;
                }
                // Contiguous basic Han ideographs have a known width and a
                // three-byte encoding. Stop at controls, chunk boundaries,
                // malformed bytes or a full line and let the normal decoder
                // handle any remaining bytes, including partial sequences.
                if (0xe4..=0xe9).contains(&b)
                    && self.charsets.is_plain()
                    && !self.pending_wrap
                    && !self.modes.insert_mode
                {
                    let used = self.print_han(&bytes[i..]);
                    if used != 0 {
                        i += used;
                        continue;
                    }
                }
                // Plain C0 controls execute directly. ESC (0x1B) belongs to
                // the state machine, even in the ground state.
                if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                    i += 2;
                    self.screen.cursor.col = 0;
                    if self.charsets.is_plain() && !self.modes.insert_mode && i < bytes.len() {
                        let n = ascii_run(&bytes[i..]);
                        if !self.append_plain_rows(&bytes[i..i + n]) {
                            self.index_for_write(n.min(self.screen.cols as usize) as u16);
                            self.print_ascii(&bytes[i..i + n]);
                        }
                        i += n;
                    } else {
                        self.index();
                    }
                    continue;
                }
                if b < 0x20 && b != 0x1B {
                    i += 1;
                    self.control(b);
                    continue;
                }
                if b == 0x7F {
                    i += 1;
                    continue;
                }
            }
            // Inside an ASCII image payload accept the 8-bit ST spelling too.
            if !dec.pending()
                && b == 0x9c
                && matches!(self.state, State::Image | State::Apc | State::SosPmApc)
            {
                self.process_char(0x9c);
                i += 1;
                continue;
            }
            if !dec.pending() && b < 0x80 {
                i += 1;
                self.process_char(u32::from(b));
                continue;
            }
            let (got, used) = dec.next(&bytes[i..]);
            match got {
                Decoded::Char(c) => {
                    i += used;
                    self.process_char(c);
                }
                Decoded::Invalid => {
                    i += used;
                    self.process_char(0xFFFD);
                }
                // The sequence continues within this chunk (or the chunk ends);
                // the decoder keeps its state either way.
                Decoded::Incomplete => i += used,
            }
        }
    }

    /// Writes a run of U+4E00..=U+9FFF without crossing a row boundary.
    fn print_han(&mut self, bytes: &[u8]) -> usize {
        let start = self.screen.cursor.col as usize;
        let cols = self.screen.cols as usize;
        let room = cols.saturating_sub(start) / 2;
        if room == 0 || bytes.len() < 3 {
            return 0;
        }
        let line = &mut self.screen.lines[self.screen.cursor.row as usize].line;
        if line.has_extras() {
            return 0;
        }
        let cells = line.cells_mut();
        let pen = self.pen;
        let spacer = Cell::new('\0', pen.fg, pen.bg, pen.attrs.union(Attrs::SPACER));
        let mut end = start;
        for triplet in bytes.as_chunks::<3>().0.iter().take(room) {
            let (a, b, c) = (triplet[0], triplet[1], triplet[2]);
            if !(0xe4..=0xe9).contains(&a)
                || b & 0xc0 != 0x80
                || c & 0xc0 != 0x80
                || (a == 0xe4 && b < 0xb8)
            {
                break;
            }
            let cp = (u32::from(a & 15) << 12) | (u32::from(b & 63) << 6) | u32::from(c & 63);
            let Some(ch) = char::from_u32(cp) else { break };
            cells[end] = Cell::new(ch, pen.fg, pen.bg, pen.attrs.union(Attrs::WIDE));
            cells[end + 1] = spacer;
            end += 2;
        }
        if end == start {
            return 0;
        }
        if start != 0 && cells[start - 1].is_wide() {
            cells[start - 1].clear_char();
        }
        if end < cols && cells[end].is_spacer() {
            cells[end].clear_char();
        }
        self.last_char = Some(cells[end - 2].ch);
        self.screen
            .touch_images(self.screen.cursor.row, start as u16..end as u16);
        self.pending_wrap = end == cols;
        self.screen.cursor.col = end.min(cols - 1) as u16;
        (end - start) / 2 * 3
    }

    /// Prints a run of ASCII characters (0x20..=0x7E).
    ///
    /// The bulk path: whole runs are filled with one slice write, and a wide
    /// character straddling either end of the run is repaired afterwards. Nothing
    /// inside the run can be left half-overwritten, because every cell in it
    /// becomes a pen cell.
    #[inline]
    pub(crate) fn print_ascii(&mut self, s: &[u8]) {
        if s.is_empty() {
            return;
        }
        let cols = self.screen.cols as usize;
        let pen = self.pen;
        let autowrap = self.modes.autowrap;
        let insert = self.modes.insert_mode;
        let last = s[s.len() - 1] as char;
        let mut s = s;
        let mut row = (self.screen.cursor.row as usize).min(self.screen.lines.len() - 1);
        let mut col = (self.screen.cursor.col as usize).min(cols - 1);
        let mut pending = self.pending_wrap;
        while !s.is_empty() {
            // Slow path for the odd states: insert mode and a wrap pending
            // with autowrap off (each char then overwrites the last column).
            if insert || (pending && !autowrap) {
                self.screen.cursor.row = row as u16;
                self.screen.cursor.col = col as u16;
                self.pending_wrap = pending;
                let ch = s[0] as char;
                s = &s[1..];
                self.print(ch);
                row = self.screen.cursor.row as usize;
                col = self.screen.cursor.col as usize;
                pending = self.pending_wrap;
                continue;
            }
            if pending {
                let mut r = row as u16;
                let mut c = col as u16;
                self.wrap_for_write(&mut r, &mut c, s.len().min(cols) as u16);
                row = r as usize;
                col = c as usize;
                pending = false;
                continue;
            }
            // How much fits on this row. The run may include the last
            // column; reaching it sets the wrap-pending flag.
            let n = (cols - col).min(s.len());
            self.screen
                .touch_images(row as u16, col as u16..(col + n) as u16);
            let line = &mut self.screen.lines[row].line;
            if col > 0 && line.has_extras() && line.get(col as u16).is_spacer() {
                line.set_extra(col as u16 - 1, None);
            }
            {
                let cells = line.cells_mut();
                write_ascii(
                    &mut cells[col..col + n],
                    &s[..n],
                    Cell::new('\0', pen.fg, pen.bg, pen.attrs),
                );
                // A wide character whose second half lies just before the run,
                // or whose first half sits just after it, is repaired here.
                if col > 0 && cells[col - 1].is_wide() {
                    cells[col - 1].clear_char();
                }
                if col + n < cols && cells[col + n].is_spacer() {
                    cells[col + n].clear_char();
                }
            }
            // Filling replaced the base characters: their zero-width extras
            // must go. Extras are rare, so the check is on the fast path and
            // the work is not.
            if line.has_extras() {
                for c in col as u16..(col + n) as u16 {
                    line.set_extra(c, None);
                }
            }
            col += n;
            s = &s[n..];
            if col == cols {
                col = cols - 1;
                pending = true;
            }
        }
        self.screen.cursor.row = row as u16;
        self.screen.cursor.col = col as u16;
        self.pending_wrap = pending;
        self.last_char = Some(last);
    }

    /// Append a printable ASCII record after CRLF when the screen and
    /// scrollback rings are full. Move all rows in one rotation, then
    /// overwrite the recycled rows directly. This common path has no
    /// insert, wide-cell repair, or per-character cursor work.
    #[inline]
    fn append_plain_rows(&mut self, bytes: &[u8]) -> bool {
        let screen = &mut self.screen;
        let cols = screen.cols as usize;
        let rows = screen.rows as usize;
        if bytes.is_empty()
            || !self.modes.autowrap
            || screen.cursor.row as usize + 1 != rows
            || screen.is_alternate()
            || screen.scroll_offset != 0
            || screen.history.len() != screen.history_cap
            || self.margins_at(self.screen.cursor.row) != (0, self.screen.rows - 1)
        {
            return false;
        }
        let screen = &mut self.screen;
        let n = bytes.len().div_ceil(cols);
        if n > rows || n > screen.history_cap {
            return false;
        }
        let cell = Cell::new('\0', self.pen.fg, self.pen.bg, self.pen.attrs);
        for (k, part) in bytes.chunks(cols).enumerate() {
            let id = screen.fresh_id();
            std::mem::swap(&mut screen.lines[k], &mut screen.history[k]);
            let slot = &mut screen.lines[k];
            slot.drop_images(&mut screen.images);
            slot.reuse_for_write(screen.cols, id, part.len() as u16);
            if k + 1 < n {
                slot.line.set_flags(LineFlags::WRAPPED);
            }
            write_ascii(&mut slot.line.cells_mut()[..part.len()], part, cell);
        }
        screen.lines.rotate_left(n);
        screen.history.rotate_left(n);
        screen.scroll_delta = screen.scroll_delta.saturating_add(n as i32);
        let col = bytes.len() - (n - 1) * cols;
        screen.cursor.col = col.min(cols - 1) as u16;
        self.pending_wrap = col == cols;
        self.last_char = Some(bytes[bytes.len() - 1] as char);
        true
    }

    /// Prints one graphic character.
    pub(crate) fn print(&mut self, ch: char) {
        let cols = self.screen.cols;
        let Some(width) = ch.width() else { return };
        let w = if width == 0 {
            0
        } else {
            crate::cluster_width(ch.encode_utf8(&mut [0; 4]))
        };
        let row = self.screen.cursor.row.min(self.screen.rows - 1);
        let col = self.screen.cursor.col.min(cols - 1);
        if !ch.is_ascii() && self.extend_cluster(row, col, ch) {
            return;
        }
        if w > cols {
            return;
        }
        if w == 0 {
            self.combine(ch);
            return;
        }
        self.write_graphic(ch, w);
    }

    fn write_graphic(&mut self, ch: char, w: u16) {
        let cols = self.screen.cols;
        let mut row = self.screen.cursor.row.min(self.screen.rows - 1);
        let mut col = self.screen.cursor.col.min(cols - 1);
        if self.pending_wrap {
            if self.modes.autowrap {
                self.wrap(&mut row, &mut col);
            } else {
                self.pending_wrap = false;
                if w == 2 {
                    return; // dropped: a wide character cannot fit in the last column
                }
            }
        } else if col + w > cols {
            if !self.modes.autowrap {
                return; // dropped
            }
            self.wrap(&mut row, &mut col);
        }
        self.pending_wrap = false;
        self.last_char = Some(ch);
        self.screen.touch_images(
            row,
            col..if self.modes.insert_mode {
                cols
            } else {
                col + w
            },
        );
        let pen = self.pen;
        let fill = self.erase_cell();
        if let Some(line) = self.screen.live_line_mut(row) {
            if col > 0 && line.has_extras() && line.get(col).is_spacer() {
                line.set_extra(col - 1, None);
            }
            if self.modes.insert_mode {
                line.insert_cells(col, w, fill);
            }
            {
                let cells = line.cells_mut();
                // Repair wide characters cut by this write, then write the
                // cell(s) directly: no per-write bookkeeping.
                if cells[col as usize].is_spacer() {
                    // The first half sits just before the write.
                    if col > 0 {
                        cells[col as usize - 1].clear_char();
                    }
                    cells[col as usize].clear_char();
                } else if cells[col as usize].is_wide() && w == 1 && col as usize + 1 < cells.len()
                {
                    // The second half sits just after the write.
                    cells[col as usize + 1].clear_char();
                }
                if w == 2 {
                    // A wide character starting at col+1 loses its spacer at col+2.
                    if col as usize + 2 < cells.len() && cells[col as usize + 1].is_wide() {
                        cells[col as usize + 2].clear_char();
                    }
                    cells[col as usize] =
                        Cell::new(ch, pen.fg, pen.bg, pen.attrs.union(Attrs::WIDE));
                    cells[col as usize + 1] =
                        Cell::new('\0', pen.fg, pen.bg, pen.attrs.union(Attrs::SPACER));
                } else {
                    cells[col as usize] = Cell::new(ch, pen.fg, pen.bg, pen.attrs);
                }
            }
            // The write replaced base characters: their extras must go.
            if line.has_extras() {
                line.set_extra(col, None);
                if w == 2 {
                    line.set_extra(col + 1, None);
                }
            }
        }
        col += w;
        if col >= cols {
            col = cols - 1;
            self.pending_wrap = true;
        }
        self.screen.cursor.row = row;
        self.screen.cursor.col = col;
    }

    // Keep the lead and its tail together. VS16 can promote a narrow
    // symbol after it was already published, even at the right margin.
    fn extend_cluster(&mut self, row: u16, col: u16, ch: char) -> bool {
        let line = self.screen.live_line(row);
        let Some(mut x) = (if self.pending_wrap {
            Some(col)
        } else {
            col.checked_sub(1)
        }) else {
            return false;
        };
        if x > 0 && line.get(x).is_spacer() {
            x -= 1;
        }
        let base = line.get(x);
        if base.ch.is_ascii() && ch != '\u{fe0f}' && ch != '\u{20e3}' && !line.has_extras() {
            return false;
        }
        let Some(width) = crate::grapheme::extends(line, x, ch) else {
            return false;
        };
        if !base.is_wide() && width == 2 && self.screen.cols >= 2 {
            let tail = line.extra(x).unwrap_or("").to_owned();
            let Some(line) = self.screen.live_line_mut(row) else {
                return false;
            };
            line.write(x, Cell::BLANK);
            self.screen.cursor.col = x;
            self.pending_wrap = false;
            if x + 1 == self.screen.cols && !self.modes.autowrap {
                self.screen.cursor.col -= 1;
            }
            let insert = self.modes.insert_mode;
            self.modes.insert_mode = false;
            self.write_graphic(base.ch, 2);
            self.modes.insert_mode = insert;
            for mark in tail.chars() {
                self.combine(mark);
            }
        }
        self.combine(ch);
        true
    }

    /// Attaches a zero-width character to the cell before the cursor.
    pub(crate) fn combine(&mut self, ch: char) {
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let target = if self.pending_wrap {
            Some((row, col))
        } else if col > 0 {
            Some((row, col - 1))
        } else if row > 0 && self.screen.lines[row as usize - 1].line.wrapped() {
            let above = &self.screen.lines[row as usize - 1].line;
            (0..above.len())
                .rev()
                .find(|&c| !above.get(c).is_blank() && !above.get(c).is_spacer())
                .map(|c| (row - 1, c))
        } else {
            None
        };
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        if let Some((r, c)) = target {
            self.screen.touch_images(r, c..c + 1);
            if let Some(line) = self.screen.live_line_mut(r) {
                // After a wide character the base is its first half.
                let c = if c > 0 && line.get(c).is_spacer() {
                    c - 1
                } else {
                    c
                };
                line.push_extra(c, text);
            }
        }
        self.last_char = Some(ch);
    }

    /// Carries the cursor to the start of the next row, scrolling if needed,
    /// and marks the line as continued.
    pub(crate) fn wrap(&mut self, row: &mut u16, col: &mut u16) {
        self.wrap_for_write(row, col, 0);
    }

    #[inline]
    fn wrap_for_write(&mut self, row: &mut u16, col: &mut u16, overwrite: u16) {
        if let Some(line) = self.screen.live_line_mut(*row) {
            line.set_wrapped(true);
        }
        let (top, bottom) = self.margins_at(*row);
        self.pending_wrap = false;
        *col = 0;
        if *row == bottom {
            self.scroll_for_write(top, bottom, 1, overwrite);
        } else if *row + 1 < self.screen.rows {
            *row += 1;
        }
    }

    // ---- C0 and cursor movement -------------------------------------------

    /// A C0 control character in the ground state (except ESC).
    pub(crate) fn control(&mut self, b: u8) {
        match b {
            0x07 => self.events.push(Event::Bell),
            0x08 => self.cursor_left(1),
            0x09 => self.tab_forward(1),
            0x0A..=0x0C => {
                self.index();
                if self.modes.linefeed_newline {
                    self.screen.cursor.col = 0;
                }
            }
            0x0D => {
                self.screen.cursor.col = 0;
                self.pending_wrap = false;
            }
            0x0E => self.charsets.shift(1),
            0x0F => self.charsets.shift(0),
            _ => {}
        }
    }

    /// IND, LF: down one row, scrolling the region if at its bottom.
    pub(crate) fn index(&mut self) {
        self.index_for_write(0);
    }

    #[inline]
    fn index_for_write(&mut self, overwrite: u16) {
        let row = self.screen.cursor.row;
        let (top, bottom) = self.margins_at(row);
        self.pending_wrap = false;
        if row == bottom {
            self.scroll_for_write(top, bottom, 1, overwrite);
        } else if row + 1 < self.screen.rows {
            self.screen.cursor.row = row + 1;
        }
    }

    /// RI: up one row, scrolling the region down if at its top.
    pub(crate) fn reverse_index(&mut self) {
        let row = self.screen.cursor.row;
        let (top, bottom) = self.margins_at(row);
        self.pending_wrap = false;
        if row == top {
            self.scroll_down(top, bottom, 1);
        } else if row > 0 {
            self.screen.cursor.row = row - 1;
        }
    }

    /// The scroll region that governs a row: the margins when the row is
    /// inside them, the whole screen otherwise.
    pub(crate) fn margins_at(&self, row: u16) -> (u16, u16) {
        if row >= self.top && row <= self.bottom {
            (self.top, self.bottom)
        } else {
            (0, self.screen.rows - 1)
        }
    }

    pub(crate) fn move_to(&mut self, row: u16, col: u16) {
        self.screen.cursor.row = row.min(self.screen.rows - 1);
        self.screen.cursor.col = col.min(self.screen.cols - 1);
        self.pending_wrap = false;
    }

    pub(crate) fn cursor_up(&mut self, n: u32) {
        let row = self.screen.cursor.row;
        let limit = if row >= self.top { self.top } else { 0 };
        let n = n.min(u32::from(row));
        self.move_to(
            row.saturating_sub(n as u16).max(limit),
            self.screen.cursor.col,
        );
    }

    pub(crate) fn cursor_down(&mut self, n: u32) {
        let row = self.screen.cursor.row;
        let limit = if row <= self.bottom {
            self.bottom
        } else {
            self.screen.rows - 1
        };
        let n = n.min(u32::from(limit.saturating_sub(row)));
        self.move_to(row + n as u16, self.screen.cursor.col);
    }

    pub(crate) fn cursor_right(&mut self, n: u32) {
        let col = self.screen.cursor.col;
        let n = n.min(u32::from(self.screen.cols - 1 - col));
        let mut end = col + n as u16;
        let line = self.screen.live_line(self.screen.cursor.row);
        if end > 0 && line.get(end).is_spacer() && crate::emoji_cell(line, end - 1) {
            end = (end + 1).min(self.screen.cols - 1);
        }
        self.move_to(self.screen.cursor.row, end);
    }

    pub(crate) fn cursor_left(&mut self, n: u32) {
        let col = self.screen.cursor.col;
        // Preserve column addressing for CJK redraws. Never stop inside an emoji.
        let mut end = col.saturating_sub(n as u16);
        let line = self.screen.live_line(self.screen.cursor.row);
        if end > 0 && line.get(end).is_spacer() && crate::emoji_cell(line, end - 1) {
            end -= 1;
        }
        self.move_to(self.screen.cursor.row, end);
    }

    /// CUP/HVP with 1-based addresses; 0 means 1. In origin mode the row is
    /// relative to the top margin and both are clamped to the region.
    pub(crate) fn cup(&mut self, row: u32, col: u32) {
        let rows = u32::from(self.screen.rows);
        let cols = u32::from(self.screen.cols);
        let (top, bottom) = (u32::from(self.top), u32::from(self.bottom));
        let c = col.saturating_sub(1).min(cols - 1);
        let r = row.saturating_sub(1);
        let r = if self.modes.origin_mode {
            (r + top).clamp(top, bottom)
        } else {
            r.min(rows - 1)
        };
        self.move_to(r as u16, c as u16);
    }

    // ---- tabs --------------------------------------------------------------

    #[inline]
    pub(crate) fn tab_stop(&self, col: u16) -> bool {
        self.tabs[(col >> 6) as usize] & (1u64 << (col & 63)) != 0
    }

    pub(crate) fn set_tab_stop(&mut self, col: u16, on: bool) {
        if on {
            self.tabs[(col >> 6) as usize] |= 1u64 << (col & 63);
        } else {
            self.tabs[(col >> 6) as usize] &= !(1u64 << (col & 63));
        }
    }

    pub(crate) fn tab_forward(&mut self, n: u32) {
        let cols = self.screen.cols;
        let mut col = self.screen.cursor.col;
        for _ in 0..n.max(1) {
            let mut next = col + 1;
            while next < cols && !self.tab_stop(next) {
                next += 1;
            }
            if next >= cols {
                col = cols - 1;
                break;
            }
            col = next;
        }
        self.move_to(self.screen.cursor.row, col);
    }

    pub(crate) fn tab_back(&mut self, n: u32) {
        let mut col = self.screen.cursor.col;
        for _ in 0..n.max(1) {
            if col == 0 {
                break;
            }
            let mut prev = col - 1;
            while prev > 0 && !self.tab_stop(prev) {
                prev -= 1;
            }
            col = prev;
        }
        self.move_to(self.screen.cursor.row, col);
    }

    /// TBC: 0 at the cursor, 2 or 3 everywhere.
    pub(crate) fn clear_tabs(&mut self, mode: u32) {
        match mode {
            0 => {
                let col = self.screen.cursor.col;
                self.set_tab_stop(col, false);
            }
            2 | 3 => self.tabs = [0; 16],
            _ => {}
        }
    }

    // ---- scrolling ---------------------------------------------------------

    /// Scrolls rows `top..=bottom` up by `n`: the top rows leave, blank ones
    /// appear at the bottom. On the primary screen, rows that leave through
    /// the top of the screen go to the scrollback.
    pub(crate) fn scroll_up(&mut self, top: u16, bottom: u16, n: u16) {
        self.scroll_for_write(top, bottom, n, 0);
    }

    /// The ASCII bulk writer will immediately replace the first overwrite cells
    /// of the last row. Clear just the tail on a full-screen one-row scroll.
    #[inline]
    fn scroll_for_write(&mut self, top: u16, bottom: u16, n: u16, overwrite: u16) {
        let n = (n as usize).min(bottom as usize - top as usize + 1);
        if n == 0 {
            return;
        }
        let cols = self.screen.cols;
        let (t, b) = (top as usize, bottom as usize);
        let primary = !self.screen.is_alternate();
        let to_history = primary && t == 0 && self.screen.history_cap > 0;
        let scrolled_back = self.screen.scroll_offset != 0;
        let screen = &mut self.screen;
        // A full-screen scroll is the hot path (plain output): the deque
        // makes it O(1) per row with no allocation and no grid memmove.
        let full_screen = t == 0 && b + 1 == screen.lines.len();
        if full_screen {
            // Both rings have storage for every line on the steady-state
            // path. Rotate their heads and swap in place, without copying
            // whole Slots through temporaries on each line feed.
            if n == 1 && (!to_history || screen.history.len() == screen.history_cap) {
                let id = screen.fresh_id();
                if to_history {
                    std::mem::swap(&mut screen.lines[0], &mut screen.history[0]);
                    screen.history.rotate_left(1);
                }
                screen.lines[0].drop_images(&mut screen.images);
                screen.lines[0].reuse_for_write(cols, id, overwrite);
                screen.lines.rotate_left(1);
            } else {
                for _ in 0..n {
                    let mut slot = match screen.lines.pop_front() {
                        Some(slot) => slot,
                        None => break,
                    };
                    if to_history {
                        // A full history hands back its oldest row: reuse its
                        // buffer, so scrolling neither frees nor allocates.
                        slot = screen
                            .push_history(slot)
                            .unwrap_or_else(|| Slot::blank(cols, 0));
                    }
                    let id = screen.fresh_id();
                    slot.drop_images(&mut screen.images);
                    slot.reuse(cols, id);
                    screen.lines.push_back(slot);
                }
            }
        } else {
            // Region scroll: rotate the window through a small buffer.
            let mut window: Vec<Slot> = screen.lines.drain(t..b + 1).collect();
            window.rotate_left(n);
            for k in window.len() - n..window.len() {
                let mut slot = window[k].take();
                let id = screen.fresh_id();
                slot.drop_images(&mut screen.images);
                slot.reuse(cols, id);
                window[k] = slot;
            }
            for (k, slot) in window.into_iter().enumerate() {
                screen.lines.insert(t + k, slot);
            }
        }
        if primary && t == 0 {
            if to_history && scrolled_back {
                // Keep the user's view on the same lines.
                screen.scroll_offset = (screen.scroll_offset + n).min(screen.history.len());
            } else if full_screen && !scrolled_back {
                screen.scroll_delta = screen.scroll_delta.saturating_add(n as i32);
            }
        }
    }

    /// Scrolls rows `top..=bottom` down by `n`; the rows at the bottom are lost.
    pub(crate) fn scroll_down(&mut self, top: u16, bottom: u16, n: u16) {
        let n = (n as usize).min(bottom as usize - top as usize + 1);
        if n == 0 {
            return;
        }
        let cols = self.screen.cols;
        let (t, b) = (top as usize, bottom as usize);
        let primary = !self.screen.is_alternate();
        let screen = &mut self.screen;
        let full_screen = t == 0 && b + 1 == screen.lines.len();
        if full_screen {
            for _ in 0..n {
                let mut slot = match screen.lines.pop_back() {
                    Some(slot) => slot,
                    None => break,
                };
                let id = screen.fresh_id();
                slot.drop_images(&mut screen.images);
                slot.reuse(cols, id);
                screen.lines.push_front(slot);
            }
        } else {
            let mut window: Vec<Slot> = screen.lines.drain(t..b + 1).collect();
            window.rotate_right(n);
            for slot in window.iter_mut().take(n) {
                let id = screen.fresh_id();
                slot.drop_images(&mut screen.images);
                slot.reuse(cols, id);
            }
            for (k, slot) in window.into_iter().enumerate() {
                screen.lines.insert(t + k, slot);
            }
        }
        if primary && t == 0 && screen.scroll_offset == 0 {
            screen.scroll_delta = screen.scroll_delta.saturating_sub(n as i32);
        }
    }

    pub(crate) fn insert_lines(&mut self, n: u32) {
        let row = self.screen.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        self.scroll_down(row, self.bottom, n as u16);
        self.move_to(row, 0);
    }

    pub(crate) fn delete_lines(&mut self, n: u32) {
        let row = self.screen.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        self.scroll_up(row, self.bottom, n as u16);
        self.move_to(row, 0);
    }

    // ---- erasing -----------------------------------------------------------

    /// A space carrying the pen's colours: what erasing fills with (BCE).
    pub(crate) fn erase_cell(&self) -> Cell {
        Cell::new(' ', self.pen.fg, self.pen.bg, Attrs::EMPTY)
    }

    /// Erases `range` of rows completely (also their wrap flag and marks).
    pub(crate) fn erase_rows(&mut self, rows: std::ops::Range<u16>) {
        let fill = self.erase_cell();
        for r in rows.clone() {
            self.screen.touch_images(r, 0..u16::MAX);
        }
        for slot in self
            .screen
            .lines
            .range_mut(rows.start as usize..rows.end as usize)
        {
            slot.line.erase_all(fill);
            slot.line.set_wrapped(false);
            slot.line.set_mark(mark::NONE);
        }
    }

    /// Erases columns `range` of `row`.
    pub(crate) fn erase_in_row(&mut self, row: u16, range: std::ops::Range<u16>, whole: bool) {
        self.screen.touch_images(row, range.clone());
        let fill = self.erase_cell();
        if let Some(line) = self.screen.live_line_mut(row) {
            line.erase(range.clone(), fill);
            tidy_edges(line, range);
            line.set_wrapped(false);
            if whole {
                line.set_mark(mark::NONE);
            }
        }
    }

    /// EL: 0 to the end of the line, 1 to the cursor (inclusive), 2 the line.
    pub(crate) fn erase_line(&mut self, mode: u32) {
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let cols = self.screen.cols;
        match mode {
            0 => {
                // With a wrap pending the cursor is past the last cell: nothing to erase.
                if !self.pending_wrap {
                    self.erase_in_row(row, col..cols, false);
                }
            }
            1 => self.erase_in_row(row, 0..col + 1, false),
            2 => self.erase_in_row(row, 0..cols, true),
            _ => {}
        }
        self.pending_wrap = false;
    }

    /// ED: 0 to the end of the screen, 1 to the cursor, 2 the screen, 3 the
    /// scrollback.
    pub(crate) fn erase_display(&mut self, mode: u32) {
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let (rows, cols) = (self.screen.rows, self.screen.cols);
        match mode {
            0 => {
                if self.pending_wrap {
                    // The cursor is past the last cell of the row: that row stays.
                    self.erase_rows(row + 1..rows);
                } else {
                    self.erase_in_row(row, col..cols, false);
                    self.erase_rows(row + 1..rows);
                }
            }
            1 => {
                self.erase_rows(0..row);
                self.erase_in_row(row, 0..col + 1, false);
            }
            2 => self.erase_rows(0..rows),
            3 => {
                self.screen.clear_history();
                for r in 0..rows {
                    self.screen.touch_images(r, 0..u16::MAX);
                }
            }
            _ => {}
        }
        self.pending_wrap = false;
    }

    /// DCH: removes `n` cells at the cursor; the rest of the line moves left.
    pub(crate) fn delete_chars(&mut self, n: u32) {
        self.screen
            .touch_images(self.screen.cursor.row, self.screen.cursor.col..u16::MAX);
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let fill = self.erase_cell();
        if let Some(line) = self.screen.live_line_mut(row) {
            let mut end = col.saturating_add(n as u16).min(line.len());
            if end < line.len()
                && end > 0
                && line.get(end).is_spacer()
                && crate::emoji_cell(line, end - 1)
            {
                end += 1;
            }
            fix_boundary(line, col);
            line.delete_cells(col, end - col, fill);
        }
        self.pending_wrap = false;
    }

    /// ICH: inserts `n` blanks at the cursor; the line moves right.
    pub(crate) fn insert_chars(&mut self, n: u32) {
        self.screen
            .touch_images(self.screen.cursor.row, self.screen.cursor.col..u16::MAX);
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let fill = self.erase_cell();
        if let Some(line) = self.screen.live_line_mut(row) {
            fix_boundary(line, col);
            line.insert_cells(col, n as u16, fill);
            // A wide character pushed against the margin may have lost its second half.
            let last = line.len().saturating_sub(1);
            if line.get(last).is_wide() {
                line.cells_mut()[last as usize].clear_char();
            }
        }
        self.pending_wrap = false;
    }

    /// ECH: erases `n` cells from the cursor without moving anything.
    pub(crate) fn erase_chars(&mut self, n: u32) {
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let cols = self.screen.cols;
        let end = (u32::from(col) + n).min(u32::from(cols)) as u16;
        if end > col {
            self.erase_in_row(row, col..end, false);
        }
        self.pending_wrap = false;
    }

    /// REP: prints the last graphic character `n` more times.
    pub(crate) fn repeat(&mut self, n: u32) {
        if let Some(ch) = self.last_char {
            for _ in 0..n.min(MAX_PARAM) {
                self.print(ch);
            }
        }
    }

    // ---- line size and cursor style ---------------------------------------

    /// `ESC #`: DEC line size, and the screen alignment test.
    pub(crate) fn dec_line_size(&mut self, final_byte: u8) {
        const SIZE: LineFlags = LineFlags(
            LineFlags::DOUBLE_WIDTH.0
                | LineFlags::DOUBLE_HEIGHT_TOP.0
                | LineFlags::DOUBLE_HEIGHT_BOTTOM.0,
        );
        let row = self.screen.cursor.row;
        if let Some(line) = self.screen.live_line_mut(row) {
            let (set, clear) = match final_byte {
                b'3' => (
                    LineFlags::DOUBLE_WIDTH.union(LineFlags::DOUBLE_HEIGHT_TOP),
                    LineFlags::DOUBLE_HEIGHT_BOTTOM,
                ),
                b'4' => (
                    LineFlags::DOUBLE_WIDTH.union(LineFlags::DOUBLE_HEIGHT_BOTTOM),
                    LineFlags::DOUBLE_HEIGHT_TOP,
                ),
                b'6' => (
                    LineFlags::DOUBLE_WIDTH,
                    LineFlags::DOUBLE_HEIGHT_TOP.union(LineFlags::DOUBLE_HEIGHT_BOTTOM),
                ),
                b'5' => (LineFlags::EMPTY, SIZE),
                _ => return,
            };
            line.set_flags(line.flags().without(clear).union(set));
        }
    }

    /// DECALN: fills the screen with `E`, homes the cursor and resets margins.
    pub(crate) fn decaln(&mut self) {
        let rows = self.screen.rows;
        let fill = Cell::plain('E');
        for r in 0..rows {
            self.screen.touch_images(r, 0..u16::MAX);
        }
        for slot in self.screen.lines.range_mut(..rows as usize) {
            slot.line.erase_all(fill);
            slot.line.set_wrapped(false);
            slot.line.set_mark(mark::NONE);
        }
        self.top = 0;
        self.bottom = rows - 1;
        self.move_to(0, 0);
    }

    /// DECSCUSR: 0/1 blinking block, 2 steady block, 3/4 underline, 5/6 bar.
    pub(crate) fn set_cursor_style(&mut self) {
        let p = self.params.get(0);
        let shape = match p {
            3 | 4 => CursorShape::Underline,
            5 | 6 => CursorShape::Bar,
            _ => CursorShape::Block,
        };
        let blinking = !matches!(p, 2 | 4 | 6);
        self.screen.cursor.shape = shape;
        self.screen.cursor.blinking = blinking;
        self.modes.cursor_blink = blinking;
    }

    // ---- saved cursor ------------------------------------------------------

    pub(crate) fn save_cursor(&mut self) {
        self.saved[self.buffer()] = SavedCursor {
            row: self.screen.cursor.row,
            col: self.screen.cursor.col,
            pending: self.pending_wrap && self.screen.cursor.col == self.screen.cols - 1,
            pen: self.pen,
            origin: self.modes.origin_mode,
            autowrap: self.modes.autowrap,
            charsets: self.charsets,
        };
    }

    pub(crate) fn restore_cursor(&mut self) {
        let s = self.saved[self.buffer()];
        self.pen = s.pen;
        self.charsets = s.charsets;
        self.modes.origin_mode = s.origin;
        self.modes.autowrap = s.autowrap;
        let (row, col) = (
            s.row.min(self.screen.rows - 1),
            s.col.min(self.screen.cols - 1),
        );
        // DECRC keeps the cursor inside the region when origin mode is on.
        let row = if s.origin && row >= self.top {
            row.min(self.bottom)
        } else {
            row
        };
        self.move_to(row, col);
        self.pending_wrap = s.pending && col == self.screen.cols - 1;
    }

    /// 0 for the primary screen, 1 for the alternate one.
    pub(crate) fn buffer(&self) -> usize {
        usize::from(self.screen.is_alternate())
    }

    // ---- modes -------------------------------------------------------------

    pub(crate) fn enter_alternate(&mut self) {
        self.screen.set_alternate(true);
        self.pending_wrap = false;
    }

    pub(crate) fn set_mouse(&mut self, mode: MouseMode, on: bool) {
        // The mouse modes are mutually exclusive, and resetting any of them
        // turns reporting off (as xterm does).
        self.modes.mouse = if on { mode } else { MouseMode::None };
    }

    pub(crate) fn set_mouse_encoding(&mut self, mode: u32, on: bool) {
        if !on {
            match mode {
                1005 => self.modes.utf8_mouse = false,
                1006 => self.modes.sgr_mouse = false,
                _ => self.modes.urxvt_mouse = false,
            }
            return;
        }
        self.modes.utf8_mouse = mode == 1005;
        self.modes.sgr_mouse = mode == 1006;
        self.modes.urxvt_mouse = mode == 1015;
    }

    pub(crate) fn set_sync(&mut self, on: bool) {
        self.screen.set_sync_active(on);
        self.sync_since = None;
    }

    /// DECSTR: puts the terminal back into its default state without
    /// touching the screen contents.
    pub(crate) fn soft_reset(&mut self) {
        self.modes.insert_mode = false;
        self.modes.origin_mode = false;
        self.modes.autowrap = true;
        self.modes.reverse_video = false;
        self.modes.application_keypad = false;
        self.modes.application_cursor_keys = false;
        self.modes.linefeed_newline = false;
        self.screen.cursor.visible = true;
        self.modes.cursor_visible = true;
        self.top = 0;
        self.bottom = self.screen.rows - 1;
        self.charsets.reset();
        self.pen = Pen::default();
        self.pending_wrap = false;
        self.last_char = None;
        self.move_to(0, 0);
        self.saved[self.buffer()] = SavedCursor::default();
    }

    // ---- replies -----------------------------------------------------------

    /// Appends the decimal digits of `v` to `out`.
    pub(crate) fn push_decimal_into(&self, out: &mut Vec<u8>, v: u32) {
        let mut buf = [0u8; 10];
        let mut i = buf.len();
        let mut v = v;
        loop {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        out.extend_from_slice(&buf[i..]);
    }

    pub(crate) fn push_decimal(&mut self, mut v: u32) {
        let mut buf = [0u8; 10];
        let mut i = buf.len();
        loop {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.reply.extend_from_slice(&buf[i..]);
    }

    /// The terminator an OSC started with: BEL if the last one ended with it.
    pub(crate) fn osc_terminator(&mut self) {
        if self.osc_bel {
            self.reply.push(0x07);
        } else {
            self.reply.extend_from_slice(b"\x1b\\");
        }
    }

    pub(crate) fn report_cursor(&mut self, dec: bool) {
        let origin = u32::from(if self.modes.origin_mode { self.top } else { 0 });
        self.reply
            .extend_from_slice(if dec { b"\x1b[?" } else { b"\x1b[" });
        self.push_decimal(u32::from(self.screen.cursor.row) + 1 - origin);
        self.reply.push(b';');
        self.push_decimal(u32::from(self.screen.cursor.col) + 1);
        self.reply.push(b'R');
    }

    pub(crate) fn report_color(&mut self, code: u32, index: Option<u32>, color: Color) {
        // A palette colour is reported as the palette's current RGB value.
        let (r, g, b) = match color.as_rgb() {
            Some(rgb) => rgb,
            None => match color
                .index()
                .and_then(|i| self.palette[i as usize].as_rgb())
            {
                Some(rgb) => rgb,
                None => return, // "default" with no theme seed: nothing true to report
            },
        };
        self.reply.extend_from_slice(b"\x1b]");
        self.push_decimal(code);
        if let Some(index) = index {
            self.reply.push(b';');
            self.push_decimal(index);
        }
        self.reply.extend_from_slice(b";rgb:");
        for v in [r, g, b] {
            // 16 bits per channel: the byte value, repeated.
            for shift in [4, 0, 4, 0] {
                let digit = (v >> shift) & 0xF;
                self.reply.push(b"0123456789abcdef"[digit as usize]);
            }
            self.reply.push(b'/');
        }
        self.reply.pop();
        self.osc_terminator();
    }
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Decoder::Utf8(d) => f.debug_tuple("Utf8").field(d).finish(),
            Decoder::Legacy(d) => f.debug_tuple("Legacy").field(&d.encoding().name()).finish(),
        }
    }
}

/// Tab stops every eight columns, the VT100 default.
fn default_tabs() -> [u64; 16] {
    let mut tabs = [0u64; 16];
    let mut col = 8;
    while col < MAX_COLS {
        tabs[(col >> 6) as usize] |= 1u64 << (col & 63);
        col += 8;
    }
    tabs
}

/// Makes sure one cell can be written at `col` without leaving half of a wide
/// character behind: a second half blanks its first, a first half blanks its
/// second. The blanked cells keep their colours.
#[inline]
fn fix_boundary(line: &mut Line, col: u16) {
    if col >= line.len() {
        return;
    }
    let cell = line.get(col);
    if cell.is_spacer() {
        if col > 0 {
            let cells = line.cells_mut();
            cells[col as usize - 1].clear_char();
            cells[col as usize].clear_char();
            line.set_extra(col - 1, None);
        }
    } else if cell.is_wide() && col + 1 < line.len() {
        let cells = line.cells_mut();
        cells[col as usize + 1].clear_char();
    }
}

/// After erasing `range`, completes the job on a wide character that was cut
/// in half at either edge of the range.
fn tidy_edges(line: &mut Line, range: std::ops::Range<u16>) {
    if range.start >= range.end || range.end > line.len() {
        return;
    }
    let orphan_after = range.end < line.len() && line.get(range.end).is_spacer();
    let orphan_before = range.start > 0 && line.get(range.start - 1).is_wide();
    if orphan_after || orphan_before {
        let cells = line.cells_mut();
        if orphan_after {
            cells[range.end as usize].clear_char();
        }
        if orphan_before {
            cells[range.start as usize - 1].clear_char();
            line.set_extra(range.start - 1, None);
        }
    }
}

/// The underline bit for an SGR `4:n` style, `None` when the style is not known.
pub(crate) fn underline_style(n: u32) -> Option<Underline> {
    Some(match n {
        1 => Underline::Single,
        2 => Underline::Double,
        3 => Underline::Curly,
        4 => Underline::Dotted,
        5 => Underline::Dashed,
        _ => return None,
    })
}
