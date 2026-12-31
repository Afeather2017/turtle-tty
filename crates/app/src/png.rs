//! Minimal PNG writer (8-bit RGB, no filtering, zlib stored blocks) and a
//! window-content capture helper. Only used by tests and the screenshot
//! self-review; no third-party dependencies.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Win32 bitmap capture converts between GDI dimensions and BGRA byte offsets."
)]

use std::io;
use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetWindowDC, ReleaseDC,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// CRC-32 (IEEE) with a lazily built table.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut state = 0xFFFF_FFFFu32;
    for &b in data {
        state = table[((state ^ u32::from(b)) & 0xFF) as usize] ^ (state >> 8);
    }
    state ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn be32(value: u32, out: &mut Vec<u8>) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    be32(body.len() as u32, out);
    let mut payload = Vec::with_capacity(4 + body.len());
    payload.extend_from_slice(kind);
    payload.extend_from_slice(body);
    out.extend_from_slice(&payload);
    be32(crc32(&payload), out);
}

/// Encodes `rgb` (w*h*3 bytes, row-major, no padding) as a PNG file.
pub fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * h * 3 + h) as usize);
    let stride = (w * 3) as usize;
    for y in 0..h as usize {
        raw.push(0); // filter type 0 (none)
        raw.extend_from_slice(&rgb[y * stride..(y + 1) * stride]);
    }
    // zlib stream with stored (uncompressed) deflate blocks.
    let mut z = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    z.push(0x78);
    z.push(0x01);
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(block) = chunks.next() {
        let last = chunks.peek().is_none();
        z.push(if last { 1 } else { 0 });
        let len = block.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(z.len() + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    be32(w, &mut ihdr);
    be32(h, &mut ihdr);
    ihdr.push(8); // bit depth
    ihdr.push(2); // colour type: RGB
    ihdr.push(0); // compression: deflate
    ihdr.push(0); // filter: none
    ihdr.push(0); // interlace: none
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Writes `rgb` (w*h*3) as a PNG file.
pub fn write_png(path: &Path, w: u32, h: u32, rgb: &[u8]) -> io::Result<()> {
    let png = encode_png(w, h, rgb);
    std::fs::write(path, png)
}

/// Captures the whole window (client + non-client) into a PNG file. Call
/// `UpdateWindow` on the caller side first so the frame is current. BGRA
/// DIB pixels are converted to RGB on the way out.
pub fn capture_window_png(hwnd: isize, path: &Path) -> io::Result<()> {
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: standard GDI capture of our own window: window DC -> DIB
    // section -> pixels; every handle is released below.
    unsafe {
        let mut rect = windows::Win32::Foundation::RECT::default();
        GetWindowRect(hwnd, &mut rect).map_err(io::Error::other)?;
        let w = (rect.right - rect.left).max(1);
        let h = (rect.bottom - rect.top).max(1);

        let window_dc = GetWindowDC(Some(hwnd));
        if window_dc.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        let mem_dc = CreateCompatibleDC(Some(window_dc));
        if mem_dc.is_invalid() {
            let error = io::Error::last_os_error();
            ReleaseDC(Some(hwnd), window_dc);
            return Err(error);
        }

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(Some(hwnd), window_dc);
                io::Error::other(e)
            })?;
        let old = windows::Win32::Graphics::Gdi::SelectObject(mem_dc, HGDIOBJ(bitmap.0));
        use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
        // Ask the window to draw its frame even on a disconnected desktop.
        let ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool()
            || BitBlt(mem_dc, 0, 0, w, h, Some(window_dc), 0, 0, SRCCOPY).is_ok();
        let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        let result = (|| {
            if !ok || bits.is_null() {
                return Err(io::Error::other("BitBlt failed"));
            }
            let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4);
            let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
            for pixel in bgra.as_chunks::<4>().0 {
                rgb.push(pixel[2]);
                rgb.push(pixel[1]);
                rgb.push(pixel[0]);
            }
            write_png(path, w as u32, h as u32, &rgb)
        })();
        windows::Win32::Graphics::Gdi::SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(Some(hwnd), window_dc);
        result
    }
}
