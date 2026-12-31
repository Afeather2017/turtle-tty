//! [`Surface`] — a reusable 32-bit top-down DIB section with a memory DC.

use core::slice;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject,
    FillRect, GdiFlush, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
    HBRUSH, HDC, HGDIOBJ, SRCCOPY,
};

use crate::{colorref, Rect};

/// A 32bpp top-down DIB section plus the memory DC it is selected into.
///
/// Pixels are BGRA, one row after the other from the top. All methods are
/// cheap GDI calls; `fill_rect` keeps a small brush cache. The surface is not
/// `Send` (GDI DCs are thread-affine): create and use it on one thread.
pub struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    width: i32,
    height: i32,
    brushes: Vec<(u32, HBRUSH)>,
    gdi_pending: std::cell::Cell<bool>,
}

impl Surface {
    /// Creates a `width x height` DIB section, cleared to opaque black.
    pub fn new(width: i32, height: i32) -> Result<Surface, String> {
        let width = width.max(1);
        let height = height.max(1);
        // SAFETY: CreateCompatibleDC with None makes a memory DC for the
        // screen; validity is checked before use.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("CreateCompatibleDC failed".to_string());
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // negative: top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        // SAFETY: bmi outlives the call; bits receives the pixel pointer.
        let bitmap =
            match unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
                Ok(bitmap) => bitmap,
                Err(e) => {
                    // SAFETY: the DC is owned by us and still valid.
                    unsafe {
                        let _ = DeleteDC(dc);
                    }
                    return Err(format!("CreateDIBSection({width}x{height}) failed: {e}"));
                }
            };
        if bits.is_null() {
            // SAFETY: owned handles, created just above.
            unsafe {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
            }
            return Err(format!(
                "CreateDIBSection({width}x{height}) returned no pixels"
            ));
        }
        // SAFETY: bitmap was created compatible with dc.
        unsafe { SelectObject(dc, bitmap.into()) };
        Ok(Surface {
            dc,
            bitmap,
            bits: bits as *mut u8,
            width,
            height,
            brushes: Vec::new(),
            gdi_pending: std::cell::Cell::new(false),
        })
    }

    /// The memory DC the DIB section is selected into (for drawing and
    /// for `blit_to`).
    pub fn hdc(&self) -> HDC {
        self.gdi_pending.set(true);
        self.dc
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// The raw BGRA pixels (4 bytes per pixel, top-down). Valid until the
    /// surface is resized or dropped.
    pub fn pixels(&self) -> &[u8] {
        self.flush();
        // SAFETY: bits points at (width*height*4) bytes owned by the DIB
        // section for as long as self lives; the bitmap is not replaced
        // while this borrow is shared.
        unsafe { slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4) }
    }

    /// Switching from GDI to CPU access needs one flush per batch, not per span.
    fn flush(&self) {
        if self.gdi_pending.replace(false) {
            // SAFETY: GDI operations are issued on this DC's owning thread.
            unsafe {
                let _ = GdiFlush();
            }
        }
    }

    /// Borrow the top-down 32-bit pixels after synchronising the GDI batch.
    /// The caller finishes CPU access before issuing more GDI commands.
    pub(crate) fn pixels_mut(&mut self) -> &mut [u32] {
        self.flush();
        // SAFETY: the DIB is DWORD-aligned, 32 bpp, with no row padding.
        // Its DC is thread-local and the exclusive borrow prevents a resize.
        unsafe {
            slice::from_raw_parts_mut(self.bits.cast(), self.width as usize * self.height as usize)
        }
    }

    /// Replaces the DIB section with a new size (the DC is kept). The old
    /// contents are lost (cleared to black).
    pub fn resize(&mut self, width: i32, height: i32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        // SAFETY: same construction as `new`; dc is valid.
        let bitmap = match unsafe {
            CreateDIBSection(Some(self.dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        } {
            Ok(bitmap) => bitmap,
            Err(e) => return Err(format!("CreateDIBSection({width}x{height}) failed: {e}")),
        };
        if bits.is_null() {
            // SAFETY: owned handle created just above.
            unsafe {
                let _ = DeleteObject(bitmap.into());
            }
            return Err(format!(
                "CreateDIBSection({width}x{height}) returned no pixels"
            ));
        }
        // SAFETY: new bitmap is compatible with our dc; the old one is
        // replaced first, then deleted.
        unsafe {
            SelectObject(self.dc, bitmap.into());
            let _ = DeleteObject(self.bitmap.into());
        }
        self.bitmap = bitmap;
        self.bits = bits as *mut u8;
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// Fills `rect` (clipped to the surface) with `rgb`.
    pub fn fill_rect(&mut self, rect: Rect, rgb: u32) {
        let rect = rect.intersect(self.bounds());
        if rect.is_empty() {
            return;
        }
        let brush = self.brush_for(rgb);
        let grect = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        // SAFETY: dc and brush are valid GDI objects owned here; grect points
        // to a stack value used for the duration of the call.
        unsafe { FillRect(self.hdc(), &grect, brush) };
    }

    /// Fills the whole surface with `rgb`.
    pub fn clear(&mut self, rgb: u32) {
        self.fill_rect(self.bounds(), rgb);
    }

    /// Blits `src` (in this surface) to `hdc` at `(x, y)` with `SRCCOPY`.
    pub fn blit_to(&self, hdc: HDC, x: i32, y: i32, src: Rect) -> Result<(), String> {
        let src = src.intersect(self.bounds());
        if src.is_empty() {
            return Ok(());
        }
        // SAFETY: both DCs are valid; the source is our own DIB section.
        let res = unsafe {
            BitBlt(
                hdc,
                x,
                y,
                src.width(),
                src.height(),
                Some(self.hdc()),
                src.left,
                src.top,
                SRCCOPY,
            )
        };
        res.map_err(|e| format!("BitBlt failed: {e}"))
    }

    /// Shifts the rows inside `area` up by `pixels` (dst row y takes src row
    /// y + pixels), filling nothing: the last `pixels` rows keep whatever was
    /// blitted over them and must be repainted. Returns `false` if GDI
    /// refused.
    pub fn scroll_up(&mut self, pixels: i32, area: Rect) -> bool {
        let area = area.intersect(self.bounds());
        let dy = pixels.clamp(0, area.height());
        if dy == 0 || area.height() - dy <= 0 {
            return true; // nothing to do counts as success
        }
        // SAFETY: same-DC BitBlt; GDI handles the overlapping copy for
        // DIB sections (dst strictly above src, top-down order).
        let res = unsafe {
            BitBlt(
                self.dc,
                area.left,
                area.top,
                area.width(),
                area.height() - dy,
                Some(self.hdc()),
                area.left,
                area.top + dy,
                SRCCOPY,
            )
        };
        res.is_ok()
    }

    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    fn brush_for(&mut self, rgb: u32) -> HBRUSH {
        if let Some(&(_, brush)) = self.brushes.iter().find(|&&(c, _)| c == rgb) {
            return brush;
        }
        if self.brushes.len() >= 64 {
            for &(_, brush) in &self.brushes {
                // SAFETY: brushes here were created by CreateSolidBrush and
                // are not selected into any DC (FillRect does not select).
                unsafe {
                    let _ = DeleteObject(brush.into());
                }
            }
            self.brushes.clear();
        }
        // SAFETY: plain GDI object creation; the brush is stored and later
        // deleted by the cache.
        let brush = unsafe { CreateSolidBrush(colorref(rgb)) };
        self.brushes.push((rgb, brush));
        brush
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: delete the memory DC first so its bitmap is no longer selected.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            for &(_, brush) in &self.brushes {
                let _ = DeleteObject(brush.into());
            }
        }
    }
}

impl core::fmt::Debug for Surface {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Surface")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}
