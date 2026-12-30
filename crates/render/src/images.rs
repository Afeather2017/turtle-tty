//! Composite a single clipped strip. Scale against the whole placement,
//! including rows outside the viewport, so scrolling never changes the sample.
use crate::Surface;
use turtle_tty_vt::ImageData;
use windows::Win32::Graphics::Gdi::*;

impl Surface {
    pub(crate) fn image_strip(
        &mut self,
        image: &ImageData,
        x: i32,
        y: i32,
        width: i32,
        target_height: Option<i32>,
        offset: i32,
        row_h: i32,
        right: i32,
    ) {
        let sw = image.width() as i32;
        let sh = image.height() as i32;
        let height = target_height.unwrap_or_else(|| {
            ((i64::from(width) * i64::from(sh) + i64::from(sw) - 1) / i64::from(sw)) as i32
        });
        let right = right.min(x + width).min(self.width());
        let bottom = (y + row_h.min(height - offset)).min(self.height());
        if x < 0 || y < 0 || x >= right || y >= bottom {
            return;
        }
        if !image.is_png() {
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sw,
                biHeight: -sh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let dc = self.hdc();
            // SAFETY: top-down 32-bit source lives through the call. Save and
            // restore the clip so subsequent runs still see the complete DC.
            unsafe {
                let saved = SaveDC(dc);
                if saved == 0 {
                    return;
                }
                if IntersectClipRect(dc, x, y, right, bottom).0 > 0 {
                    StretchDIBits(
                        dc,
                        x,
                        y - offset,
                        width,
                        height,
                        0,
                        0,
                        sw,
                        sh,
                        Some(image.pixels().as_ptr().cast()),
                        &info,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
                let _ = RestoreDC(dc, saved);
            }
            return;
        }
        let stride = self.width() as usize;
        let dest = self.pixels_mut();
        for dy in y..bottom {
            let sy = (i64::from(offset + dy - y) * i64::from(sh) / i64::from(height)) as usize;
            let start = dy as usize * stride + x as usize;
            for (dx, d) in dest[start..start + (right - x) as usize]
                .iter_mut()
                .enumerate()
            {
                let index = (sy * sw as usize + dx * sw as usize / width as usize) * 4;
                let src = &image.pixels()[index..index + 4];
                let inv = 255 - u16::from(src[3]);
                let mut dst = d.to_le_bytes();
                for i in 0..3 {
                    dst[i] = src[i] + ((u16::from(dst[i]) * inv + 127) / 255) as u8;
                }
                *d = u32::from_le_bytes(dst);
            }
        }
    }
}
