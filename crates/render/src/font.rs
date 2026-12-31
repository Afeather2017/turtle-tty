//! [`Font`], [`FontCache`] and [`draw_text_simple`] — GDI font management.
//!
//! [`FontCache`] owns every `HFONT` it creates, keyed by
//! `(family, em height, weight, italic, quality)`, so renderers that share a
//! cache (or recreate their fonts after a settings change) reuse the same
//! GDI objects. Font IDs are indices into the cache.

use std::collections::HashMap;

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, ExtTextOutW, GetCharABCWidthsFloatW,
    GetGlyphIndicesW, GetTextFaceW, GetTextMetricsW, SelectObject, SetBkMode, SetTextColor,
    ABCFLOAT, ANTIALIASED_QUALITY, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    ETO_OPTIONS, FONT_QUALITY, HDC, HFONT, HGDIOBJ, NONANTIALIASED_QUALITY, OUT_DEFAULT_PRECIS,
    TEXTMETRICW, TMPF_FIXED_PITCH, TMPF_FLAGS, TRANSPARENT,
};

use crate::colorref;

/// Text anti-aliasing to request from GDI.
///
/// Note: GDI never applies ClearType to a memory DC (our back buffer is a DIB
/// section), so `ClearType` degrades to grayscale AA automatically. `Aliased`
/// gives the crisp, unsmoothed look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextQuality {
    /// ClearType sub-pixel AA (grayscale on the back buffer, see above).
    #[default]
    ClearType,
    /// Grayscale anti-aliasing.
    Grayscale,
    /// No anti-aliasing.
    Aliased,
}

impl TextQuality {
    /// The GDI quality constant for this setting.
    pub fn gdi_quality(self) -> FONT_QUALITY {
        match self {
            TextQuality::ClearType => CLEARTYPE_QUALITY,
            TextQuality::Grayscale => ANTIALIASED_QUALITY,
            TextQuality::Aliased => NONANTIALIASED_QUALITY,
        }
    }
}

/// A GDI font plus the metrics the renderer needs. The `HFONT` is owned by
/// the [`FontCache`] that created it, not by this value.
#[derive(Clone, Debug)]
pub struct Font {
    pub handle: HFONT,
    pub family: String,
    pub weight: i32,
    pub italic: bool,
    /// `tmAveCharWidth` of this font.
    pub average_width: i32,
    /// `tmHeight` (full cell height including internal leading).
    pub height: i32,
    /// True when GDI reports the font as fixed-pitch (every glyph advances
    /// by `average_width`), i.e. no `lpDx` array is needed to keep the grid
    /// aligned.
    pub fixed_pitch: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: Box<str>,
    em_height: i32,
    weight: i32,
    italic: bool,
    quality: u8,
}

/// Owns a set of GDI fonts, created on demand and reused. Also provides the
/// probe DC used for glyph-existence checks (`GetGlyphIndicesW`).
///
/// Must be used from the thread that created it (GDI DC affinity).
pub struct FontCache {
    dc: HDC,
    fonts: Vec<Font>,
    keys: HashMap<FontKey, u16>,
    selected: u16, // font currently selected on the probe DC
}

impl FontCache {
    /// Creates the cache and its probe DC.
    pub fn new() -> Result<FontCache, String> {
        // SAFETY: memory DC for the screen; validity checked.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("CreateCompatibleDC failed (no usable display session?)".to_string());
        }
        Ok(FontCache {
            dc,
            fonts: Vec::new(),
            keys: HashMap::new(),
            selected: u16::MAX,
        })
    }

    /// Number of fonts in the cache.
    pub fn len(&self) -> usize {
        self.fonts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }

    /// The font with the given id (returned by [`FontCache::get_id`]).
    pub fn font(&self, id: u16) -> &Font {
        &self.fonts[id as usize]
    }

    /// Returns the id of the font for `(family, em height, weight, italic,
    /// quality)`, creating it on first use. Errors when GDI cannot provide a
    /// face for `family` (the error names the face it found instead).
    pub fn get_id(
        &mut self,
        family: &str,
        em_height: i32,
        weight: i32,
        italic: bool,
        quality: TextQuality,
    ) -> Result<u16, String> {
        let key = FontKey {
            family: family.into(),
            em_height,
            weight,
            italic,
            quality: quality as u8,
        };
        if let Some(&id) = self.keys.get(&key) {
            return Ok(id);
        }
        let font = self.create_font(family, em_height, weight, italic, quality)?;
        let id = self.fonts.len() as u16;
        self.fonts.push(font);
        self.keys.insert(key, id);
        Ok(id)
    }

    /// Like [`FontCache::get_id`] but maps a missing family to `None`
    /// (for optional fallback fonts).
    pub fn try_get_id(
        &mut self,
        family: &str,
        em_height: i32,
        weight: i32,
        italic: bool,
        quality: TextQuality,
    ) -> Option<u16> {
        self.get_id(family, em_height, weight, italic, quality).ok()
    }

    /// Selects font `id` on the probe DC (memoised: consecutive probes with
    /// the same font skip the `SelectObject`).
    pub fn select_probe(&mut self, id: u16) {
        if self.selected == id {
            return;
        }
        let handle = HGDIOBJ(self.fonts[id as usize].handle.0);
        // SAFETY: valid HFONT owned in self.fonts, valid DC owned here.
        unsafe { SelectObject(self.dc, handle) };
        self.selected = id;
    }

    /// The probe DC. Only use it for glyph checks while `id` (see
    /// [`FontCache::select_probe`]) is the selected font.
    pub fn probe_dc(&self) -> HDC {
        self.dc
    }

    /// Whether `text` (UTF-16, at most 4 units) has glyphs in the currently
    /// selected probe font (`GGI_MARK_NONEXISTING_GLYPHS`: any 0xFFFF index
    /// counts as missing).
    pub fn glyphs_exist(&self, text: &[u16]) -> bool {
        if text.is_empty() {
            return true;
        }
        let mut indices = [0xFFFFu16; 4];
        debug_assert!(text.len() <= indices.len());
        // SAFETY: dc has a font selected; text/indices point at buffers
        // sized for the count passed.
        let got = unsafe {
            GetGlyphIndicesW(
                self.dc,
                PCWSTR(text.as_ptr()),
                text.len() as i32,
                indices.as_mut_ptr(),
                1, // GGI_MARK_NONEXISTING_GLYPHS
            )
        };
        got == text.len() as u32 && indices[..text.len()].iter().all(|&g| g != 0xFFFF)
    }

    /// Cell width for this font: `tmAveCharWidth` for fixed-pitch fonts, otherwise
    /// the widest advance of '0'..='9' (falling back to `tmMaxCharWidth`).
    /// Selects the font on the probe DC.
    pub fn measure_cell_width(&mut self, id: u16) -> i32 {
        self.select_probe(id);
        let mut tm = TEXTMETRICW::default();
        // SAFETY: valid DC with the font selected.
        let ok = unsafe { GetTextMetricsW(self.dc, &mut tm) };
        if !ok.as_bool() {
            return 8;
        }
        if tm.tmPitchAndFamily & TMPF_FIXED_PITCH == TMPF_FLAGS(0) {
            return tm.tmAveCharWidth.max(1);
        }
        let mut widths = [ABCFLOAT::default(); 10];
        // SAFETY: valid DC; widths is a stack buffer for the 10 chars.
        let ok =
            unsafe { GetCharABCWidthsFloatW(self.dc, '0' as u32, '9' as u32, widths.as_mut_ptr()) };
        if ok.as_bool() {
            let mut max = 0.0f32;
            for w in &widths {
                max = max.max(w.abcfA + w.abcfB + w.abcfC);
            }
            if max >= 1.0 {
                return (max + 0.5) as i32;
            }
        }
        tm.tmMaxCharWidth.max(1)
    }

    /// Whether glyphs of font `id` advance by exactly `cell_w` on their own
    /// (fixed-pitch font whose advance equals the cell width), so text runs
    /// need no `lpDx` array.
    pub fn advances_by_cell_width(&self, id: u16, cell_w: i32) -> bool {
        let font = &self.fonts[id as usize];
        font.fixed_pitch && font.average_width == cell_w
    }

    fn create_font(
        &self,
        family: &str,
        em_height: i32,
        weight: i32,
        italic: bool,
        quality: TextQuality,
    ) -> Result<Font, String> {
        let mut wide: Vec<u16> = family.encode_utf16().collect();
        wide.push(0);
        // SAFETY: wide is NUL-terminated for the duration of the call; the
        // returned HFONT is stored in the cache.
        let handle = unsafe {
            CreateFontW(
                -em_height.max(1), // negative: em (character) height
                0,                 // width: let the mapper pick, then measure
                0,
                0,
                weight,
                u32::from(italic),
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                quality.gdi_quality(),
                0, // DEFAULT_PITCH | FF_DONTCARE
                PCWSTR(wide.as_ptr()),
            )
        };
        if handle.is_invalid() {
            return Err(format!("CreateFontW failed for '{family}'"));
        }
        // SAFETY: fresh HFONT selected into the shared probe DC (restored
        // below so the select_probe memo stays honest).
        let old = unsafe { SelectObject(self.dc, HGDIOBJ(handle.0)) };
        let mut tm = TEXTMETRICW::default();
        // SAFETY: valid DC with the new font selected.
        let ok = unsafe { GetTextMetricsW(self.dc, &mut tm) };
        let mut face = [0u16; 64];
        // SAFETY: face is a stack buffer; GetTextFaceW writes and NUL
        // terminates within it.
        let face_len = unsafe { GetTextFaceW(self.dc, Some(&mut face)) };
        // SAFETY: old is whatever GDI returned above (a valid HGDIOBJ).
        unsafe { SelectObject(self.dc, old) };
        if !ok.as_bool() || tm.tmHeight <= 0 || face_len <= 0 {
            // SAFETY: owned handle that will not be stored.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(handle.0));
            }
            return Err(format!("font '{family}' could not be initialised"));
        }
        let nul = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let actual = String::from_utf16_lossy(&face[..nul]);
        if !faces_match(family, &actual) {
            // SAFETY: owned handle that will not be stored.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(handle.0));
            }
            return Err(format!(
                "font family '{family}' not found (GDI would substitute '{actual}')"
            ));
        }
        Ok(Font {
            handle,
            family: family.to_string(),
            weight,
            italic,
            average_width: tm.tmAveCharWidth,
            height: tm.tmHeight,
            fixed_pitch: tm.tmPitchAndFamily & TMPF_FIXED_PITCH == TMPF_FLAGS(0),
        })
    }
}

impl Drop for FontCache {
    fn drop(&mut self) {
        // SAFETY: delete the probe DC first to unselect the current font.
        unsafe {
            let _ = DeleteDC(self.dc);
            for font in &self.fonts {
                let _ = DeleteObject(HGDIOBJ(font.handle.0));
            }
        }
    }
}

/// Draws `text` with `font` at `(x, y)` (top-left of the line box) in
/// `colour`, with a transparent background. Convenience for tab strips and
/// dialogs; the renderer itself uses run-based drawing.
pub fn draw_text_simple(hdc: HDC, font: &Font, x: i32, y: i32, color: u32, text: &str) {
    let buf: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: font handle is caller-provided; buf lives through the call.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.handle.0));
        let _ = SetTextColor(hdc, colorref(color));
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = ExtTextOutW(
            hdc,
            x,
            y,
            ETO_OPTIONS(0),
            None,
            PCWSTR(buf.as_ptr()),
            buf.len() as u32,
            None,
        );
        SelectObject(hdc, old);
    }
}

/// ASCII-case-insensitive face-name comparison, with a lenient fallback that
/// compares only the ASCII alphanumeric characters (East Asian fonts often
/// report a localized face name, e.g. "ＭＳ ゴシック" for "MS Gothic").
fn faces_match(requested: &str, actual: &str) -> bool {
    if requested.eq_ignore_ascii_case(actual) {
        return true;
    }
    let ascii = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let (r, a) = (ascii(requested), ascii(actual));
    !r.is_empty() && r == a
}
