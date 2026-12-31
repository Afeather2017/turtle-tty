//! OSC 1337 File and Kitty graphics. Reserve cells synchronously so later bytes in the same
//! read can already scroll or erase the image. Only the owner decodes pixels.
use crate::{base64, screen::Slot, terminal::State, Event, ImageData, Screen, Terminal, MAX_COLS};
use std::{collections::BTreeMap, ops::Range, sync::Arc};
use turtle_tty_image::{dimensions, MAX_FILE};

mod kitty;
pub(crate) use kitty::Upload;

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
    /// With explicit Kitty rows, scale to the full cell rectangle, even if clipped.
    pub target_rows: Option<u16>,
    pub data: Option<Arc<ImageData>>,
    /// Stable internal upload id. A move creates a fresh placement id.
    source: Option<u64>,
    size: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredImage {
    number: u32,
    alternate: bool,
    dimensions: (u32, u32),
    data: Option<Arc<ImageData>>,
}

#[derive(Default, Debug)]
struct Layout {
    cols: Option<u16>,
    rows: Option<u16>,
    keep_cursor: bool,
}

impl Slot {
    pub(crate) fn drop_images(&mut self, images: &mut BTreeMap<u64, ImagePlacement>) {
        for (id, _) in self.strips.drain(..) {
            images.remove(&id);
        }
    }
}

impl Screen {
    /// An erase, deletion or newer upload can supersede a queued decode.
    pub fn needs_image(&self, id: u64) -> bool {
        self.images
            .get(&id)
            .is_some_and(|p| p.source.is_none() && p.data.is_none())
            || self.kitty_images.get(&id).is_some_and(|p| p.data.is_none())
    }

    pub fn image_strips(&self, row: u16) -> impl Iterator<Item = (&ImagePlacement, u16)> {
        self.visible_slot(row)
            .into_iter()
            .flat_map(|s| &s.strips)
            .filter_map(|&(id, offset)| Some((self.images.get(&id)?, offset)))
    }

    /// Return the whole image, including when only part of it is on screen.
    pub fn image_at(&self, col: u16, row: u16) -> Option<Arc<ImageData>> {
        self.image_strips(row)
            .find(|(p, _)| (p.col..p.col + p.cols).contains(&col))?
            .0
            .data
            .clone()
    }

    pub fn recent_image(&self) -> Option<Arc<ImageData>> {
        self.recent_image.as_ref().map(|(_, data)| Arc::clone(data))
    }

    // A Kitty upload can precede its placement, or finish decoding after it.
    // Order by placement so a slow decode cannot replace a newer preview.
    fn remember_placement(&mut self, id: u64) {
        if self
            .recent_image
            .as_ref()
            .is_some_and(|(last, _)| *last >= id)
        {
            return;
        }
        if let Some(data) = self.images.get(&id).and_then(|p| p.data.as_ref()) {
            self.recent_image = Some((id, Arc::clone(data)));
        }
    }

    /// A late decoder cannot recreate an erased placement.
    pub fn complete_image(&mut self, id: u64, result: Option<ImageData>) {
        let data = result.map(Arc::new);
        if let Some(stored) = self.kitty_images.get_mut(&id) {
            stored.data = data.clone();
            if let Some(p) = self.images.values_mut().find(|p| p.source == Some(id)) {
                p.data = data.clone();
                let placement = p.id;
                self.remember_placement(placement);
            }
            if data.is_none() {
                self.remove_upload(id);
            }
        } else if data.is_none() {
            self.images.remove(&id);
        } else if let Some(p) = self.images.get_mut(&id) {
            p.data = data;
            self.remember_placement(id);
        }
    }

    fn remove_upload(&mut self, id: u64) {
        self.kitty_images.remove(&id);
        self.images.retain(|_, p| p.source != Some(id));
    }

    // Count a named upload once, even while it has no placement. A named
    // placement always has a newer id than the corresponding upload.
    fn reserve_image(&mut self, size: usize) {
        let mut total = self.images.values().map(|p| p.size).sum::<usize>();
        let mut count = self.images.values().filter(|p| p.source.is_none()).count();
        for stored in self.kitty_images.values() {
            let (w, h) = stored.dimensions;
            total += (w * h * 4) as usize;
            count += 1;
        }
        while count >= MAX_PLACEMENTS || total + size > MAX_RESIDENT {
            let first = self.images.keys().next().copied().unwrap_or(u64::MAX);
            if let Some((&id, stored)) = self
                .kitty_images
                .first_key_value()
                .filter(|(&id, _)| id < first)
            {
                let (w, h) = stored.dimensions;
                total -= (w * h * 4) as usize;
                self.remove_upload(id);
            } else if let Some((_, old)) = self.images.pop_first() {
                total -= old.size;
            } else {
                break;
            }
            count -= 1;
        }
        // The last placement can outlive its upload. Drop that extra reference
        // under cache pressure unless its pixels are still accounted for.
        if let Some((_, last)) = &self.recent_image {
            if (count + 1 >= MAX_PLACEMENTS || total + size + last.pixels().len() > MAX_RESIDENT)
                && !self
                    .images
                    .values()
                    .any(|p| p.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, last)))
                && !self
                    .kitty_images
                    .values()
                    .any(|p| p.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, last)))
            {
                self.recent_image = None;
            }
        }
    }

    fn upload_id(&self, number: u32) -> Option<u64> {
        self.kitty_images.iter().find_map(|(&id, stored)| {
            (stored.number == number && stored.alternate == self.alternate).then_some(id)
        })
    }

    fn attach_strip(&mut self, id: u64, row: u16, offset: u16, range: Range<u16>) {
        self.touch_images(row, range);
        self.lines[row as usize].strips.push((id, offset));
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
            self.kitty_upload = None;
            self.screen.images.clear();
            self.screen.kitty_images.clear();
            self.screen.recent_image = None;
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
        let layout = Layout {
            cols: image.width,
            ..Layout::default()
        };
        if let Some(id) = self.place_image((w, h), &layout, None) {
            self.push_event(Event::Image {
                id,
                bytes: image.bytes,
            });
        }
    }

    fn place_image(
        &mut self,
        (w, h): (u32, u32),
        layout: &Layout,
        source: Option<u64>,
    ) -> Option<u64> {
        let (cw, ch) = match self.cell_px {
            (0, _) | (_, 0) => (8, 16),
            (x, y) => (u64::from(x), u64::from(y)),
        };
        let wrap = !layout.keep_cursor && self.pending_wrap && self.modes.autowrap;
        let col = if wrap { 0 } else { self.screen.cursor.col };
        let cols = match (layout.cols, layout.rows) {
            (Some(n), _) => n,
            (None, Some(n)) => (u64::from(n) * ch * u64::from(w))
                .div_ceil(cw * u64::from(h))
                .min(u64::from(MAX_COLS)) as u16,
            (None, None) => (u64::from(w).div_ceil(cw) as u16).min(self.screen.cols - col),
        };
        let rows = layout
            .rows
            .map(u64::from)
            .unwrap_or_else(|| (u64::from(cols) * cw * u64::from(h)).div_ceil(ch * u64::from(w)));
        // Bound layout work even for an extremely tall, narrow thumbnail.
        if rows > 4096 {
            return None;
        }
        let rows = if layout.keep_cursor {
            (rows as u16).min(self.screen.rows - self.screen.cursor.row)
        } else {
            rows as u16
        };
        if wrap {
            self.screen_mut_col0();
            self.index();
        }
        let (size, data) = if let Some(upload) = source {
            let stored = self.screen.kitty_images.get(&upload)?;
            self.screen.images.retain(|_, p| p.source != source);
            (0, stored.data.clone())
        } else {
            let size = (w * h * 4) as usize;
            self.screen.reserve_image(size);
            (size, None)
        };
        let id = self.screen.fresh_id();
        let top = self.screen.cursor.row;
        let anchor = self.screen.lines[top as usize].id;
        self.screen.images.insert(
            id,
            ImagePlacement {
                id,
                anchor,
                col,
                cols,
                rows,
                target_rows: layout.rows,
                data,
                source,
                size,
            },
        );
        for offset in 0..rows {
            let row = if layout.keep_cursor {
                top + offset
            } else {
                if offset != 0 {
                    self.index();
                }
                self.screen.cursor.row
            };
            self.screen.images.get(&id)?;
            self.screen.attach_strip(id, row, offset, col..col + cols);
        }
        self.screen.remember_placement(id);
        if !layout.keep_cursor {
            let end = col + cols;
            self.screen.cursor.col = end.min(self.screen.cols - 1);
            self.pending_wrap = end >= self.screen.cols;
        }
        Some(id)
    }
}
