//! Common limits for the emitter and receiver. Only inspect the frame header
//! on the terminal thread. All codec work belongs on the decoder thread.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Header parsing and in-place pixel conversion use length-checked byte offsets."
)]

use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub const MAX_FILE: usize = 8 * 1024 * 1024;
pub const MAX_SIDE: u32 = 4096;
pub const MAX_PIXELS: u32 = 8_000_000;
const MAX_ALLOC: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct ImageData {
    width: u32,
    height: u32,
    png: bool,
    /// Top down, premultiplied BGRA.
    pixels: Vec<u8>,
}

impl ImageData {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn is_png(&self) -> bool {
        self.png
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Export only the decoded pixels. PNG uses straight RGBA, the renderer
    /// uses premultiplied BGRA. Transparent pixels have no recoverable colour.
    pub fn write_png(&self, out: impl std::io::Write) -> Result<(), String> {
        use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
        let mut rgba = self.pixels.clone();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            let alpha = u16::from(pixel[3]);
            if (1..255).contains(&alpha) {
                for channel in &mut pixel[..3] {
                    *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha) as u8;
                }
            }
        }
        PngEncoder::new(out)
            .write_image(&rgba, self.width, self.height, ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())
    }
}

fn jpeg_size(mut bytes: &[u8]) -> Option<(u32, u32)> {
    // Skip length-prefixed marker segments (including EXIF thumbnails).
    while bytes.first() == Some(&0xff) {
        while bytes.first() == Some(&0xff) {
            bytes = &bytes[1..];
        }
        let (&marker, rest) = bytes.split_first()?;
        let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
        if len < 2 {
            return None;
        }
        let segment = rest.get(..len)?;
        match marker {
            0xc0..=0xc2 => {
                let dim = |i| u32::from(u16::from_be_bytes([segment[i], segment[i + 1]]));
                return (len >= 8).then(|| (dim(5), dim(3)));
            }
            0xda | 0xd9 => return None,
            _ => bytes = &rest[len..],
        }
    }
    None
}

pub fn dimensions(bytes: &[u8]) -> Result<(u32, u32), &'static str> {
    if bytes.len() > MAX_FILE {
        return Err("image exceeds 8 MiB");
    }
    let (w, h) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && bytes.len() >= 26 {
        (
            u32::from_be_bytes(
                bytes[16..20]
                    .try_into()
                    .map_err(|_| "invalid PNG dimensions")?,
            ),
            u32::from_be_bytes(
                bytes[20..24]
                    .try_into()
                    .map_err(|_| "invalid PNG dimensions")?,
            ),
        )
    } else {
        bytes
            .strip_prefix(b"\xff\xd8")
            .and_then(jpeg_size)
            .ok_or("expected PNG or JPEG")?
    };
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Err("image exceeds limits (4096 px per side, 8000000 pixels) or has zero size");
    }
    Ok((w, h))
}

pub fn decode(bytes: &[u8]) -> Result<ImageData, String> {
    let (width, height) = dimensions(bytes)?;
    let png = bytes[0] == 0x89;
    let format = if png {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    if decoder.dimensions() != (width, height) || decoder.total_bytes() > MAX_ALLOC {
        return Err("inconsistent dimensions or decoded image exceeds 32 MiB".into());
    }
    // Reuse one allocation. Expand narrow pixels backwards, shrink 16-bit
    // RGBA forwards. ImageDecoder writes 16-bit components in native endian.
    let bytes = decoder.total_bytes() as usize;
    let count = (width * height) as usize;
    let color = decoder.color_type();
    let channels = usize::from(color.channel_count());
    let step = usize::from(color.bytes_per_pixel());
    if !matches!(channels, 1..=4)
        || !(step == channels || step == channels * 2)
        || bytes != step * count
    {
        return Err("unsupported image color type".into());
    }
    let mut pixels = vec![0u8; bytes.max(count * 4)];
    decoder
        .read_image(&mut pixels[..bytes])
        .map_err(|e| e.to_string())?;
    for n in 0..count {
        let i = if step < 4 { count - 1 - n } else { n };
        let src = &pixels[i * step..][..step];
        let channel = |k: usize| {
            if step == channels {
                src[k]
            } else {
                (u16::from_ne_bytes([src[k * 2], src[k * 2 + 1]]) >> 8) as u8
            }
        };
        let a = if color.has_alpha() {
            channel(channels - 1)
        } else {
            255
        };
        let premul = |v| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        let r = premul(channel(0));
        let bgra = if channels < 3 {
            [r, r, r, a]
        } else {
            [premul(channel(2)), premul(channel(1)), r, a]
        };
        pixels[i * 4..][..4].copy_from_slice(&bgra);
    }
    pixels.truncate(count * 4);
    Ok(ImageData {
        width,
        height,
        png,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

    #[test]
    fn png_is_premultiplied_and_grayscale_expands_backward() {
        for (format, src, expected) in [
            (
                ExtendedColorType::Rgba8,
                &[255, 64, 0, 128, 1, 2, 3, 0][..],
                [0, 32, 128, 128, 0, 0, 0, 0],
            ),
            (
                ExtendedColorType::L8,
                &[1, 200][..],
                [1, 1, 1, 255, 200, 200, 200, 255],
            ),
            (
                ExtendedColorType::Rgb8,
                &[1, 2, 3, 4, 5, 6][..],
                [3, 2, 1, 255, 6, 5, 4, 255],
            ),
        ] {
            let mut bytes = vec![];
            PngEncoder::new(&mut bytes)
                .write_image(src, 2, 1, format)
                .unwrap();
            assert_eq!(decode(&bytes).unwrap().pixels(), expected);
        }
    }

    #[test]
    fn viewer_export_preserves_alpha_and_colour_without_source_metadata() {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &[255, 64, 0, 128, 255, 0, 0, 0, 17, 33, 49, 255],
                3,
                1,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes.extend_from_slice(b"trailing source bytes");
        let source = decode(&bytes).unwrap();
        let mut png = Vec::new();
        source.write_png(&mut png).unwrap();
        assert!(png.ends_with(b"IEND\xaeB\x60\x82"));
        assert_eq!(decode(&png).unwrap().pixels(), source.pixels());
    }

    #[test]
    fn dimensions_reject_bombs_before_decode() {
        for (w, h) in [(0u32, 1u32), (1, 4097), (4000, 2001), (u32::MAX, u32::MAX)] {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend(w.to_be_bytes());
            bytes.extend(h.to_be_bytes());
            bytes.extend([8, 6]);
            assert!(dimensions(&bytes).is_err());
        }
        assert!(dimensions(&vec![0; MAX_FILE + 1]).is_err());
        assert!(dimensions(b"\xff\xd8\xff\xc0\0\x01").is_err());
    }
}
