//! Fit single-cell symbols whose ink extends beyond the terminal grid.
//! A GDI advance controls the next origin, but doesn't scale the glyph.

use crate::{blend, FontCache, Rect, Surface, TextQuality};
use windows::Win32::Graphics::Gdi::{
    GetGlyphOutlineW, FIXED, GGO_GRAY8_BITMAP, GLYPHMETRICS, MAT2,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Fit {
    Separator,
    Icon,
}

impl Fit {
    pub fn for_glyph(ch: char, family: &str) -> Option<Self> {
        match ch {
            '\u{e0b0}'..='\u{e0d7}' if family.eq_ignore_ascii_case("PowerlineExtraSymbols") => {
                Some(Self::Separator)
            }
            '\u{e0a0}'..='\u{e0a3}' if family.eq_ignore_ascii_case("PowerlineExtraSymbols") => {
                Some(Self::Icon)
            }
            // Proportional arrows and dingbats used beside the separators.
            '\u{2190}'..='\u{21ff}' | '\u{2300}'..='\u{23ff}' | '\u{2600}'..='\u{27bf}'
                if family.eq_ignore_ascii_case("Segoe UI Symbol") =>
            {
                Some(Self::Icon)
            }
            _ => None,
        }
    }
}

/// GDI coverage, 0..=64, with DWORD-aligned scanlines. Render enlarged so
/// rounding the ink bounds to pixels doesn't leave gaps along a solid edge.
pub(super) struct Glyph {
    data: Vec<u8>,
    width: usize,
    height: usize,
    stride: usize,
}

const SCALE: usize = 4;

impl Glyph {
    pub fn read(
        cache: &mut FontCache,
        font: u16,
        ch: u16,
        fit: Fit,
        cell_width: i32,
    ) -> Option<Self> {
        cache.select_probe(font);
        let dc = cache.probe_dc();
        let scale = FIXED {
            value: SCALE as i16,
            fract: 0,
        };
        let matrix = MAT2 {
            eM11: scale,
            eM22: scale,
            ..Default::default()
        };
        let mut gm = GLYPHMETRICS::default();
        // SAFETY: the font is selected into its cache's probe DC. The first
        // call only queries the required buffer size and glyph metrics.
        let size =
            unsafe { GetGlyphOutlineW(dc, ch.into(), GGO_GRAY8_BITMAP, &mut gm, 0, None, &matrix) };
        // Includes GDI_ERROR. Oversized glyphs use ordinary clipped text.
        if !(1..=4 * 1024 * 1024).contains(&size) {
            return None;
        }
        // Leave the original bearings and baseline of icons that already fit.
        if fit == Fit::Icon
            && gm.gmptGlyphOrigin.x >= 0
            && gm.gmptGlyphOrigin.x as u32 + gm.gmBlackBoxX <= cell_width as u32 * SCALE as u32
        {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        // SAFETY: the writable buffer has exactly the queried byte length.
        let written = unsafe {
            GetGlyphOutlineW(
                dc,
                ch.into(),
                GGO_GRAY8_BITMAP,
                &mut gm,
                size,
                Some(data.as_mut_ptr().cast()),
                &matrix,
            )
        };
        let (width, height) = (gm.gmBlackBoxX as usize, gm.gmBlackBoxY as usize);
        let stride = width.next_multiple_of(4);
        if written != size || width == 0 || height == 0 || stride.checked_mul(height)? > data.len()
        {
            return None;
        }
        Some(Self {
            data,
            width,
            height,
            stride,
        })
    }

    pub fn paint(
        &self,
        surface: &mut Surface,
        cell: Rect,
        fit: Fit,
        quality: TextQuality,
        fg: u32,
        bg: Option<u32>,
    ) {
        let (cw, ch) = (cell.width() as usize, cell.height() as usize);
        let (w, h) = match fit {
            Fit::Separator => (cw, ch),
            Fit::Icon => {
                let scale = (cw as f32 / self.width as f32)
                    .min(ch as f32 / self.height as f32)
                    .min(1.0 / SCALE as f32);
                let fit = |n, max| ((n as f32 * scale).round() as usize).clamp(1, max);
                (fit(self.width, cw), fit(self.height, ch))
            }
        };
        let stride = surface.width() as usize;
        let start = cell.top as usize * stride + cell.left as usize;
        let pixels = &mut surface.pixels_mut()[start..];
        if let Some(color) = bg {
            for row in pixels.chunks_mut(stride).take(ch) {
                row[..cw].fill(color);
            }
        }
        // The outermost sample can be partially covered even on a straight
        // edge. Inset separators by one oversampled pixel to avoid a seam.
        let inset = usize::from(fit == Fit::Separator && self.width > 2 && self.height > 2);
        let sw = self.width - 2 * inset;
        let sh = self.height - 2 * inset;
        // Average the source samples covered by each destination pixel.
        let offset = (ch - h) / 2 * stride + (cw - w) / 2;
        for (y, row) in pixels[offset..].chunks_mut(stride).take(h).enumerate() {
            let y0 = inset + y * sh / h;
            let y1 = (inset + (y + 1) * sh / h).max(y0 + 1);
            for (x, dst) in row[..w].iter_mut().enumerate() {
                let x0 = inset + x * sw / w;
                let x1 = (inset + (x + 1) * sw / w).max(x0 + 1);
                let mut sum = 0u32;
                for sy in y0..y1 {
                    let base = sy * self.stride;
                    sum += self.data[base + x0..base + x1]
                        .iter()
                        .map(|&v| u32::from(v))
                        .sum::<u32>();
                }
                let a = sum as f32 / (64 * (x1 - x0) * (y1 - y0)) as f32;
                *dst = if quality == TextQuality::Aliased {
                    if a >= 0.5 {
                        fg
                    } else {
                        *dst
                    }
                } else {
                    blend(fg, *dst, a)
                };
            }
        }
    }
}
