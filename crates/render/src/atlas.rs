//! Reuse GDI's own subpixel pixels for frequently changing monospace text.
//! Leave shaping, overhangs, italic and wide characters to the native path.

use crate::{colorref, Font, Surface};
use std::collections::HashMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    ExtTextOutW, SelectObject, SetBkColor, SetBkMode, SetTextColor, ETO_CLIPPED, ETO_OPAQUE,
    ETO_OPTIONS, HGDIOBJ, TRANSPARENT,
};

const COUNT: usize = 95;
const FIRST: u16 = 32;
const BUDGET: usize = 4 * 1024 * 1024;

struct Glyphs {
    pixels: Box<[u32]>,
    // Per-row ClearType fringe on the two adjacent cells. When two
    // neighbouring glyphs touch the same pixel, let GDI do the blending.
    edges: Vec<Vec<(i32, u32)>>,
}

impl Glyphs {
    fn rasterize(
        font: &Font,
        width: usize,
        height: usize,
        y: i32,
        fg: u32,
        bg: u32,
    ) -> Option<Self> {
        // Spaces on both sides reveal any pixels that would otherwise
        // be clipped by per-cell drawing (including ClearType fringes).
        let stride = COUNT * width * 3;
        let mut dib = Surface::new(stride as i32, height as i32).ok()?;
        let mut chars = [32u16; COUNT * 3];
        for i in 0..COUNT {
            chars[i * 3 + 1] = i as u16 + FIRST;
        }
        let rect = RECT {
            left: 0,
            top: 0,
            right: stride as i32,
            bottom: height as i32,
        };
        // SAFETY: temporary DIB and font live throughout the call. The
        // drawing state belongs exclusively to the temporary DC.
        let ok = unsafe {
            let dc = dib.hdc();
            let old = SelectObject(dc, HGDIOBJ(font.handle.0));
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, colorref(fg));
            let _ = SetBkColor(dc, colorref(bg));
            let ok = ExtTextOutW(
                dc,
                0,
                y,
                ETO_OPTIONS(ETO_OPAQUE.0 | ETO_CLIPPED.0),
                Some(&rect),
                PCWSTR(chars.as_ptr()),
                chars.len() as u32,
                None,
            );
            SelectObject(dc, old);
            ok
        };
        if !ok.as_bool() {
            return None;
        }
        let src = dib.pixels_mut();
        let mut pixels = vec![0; COUNT * width * height];
        let mut edges = vec![Vec::new(); COUNT];
        for (i, glyph_edges) in edges.iter_mut().enumerate() {
            for (row, data) in src.chunks_exact(stride).enumerate() {
                let base = (i * 3 + 1) * width;
                let start = (i * height + row) * width;
                for distance in 0..width {
                    for side in [-1 - distance as i32, (width + distance) as i32] {
                        let color = data[(base as i32 + side) as usize];
                        if color & 0xffffff != bg {
                            glyph_edges.push((
                                row as i32 * (3 * width) as i32 + width as i32 + side,
                                color,
                            ));
                        }
                    }
                }
                pixels[start..start + width].copy_from_slice(&data[base..base + width]);
            }
        }
        Some(Self {
            pixels: pixels.into_boxed_slice(),
            edges,
        })
    }

    #[inline]
    fn copy(&self, text: &[u16], dst: &mut [u32], stride: usize, w: usize, h: usize) -> bool {
        let mut fringe = false;
        for &u in text {
            fringe |= !self.edges[(u - FIRST) as usize].is_empty();
        }
        for (j, &u) in text.iter().enumerate() {
            let start = (u - FIRST) as usize * w * h;
            let glyph = &self.pixels[start..start + w * h];
            let block = &mut dst[j * w..];
            for (d, s) in block.chunks_mut(stride).zip(glyph.chunks_exact(w)) {
                match w {
                    8 => d[..8].copy_from_slice(&s[..8]),
                    9 => d[..9].copy_from_slice(&s[..9]),
                    10 => d[..10].copy_from_slice(&s[..10]),
                    _ => d[..w].copy_from_slice(s),
                }
            }
        }
        if fringe {
            let bg = self.pixels[0];
            for (j, &u) in text.iter().enumerate() {
                for &(pos, color) in &self.edges[(u - FIRST) as usize] {
                    let row = pos as usize / (3 * w);
                    let col = (pos as usize % (3 * w)) as i32 + (j as i32 - 1) * w as i32;
                    if col < 0 || col as usize >= w * text.len() {
                        continue;
                    }
                    let pixel = &mut dst[row * stride + col as usize];
                    if *pixel != bg {
                        return false;
                    }
                    *pixel = color;
                }
            }
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Atlas {
    glyphs: HashMap<(u16, u32, u32), Glyphs>,
    requests: HashMap<(u16, u32, u32), u32>,
    bytes: usize,
}

impl Atlas {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        id: u16,
        font: &Font,
        fg: u32,
        bg: u32,
        text: &[u16],
        dst: &mut Surface,
        start: usize,
        width: i32,
        height: i32,
        y_off: i32,
    ) -> bool {
        if font.italic
            || !font.fixed_pitch
            || font.average_width != width
            || text.len() < 2
            || !text
                .iter()
                .all(|&u| (FIRST..FIRST + COUNT as u16).contains(&u))
        {
            return false;
        }
        let (w, h) = (width as usize, height as usize);
        if w < 4 {
            return false;
        }
        let key = (id, fg, bg);
        let stride = dst.width() as usize;
        let glyphs = if let Some(g) = self.glyphs.get(&key) {
            g
        } else {
            if self.requests.len() >= 512 {
                self.requests.clear();
            }
            let count = self.requests.entry(key).or_insert(0);
            *count = count.saturating_add(1);
            if *count < 5 {
                return false;
            }
            let size = COUNT * w * h * 4;
            if size > BUDGET / 4 {
                return false;
            }
            if self.bytes + size > BUDGET {
                self.glyphs.clear();
                self.bytes = 0;
            }
            let Some(g) = Glyphs::rasterize(font, w, h, y_off, fg, bg) else {
                return false;
            };
            let size = size
                + g.edges
                    .iter()
                    .map(|v| v.capacity() * 8 + std::mem::size_of_val(v))
                    .sum::<usize>();
            if self.bytes + size > BUDGET {
                self.glyphs.clear();
                self.bytes = 0;
            }
            self.bytes += size;
            self.glyphs.entry(key).or_insert(g)
        };
        glyphs.copy(text, &mut dst.pixels_mut()[start..], stride, w, h)
    }
}
