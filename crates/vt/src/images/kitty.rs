//! Direct PNG transfers over APC G. No terminal-side paths or shared memory.
//! A packet is small even when an upload spans thousands of packets.
use super::{dimensions, Event, Layout, Payload, State, StoredImage, Terminal, MAX_COLS};

const MAX_HEADER: usize = 256;
const MAX_CHUNK: usize = 4096;

#[derive(Debug, Default)]
struct Command {
    action: Option<u8>,
    number: Option<u32>,
    layout: Layout,
    png: bool,
    delete: Option<u8>,
    more: bool,
    quiet: u8,
}

#[derive(Debug)]
pub(crate) struct Upload {
    command: Command,
    payload: Payload,
}

impl Command {
    fn parse(header: &str) -> Option<Self> {
        let mut cmd = Self::default();
        for field in header.split(',') {
            let (key, value) = field.split_once('=')?;
            match (key, value) {
                ("a", "T" | "t" | "q" | "p" | "d") => cmd.action = Some(value.as_bytes()[0]),
                ("t", "d") => {}
                ("f", "100") => cmd.png = true,
                ("i", n) => cmd.number = Some(n.parse::<u32>().ok().filter(|&n| n != 0)?),
                ("c", n) => {
                    cmd.layout.cols = Some(n.parse().ok().filter(|n| (1..=MAX_COLS).contains(n))?)
                }
                ("r", n) => {
                    cmd.layout.rows = Some(n.parse().ok().filter(|n| (1..=4096).contains(n))?)
                }
                ("C", "0" | "1") => cmd.layout.keep_cursor = value == "1",
                ("m", "0" | "1") => cmd.more = value == "1",
                ("q", "0" | "1" | "2") => cmd.quiet = value.as_bytes()[0] - b'0',
                ("d", "i" | "I") => cmd.delete = Some(value.as_bytes()[0]),
                // Includes unsupported transmission media, compression, virtual
                // placements, crops and animations. Never reinterpret as PNG.
                _ => return None,
            }
        }
        Some(cmd)
    }
}

impl Terminal {
    pub(crate) fn apc_start(&mut self) {
        self.osc.clear();
        self.state = if self.images_enabled {
            State::Apc
        } else {
            State::SosPmApc
        };
    }

    pub(crate) fn apc_put(&mut self, c: u32) {
        if c > 127
            || (self.osc.is_empty() && c != u32::from(b'G'))
            || self.osc.len() >= 2 + MAX_HEADER + MAX_CHUNK
        {
            self.kitty_upload = None;
            self.state = State::SosPmApc;
        } else {
            self.osc.push(c as u8);
        }
    }

    pub(crate) fn finish_apc(&mut self) {
        self.state = State::Ground;
        let previous = self.kitty_upload.take();
        if !self.images_enabled {
            return;
        }
        let packet = std::mem::take(&mut self.osc);
        if let Some(command) = self.kitty_packet(&packet, previous) {
            if let Some(number) = command.number.filter(|_| command.quiet == 0) {
                self.reply.extend_from_slice(b"\x1b_Gi=");
                self.push_decimal(number);
                self.reply.extend_from_slice(b";OK\x1b\\");
            }
        }
        self.osc = packet;
        self.osc.clear();
    }

    fn kitty_packet(&mut self, packet: &[u8], previous: Option<Upload>) -> Option<Command> {
        let packet = std::str::from_utf8(packet).ok()?.strip_prefix('G')?;
        let (header, chunk) = packet.split_once(';').unwrap_or((packet, ""));
        if header.len() > MAX_HEADER || chunk.len() > MAX_CHUNK {
            return None;
        }
        let command = Command::parse(header)?;
        let more = command.more;
        let mut upload = match command.action {
            Some(b'd' | b'p') if !more && chunk.is_empty() => {
                let id = self.screen.upload_id(command.number?)?;
                match (command.action, command.delete) {
                    (Some(b'd'), Some(b'I')) => self.screen.remove_upload(id),
                    (Some(b'd'), Some(b'i')) => {
                        self.screen.images.retain(|_, p| p.source != Some(id))
                    }
                    (Some(b'p'), None) => {
                        let size = self.screen.kitty_images.get(&id)?.dimensions;
                        self.place_image(size, &command.layout, Some(id))?;
                        return Some(command);
                    }
                    _ => return None,
                }
                return None;
            }
            Some(b'T' | b't' | b'q') | None if command.png && command.delete.is_none() => Upload {
                command,
                payload: Payload::default(),
            },
            None if header
                .split(',')
                .all(|field| field.starts_with("m=") || field.starts_with("q=")) =>
            {
                previous?
            }
            _ => return None,
        };
        if chunk.is_empty() || !chunk.bytes().all(|b| upload.payload.push(u32::from(b))) {
            return None;
        }
        if more {
            self.kitty_upload = Some(upload);
            return None;
        }
        if !upload.payload.complete() || !upload.payload.bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let size = dimensions(&upload.payload.bytes).ok()?;
        let command = upload.command;
        if command.action == Some(b'q') {
            return Some(command);
        }

        let id = if let Some(number) = command.number {
            if let Some(old) = self.screen.upload_id(number) {
                self.screen.remove_upload(old);
            }
            self.screen.reserve_image((size.0 * size.1 * 4) as usize);
            let id = self.screen.fresh_id();
            self.screen.kitty_images.insert(
                id,
                StoredImage {
                    number,
                    alternate: self.screen.alternate,
                    dimensions: size,
                    data: None,
                },
            );
            if command.action == Some(b'T')
                && self.place_image(size, &command.layout, Some(id)).is_none()
            {
                self.screen.remove_upload(id);
                return None;
            }
            id
        } else if command.action == Some(b'T') {
            self.place_image(size, &command.layout, None)?
        } else {
            return None;
        };
        self.push_event(Event::Image {
            id,
            bytes: upload.payload.bytes,
        });
        Some(command)
    }
}
