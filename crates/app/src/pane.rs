//! One terminal pane: its emulator, palette, session handles and lifecycle.
//! Probing ConPTY, loading host keys and connecting all run off the UI thread.
//! A worker hands back the session through the inbox.

use std::io;
use std::sync::Arc;

use putty_config::{Config, General, Profile, ProfileKind};
use putty_ipc::SessionKind;
use putty_ssh::{KnownHosts, Prompter, SshTarget};
use putty_theme::Palette;
use putty_transport::Session;
use putty_vt::Terminal;

use crate::inbox::{Inbox, OutputPipe, SendHwnd, SessionEvent};

/// One pane: the emulator (UI thread only), its palette, the session
/// handles (writer on the UI thread, control for resize/exit/kill) and the
/// output pipe its reader thread fills.
pub struct Pane {
    pub id: u32,
    pub terminal: Terminal,
    pub palette: Palette,
    pub pipe: Arc<OutputPipe>,
    pub writer: Option<Box<dyn putty_transport::Writer>>,
    pub control: Option<Box<dyn putty_transport::Control>>,
    /// OSC 0/2 title (empty until the application sets one).
    pub title: String,
    pub profile: String,
    pub kind: SessionKind,
    pub host: Option<String>,
    pub ipc_id: String,
    pub state: PaneState,
    pub banner_hidden: bool,
    /// Preserve typing during the initial local ConPTY probe. Never queue
    /// input for SSH while it is asking the user to verify the host.
    pending_input: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneState {
    /// The process is starting or SSH is still connecting (banner shows the description).
    Connecting { description: String },
    /// The session is live.
    Running,
    /// The process/connection ended, with a printable reason.
    Exited { reason: String },
}

impl Pane {
    /// Display title: the OSC title, else the profile name.
    pub fn display_title(&self) -> String {
        let own = self.title.trim();
        if own.is_empty() {
            self.profile.clone()
        } else {
            own.to_string()
        }
    }

    /// Shells often send the whole executable path. Keep the profile
    /// visible and retain succinct titles (e.g. an editor or a directory).
    pub fn label(&self) -> String {
        let title = self.title.trim();
        if title.is_empty()
            || title == self.profile
            || title.contains(":\\")
            || title.contains(":/")
        {
            return self.profile.clone();
        }
        format!("{}  ·  {}", self.profile, title)
    }

    pub fn update_palette(&mut self, palette: Palette) {
        seed_colors(&mut self.terminal, &palette);
        self.palette = palette;
    }

    /// The `SessionInfo` the IPC layer reports for this pane.
    pub fn info(&self) -> putty_ipc::SessionInfo {
        putty_ipc::SessionInfo {
            id: self.ipc_id.clone(),
            title: self.display_title(),
            profile: Some(self.profile.clone()),
            kind: self.kind,
            host: self.host.clone(),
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
            if self.pending_input.len() + encoded.len() > 64 * 1024 {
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
        self.kind != SessionKind::Ssh && matches!(self.state, PaneState::Connecting { .. })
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
pub fn new_pane(
    id: u32,
    profile_name: &str,
    profile: &Profile,
    general: &General,
    cols: u16,
    rows: u16,
    theme: &putty_theme::Theme,
    hwnd: SendHwnd,
) -> Pane {
    let mut terminal = Terminal::new(cols, rows, general.scrollback_lines.max(100));
    if let Some(name) = &profile.encoding {
        if let Some(enc) = putty_vt::Encoding::from_name(name) {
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
            ProfileKind::Ssh => SessionKind::Ssh,
            ProfileKind::Local => SessionKind::Local,
            ProfileKind::Command => SessionKind::Command,
        },
        host: profile.host.clone(),
        ipc_id: putty_ipc::new_session_id(),
        state: PaneState::Connecting {
            description: connecting_text(profile),
        },
        pending_input: Vec::new(),
        banner_hidden: false,
    }
}

fn seed_colors(terminal: &mut Terminal, palette: &Palette) {
    fn color(rgb: u32) -> putty_model::Color {
        putty_model::Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }
    terminal.set_default_colors(color(palette.foreground), color(palette.background));
    terminal.set_palette(&palette.table.map(color));
}

fn connecting_text(profile: &Profile) -> String {
    match profile.kind {
        ProfileKind::Ssh => {
            let user = profile.user.clone().unwrap_or_default();
            let host = profile.host.clone().unwrap_or_default();
            format!("正在连接 {user}@{host} …")
        }
        _ => "正在启动本地终端 …".to_string(),
    }
}

/// Missing files are handled by KnownHosts. Never truncate a file on a racing create.
pub fn ensure_known_hosts(target: &SshTarget) -> Result<KnownHosts, String> {
    let path = target
        .known_hosts_path
        .clone()
        .unwrap_or_else(putty_ssh::default_known_hosts_path);
    KnownHosts::load(&path).map_err(|e| format!("cannot load {}: {e}", path.display()))
}

/// Starts the SSH connector thread: connects and reports through the
/// inbox. `prompter` shows the password/host-key dialogs (or is injected
/// by tests). The thread owns nothing the UI needs — its result comes back
/// as a [`SessionEvent::Connected`].
pub fn spawn_ssh_thread(
    pane: u32,
    target: SshTarget,
    prompter: Arc<dyn Prompter>,
    inbox: Arc<Inbox>,
) -> Result<std::thread::JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name(format!("putty-ssh-connect-{pane}"))
        .spawn(move || {
            let mapped = ensure_known_hosts(&target).and_then(|known| {
                putty_ssh::connect(&target, prompter, Arc::new(known))
                    .map_err(|e| format!("cannot connect: {e}"))
            });
            inbox.push(SessionEvent::Connected {
                pane,
                session: mapped,
            });
        })
        .map_err(|e| format!("cannot start SSH connector: {e}"))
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
        .name(format!("putty-reader-{pane_id}"))
        .spawn(move || {
            let mut reader = reader;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if !pipe.push(&buf[..n]) {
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
    prompter: Arc<dyn Prompter>,
) -> Result<(), String> {
    let cols = pane.terminal.screen().cols();
    let rows = pane.terminal.screen().rows();
    match profile.kind {
        ProfileKind::Local | ProfileKind::Command => {
            let (pane, general, profile, inbox) = (
                pane.id,
                config.general.clone(),
                profile.clone(),
                inbox.clone(),
            );
            std::thread::Builder::new()
                .name(format!("putty-local-start-{pane}"))
                .spawn(move || {
                    let session = putty_cli::spawn_local(&profile, &general, cols, rows);
                    inbox.push(SessionEvent::Connected { pane, session });
                })
                .map_err(|e| format!("cannot start terminal worker: {e}"))?;
            Ok(())
        }
        ProfileKind::Ssh => {
            let target = putty_cli::ssh_target(profile, config, cols, rows)?;
            spawn_ssh_thread(pane.id, target, prompter, inbox.clone())?;
            Ok(())
        }
    }
}
