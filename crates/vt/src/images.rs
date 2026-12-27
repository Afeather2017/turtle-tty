//! OSC 1337 File. Reserve cells synchronously so later bytes in the same
//! read can already scroll or erase the image. Only the owner decodes pixels.
use crate::{base64, screen::Slot, terminal::State, Event, ImageData, Screen, Terminal, MAX_COLS};
use turtle_tty_image::{dimensions, MAX_FILE};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

const MAX_PAYLOAD: usize = 12 * 1024 * 1024;
const MAX_RESIDENT: usize = 128 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 256;

/// Append one unwrapped, BEL-terminated inline image.
pub fn encode_image(bytes: &[u8], width: Option<u16>, out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b]1337;File=inline=1");
    if let Some(n) = width {
        out.extend_from_slice(format!(";width={n}").as_bytes());
    }
    out.push(b':');
    base64::encode(bytes, out);
    out.push(7);
}

#[derive(Debug, Default)]
pub(crate) struct Payload {
    width: Option<u16>,
    bytes: Vec<u8>,
    received: usize,
    bits: u8,
    acc: u16,
    pads: u8,
}

impl Payload {
    fn parse(header: &[u8]) -> Option<Self> {
        let mut width = None;
        let mut inline = false;
        for arg in std::str::from_utf8(header).ok()?.split(';') {
            match arg.split_once('=') {
                Some(("inline", v)) => inline = v == "1",
                Some(("width", "auto")) => width = None,
                Some(("width", v)) => {
                    let n = v.parse().ok()?;
                    if !(1..=MAX_COLS).contains(&n) {
                        return None;
                    }
                    width = Some(n);
                }
                _ => {}
            }
        }
        inline.then_some(Self {
            width,
            ..Self::default()
        })
    }

    pub(crate) fn push(&mut self, c: u32) -> bool {
        self.received += 1;
        if self.received > MAX_PAYLOAD || c > 127 {
            return false;
        }
        let c = c as u8;
        if c.is_ascii_whitespace() {
            return true;
        }
        if c == b'=' {
            self.pads += 1;
            return self.pads <= 2;
        }
        let v = base64::value(c);
        if self.pads != 0 || v > 63 {
            return false;
        }
        self.acc = (self.acc << 6) | u16::from(v);
        self.bits += 6;
        if self.bits >= 8 {
            if self.bytes.len() == MAX_FILE {
                return false;
            }
            self.bits -= 8;
            self.bytes.push((self.acc >> self.bits) as u8);
        }
        true
    }

    fn complete(&self) -> bool {
        self.bits == self.pads * 2 && self.acc & ((1 << self.bits) - 1) == 0
    }
}

#[derive(Clone, Debug)]
pub struct ImagePlacement {
    pub id: u64,
    pub anchor: u64,
    pub col: u16,
    pub cols: u16,
    pub rows: u16,
    pub data: Option<Arc<ImageData>>,
    size: usize,
}

impl Slot {
    pub(crate) fn drop_images(&mut self, images: &mut BTreeMap<u64, ImagePlacement>) {
        for (id, _) in self.strips.drain(..) {
            images.remove(&id);
        }
    }
}

impl Screen {
    pub fn image_strips(&self, row: u16) -> impl Iterator<Item = (&ImagePlacement, u16)> {
        self.visible_slot(row)
            .into_iter()
            .flat_map(|s| &s.strips)
            .filter_map(|&(id, offset)| Some((self.images.get(&id)?, offset)))
    }

    /// A late decoder cannot recreate an erased placement.
    pub fn complete_image(&mut self, id: u64, result: Option<ImageData>) {
        if let Some(data) = result {
            if let Some(p) = self.images.get_mut(&id) {
                p.data = Some(Arc::new(data));
            }
        } else {
            self.images.remove(&id);
        }
    }

    #[inline]
    pub(crate) fn touch_images(&mut self, row: u16, range: Range<u16>) {
        if range.is_empty()
            || self
                .lines
                .get(row as usize)
                .is_none_or(|slot| slot.strips.is_empty())
        {
            return;
        }
        // Other strips carry only ids. Stale ids are ignored by image_strips
        // and removed on the next write, resize, or slot reuse.
        self.lines[row as usize].strips.retain(|&(id, _)| {
            let Some(p) = self.images.get(&id) else {
                return false;
            };
            if range.start < p.col + p.cols && p.col < range.end {
                self.images.remove(&id);
                false
            } else {
                true
            }
        });
    }
}

impl Terminal {
    pub fn set_images_enabled(&mut self, enabled: bool) {
        self.images_enabled = enabled;
        if !enabled {
            self.image = None;
            self.screen.images.clear();
        }
    }

    pub(crate) fn start_image(&mut self) {
        self.state = State::Image;
        self.image = if self.images_enabled && !self.osc_truncated {
            Payload::parse(&self.osc[b"1337;File=".len()..])
        } else {
            None
        };
        self.osc.clear();
    }

    pub(crate) fn finish_image(&mut self) {
        self.state = State::Ground;
        let Some(image) = self.image.take().filter(Payload::complete) else {
            return;
        };
        let Ok((w, h)) = dimensions(&image.bytes) else {
            return;
        };
        let (cw, ch) = match self.cell_px {
            (0, _) | (_, 0) => (8, 16),
            (x, y) => (x as u64, y as u64),
        };
        let wrap = self.pending_wrap && self.modes.autowrap;
        let col = if wrap { 0 } else { self.screen.cursor.col };
        let cols = image
            .width
            .unwrap_or_else(|| (u64::from(w).div_ceil(cw) as u16).min(self.screen.cols - col));
        let rows = (u64::from(cols) * cw * u64::from(h)).div_ceil(ch * u64::from(w));
        // Bound layout work even for an extremely tall, narrow thumbnail.
        if rows > 4096 {
            return;
        }
        let rows = rows as u16;
        if wrap {
            self.screen_mut_col0();
            self.index();
        }
        self.pending_wrap = false;
        let id = self.screen.fresh_id();
        let anchor = self.screen.lines[self.screen.cursor.row as usize].id;
        let size = (w * h * 4) as usize;
        let images = &mut self.screen.images;
        let mut total: usize = images.values().map(|p| p.size).sum();
        while images.len() >= MAX_PLACEMENTS || total + size > MAX_RESIDENT {
            let Some((_, old)) = images.pop_first() else {
                break;
            };
            total -= old.size;
        }
        images.insert(
            id,
            ImagePlacement {
                id,
                anchor,
                col,
                cols,
                rows,
                data: None,
                size,
            },
        );
        for offset in 0..rows {
            if offset != 0 {
                self.index();
            }
            if !self.screen.images.contains_key(&id) {
                return;
            }
            let row = self.screen.cursor.row;
            self.screen.touch_images(row, col..col + cols);
            self.screen.lines[row as usize].strips.push((id, offset));
        }
        let end = col + cols;
        self.screen.cursor.col = end.min(self.screen.cols - 1);
        self.pending_wrap = end >= self.screen.cols;
        self.push_event(Event::Image {
            id,
            bytes: image.bytes,
        });
    }
}
