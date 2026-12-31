//! One terminal pane: its emulator, palette, session handles and lifecycle.
//! ConPTY startup runs off the UI thread.
//! A worker hands back the session through the inbox.

use std::io;
use std::sync::Arc;

use turtle_tty_config::{Config, General, Profile, ProfileKind};
use turtle_tty_ipc::SessionKind;
use turtle_tty_theme::Palette;
use turtle_tty_transport::Session;
use turtle_tty_vt::Terminal;

use crate::inbox::{Inbox, OutputPipe, SendHwnd, SessionEvent};

/// One pane: the emulator (UI thread only), its palette, the session
/// handles (writer on the UI thread, control for resize/exit/kill) and the
/// output pipe its reader thread fills.
pub struct Pane {
    pub id: u32,
    pub terminal: Terminal,
    pub palette: Palette,
    pub pipe: Arc<OutputPipe>,
    pub writer: Option<Box<dyn turtle_tty_transport::Writer>>,
    pub control: Option<Box<dyn turtle_tty_transport::Control>>,
    /// OSC 0/2 title (empty until the application sets one).
    pub title: String,
    pub profile: String,
    pub kind: SessionKind,
    pub ipc_id: String,
    pub state: PaneState,
    pub banner_hidden: bool,
    /// Buffer keystrokes until the child is ready.
    pending_input: Vec<u8>,
    decoder: Option<std::sync::mpsc::SyncSender<(u64, Vec<u8>)>>,
    pending_image: Option<(u64, Vec<u8>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneState {
    /// The process is starting.
    Connecting { description: String },
    /// The session is live.
    Running,
    /// The process/connection ended, with a printable reason.
    Exited { reason: String },
}

impl Pane {
    pub fn configure_images(&mut self, requested: bool) {
        let bundled = self.control.as_ref().is_some_and(|c| c.bundled_conpty());
        if requested && !bundled && self.control.is_some() {
            // SAFETY: static nul-terminated string.
            unsafe {
                windows::Win32::System::Diagnostics::Debug::OutputDebugStringW(windows::core::w!(
                    "turtle-tty: images disabled, system ConPTY may rewrite graphics sequences\n"
                ));
            }
        }
        self.terminal.set_images_enabled(requested && bundled);
        if !requested || !bundled {
            self.pending_image = None;
        }
    }

    /// One lazy worker per pane. Never wait for codec work on the window thread.
    pub fn decode_image(&mut self, id: u64, bytes: Vec<u8>, inbox: &Arc<Inbox>) {
        use std::sync::mpsc::TrySendError;
        if !self.terminal.screen().needs_image(id) {
            return;
        }
        let pane = self.id;
        let sender = self.decoder.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>)>(1);
            let inbox = Arc::clone(inbox);
            let _ = std::thread::Builder::new()
                .name("turtle-tty-image".into())
                .spawn(move || {
                    for (id, bytes) in rx {
                        let data = turtle_tty_image::decode(&bytes).ok();
                        inbox.push(SessionEvent::Image { pane, id, data });
                    }
                });
            tx
        });
        // Reserve the second queue slot for the newest frame. During a
        // sidebar animation the last upload is the one that must survive.
        match sender.try_send((id, bytes)) {
            Ok(()) => {}
            Err(TrySendError::Full(job)) => {
                if let Some((old, _)) = self.pending_image.replace(job) {
                    self.terminal.screen_mut().complete_image(old, None);
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                self.terminal.screen_mut().complete_image(id, None)
            }
        }
    }

    pub fn resume_image_decode(&mut self, inbox: &Arc<Inbox>) {
        if let Some((id, bytes)) = self.pending_image.take() {
            self.decode_image(id, bytes, inbox);
        }
    }

    /// Display title: the OSC title, else the profile name.
    pub fn display_title(&self) -> String {
        let own = self.title.trim();
        if own.is_empty() {
            self.profile.clone()
        } else {
            own.to_string()
        }
    }

    /// Use the display title in the taskbar, falling back to the profile
    /// when a shell sends its full executable path.
    pub fn label(&self) -> String {
        if self.title.contains(":\\") || self.title.contains(":/") {
            self.profile.clone()
        } else {
            self.display_title()
        }
    }

    pub fn update_palette(&mut self, palette: Palette) {
        seed_colors(&mut self.terminal, &palette);
        self.palette = palette;
    }

    /// The `SessionInfo` the IPC layer reports for this pane.
    pub fn info(&self) -> turtle_tty_ipc::SessionInfo {
        turtle_tty_ipc::SessionInfo {
            id: self.ipc_id.clone(),
            title: self.display_title(),
            profile: Some(self.profile.clone()),
            kind: self.kind,
            cols: self.terminal.screen().cols(),
            rows: self.terminal.screen().rows(),
            connected: self.state == PaneState::Running,
            exit: match &self.state {
                PaneState::Exited { reason } => Some(reason.clone()),
                _ => None,
            },
        }
    }

    /// Sends bytes to the session (dropped when not running).
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.writer {
            Some(writer) => writer.write_all(bytes),
            None => Ok(()),
        }
    }

    pub fn write_input(&mut self, bytes: &[u8]) -> io::Result<()> {
        let encoded = self.terminal.encoding().encode_input(bytes);
        if self.starting_local() {
            if self.pending_input.len().saturating_add(encoded.len()) > 64 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "local terminal is starting",
                ));
            }
            self.pending_input.extend_from_slice(&encoded);
            return Ok(());
        }
        self.write(&encoded)
    }

    pub fn starting_local(&self) -> bool {
        matches!(self.state, PaneState::Connecting { .. })
    }

    /// True when the pane can accept input.
    pub fn is_running(&self) -> bool {
        self.writer.is_some() && self.state == PaneState::Running
    }

    /// Kills the session (idempotent).
    pub fn terminate(&mut self) {
        self.pipe.close();
        if let Some(control) = &mut self.control {
            control.terminate();
        }
        self.control = None;
        self.writer = None;
    }

    /// The printable exit reason once the pane exited.
    pub fn exit_reason(&self) -> Option<String> {
        match &self.state {
            PaneState::Exited { reason } => Some(reason.clone()),
            _ => None,
        }
    }
}

/// Creates the pane shell for a profile (no session yet). `theme` decides
/// the pane's palette and default colours.
#[expect(
    clippy::too_many_arguments,
    reason = "Keep the public pane constructor compatible with existing callers."
)]
pub fn new_pane(
    id: u32,
    profile_name: &str,
    profile: &Profile,
    general: &General,
    cols: u16,
    rows: u16,
    theme: &turtle_tty_theme::Theme,
    hwnd: SendHwnd,
) -> Pane {
    let mut terminal = Terminal::new(cols, rows, general.scrollback_lines.max(100));
    if let Some(name) = &profile.encoding {
        if let Some(enc) = turtle_tty_vt::Encoding::from_name(name) {
            terminal.set_encoding(enc);
        }
    }
    let palette = Palette::from_theme(theme);
    seed_colors(&mut terminal, &palette);
    let pipe = Arc::new(OutputPipe::new(id));
    pipe.attach(hwnd);
    Pane {
        id,
        terminal,
        palette,
        pipe,
        writer: None,
        control: None,
        title: String::new(),
        profile: profile_name.to_string(),
        kind: match profile.kind {
            ProfileKind::Local => SessionKind::Local,
            ProfileKind::Command => SessionKind::Command,
        },
        ipc_id: turtle_tty_ipc::new_session_id(),
        state: PaneState::Connecting {
            description: "正在启动本地终端 …".into(),
        },
        pending_input: Vec::new(),
        decoder: None,
        pending_image: None,
        banner_hidden: false,
    }
}

fn seed_colors(terminal: &mut Terminal, palette: &Palette) {
    fn color(rgb: u32) -> turtle_tty_model::Color {
        let [_, r, g, b] = rgb.to_be_bytes();
        turtle_tty_model::Color::rgb(r, g, b)
    }
    terminal.set_default_colors(color(palette.foreground), color(palette.background));
    terminal.set_palette(&palette.table.map(color));
}

/// Wires a freshly connected `Session` into a pane: stores writer/control
/// and starts the reader thread.
pub fn attach_session(pane: &mut Pane, session: Session, inbox: &Arc<Inbox>) -> Result<(), String> {
    let Session {
        reader,
        mut writer,
        control,
    } = session;
    if !pane.pending_input.is_empty() {
        writer
            .write_all(&std::mem::take(&mut pane.pending_input))
            .map_err(|e| format!("cannot send queued input: {e}"))?;
    }
    let pane_id = pane.id;
    let pipe = pane.pipe.clone();
    let inbox = inbox.clone();
    std::thread::Builder::new()
        .name(format!("turtle-tty-reader-{pane_id}"))
        .spawn(move || {
            let mut reader = reader;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if !pipe.push(buf.split_at(n).0) {
                            break;
                        }
                    }
                }
            }
            inbox.push(SessionEvent::Exited {
                pane: pane_id,
                status: None,
            });
        })
        .map_err(|e| format!("cannot start reader: {e}"))?;
    pane.writer = Some(writer);
    pane.control = Some(control);
    pane.state = PaneState::Running;
    Ok(())
}

/// Opens a session in a worker. Dropping the join handle detaches it.
pub fn open_session(
    pane: &mut Pane,
    profile: &Profile,
    config: &Config,
    inbox: &Arc<Inbox>,
) -> Result<(), String> {
    let cols = pane.terminal.screen().cols();
    let rows = pane.terminal.screen().rows();
    let (pane, general, profile, inbox) = (
        pane.id,
        config.general.clone(),
        profile.clone(),
        inbox.clone(),
    );
    std::thread::Builder::new()
        .name(format!("turtle-tty-local-start-{pane}"))
        .spawn(move || {
            let session = turtle_tty_cli::spawn_local(&profile, &general, cols, rows);
            inbox.push(SessionEvent::Connected { pane, session });
        })
        .map_err(|e| format!("cannot start terminal worker: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use turtle_tty_vt::Event;

    fn test_pane() -> Pane {
        new_pane(
            1,
            "test",
            &Profile::default(),
            &General::default(),
            80,
            24,
            &turtle_tty_theme::Theme::default(),
            SendHwnd(0),
        )
    }

    #[test]
    fn label_uses_the_title_without_a_profile_prefix() {
        let mut pane = test_pane();
        pane.title = "  editor  ".into();
        assert_eq!(pane.label(), "editor");

        for title in ["", "  ", r"C:\cmd.exe", "C:/cmd.exe"] {
            pane.title = title.into();
            assert_eq!(pane.label(), "test");
        }
    }

    #[test]
    fn busy_decoder_keeps_final_sidebar_frame() {
        let mut pane = test_pane();
        pane.terminal.set_images_enabled(true);
        let inbox = Arc::new(Inbox::new());
        // Hold the worker so a burst deterministically fills the queue.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        pane.decoder = Some(tx);
        let mut last = 0;
        for width in 1..=16 {
            let cmd = format!(concat!(
                "\x1b_Ga=d,d=I,i=49408,q=2;\x1b\\",
                "\x1b_Ga=T,t=d,f=100,i=49408,q=2,c={},r=3,C=1;",
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC\x1b\\"
            ), width);
            pane.terminal.feed(cmd.as_bytes(), &mut vec![]);
            let Event::Image { id, bytes } = pane.terminal.drain_events().pop().unwrap() else {
                panic!()
            };
            pane.decode_image(id, bytes, &inbox);
            last = id;
        }
        let (first, _) = rx.try_recv().unwrap();
        assert_ne!(first, last);
        pane.terminal.screen_mut().complete_image(first, None);
        pane.resume_image_decode(&inbox);
        let (id, bytes) = rx.try_recv().unwrap();
        assert_eq!(id, last);
        pane.terminal
            .screen_mut()
            .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
        let (p, _) = pane.terminal.screen().image_strips(2).next().unwrap();
        assert_eq!(p.cols, 16);
        assert!(p.data.is_some());
    }
}
