//! Route session commands to the window that reported the session.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "Win32 process startup needs the structure size and double-escaped argument lengths."
)]

use turtle_tty_ipc::{IpcClient, IpcError, Request, Response, SessionsResult};

use std::time::{Duration, Instant};

pub trait IpcLink {
    fn request(&mut self, req: &Request) -> Result<Response, IpcError>;
    fn open_window(
        &mut self,
        profile: &str,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<Response, IpcError>;
}

#[derive(Default)]
pub struct LiveLink {
    windows: Vec<(IpcClient, Vec<String>)>,
}

impl LiveLink {
    pub fn new() -> Self {
        Self::default()
    }

    fn sessions(&mut self) -> Result<SessionsResult, IpcError> {
        self.windows.clear();
        let mut sessions = Vec::new();
        for client in turtle_tty_ipc::window_clients() {
            let result: SessionsResult = client.request(&Request::Sessions)?.into_typed()?;
            self.windows.push((
                client,
                result.sessions.iter().map(|s| s.id.clone()).collect(),
            ));
            sessions.extend(result.sessions);
        }
        if self.windows.is_empty() {
            return Err(IpcError::not_running("no running windows"));
        }
        Ok(SessionsResult { sessions })
    }
}

impl IpcLink for LiveLink {
    fn request(&mut self, req: &Request) -> Result<Response, IpcError> {
        match req {
            Request::Sessions => Ok(Response::ok(&self.sessions()?)),
            Request::Send { session, .. }
            | Request::Wait { session, .. }
            | Request::Close { session }
            | Request::Capture { session, .. }
            | Request::Resize { session, .. } => {
                if self.windows.is_empty() {
                    self.sessions()?;
                }
                let (client, _) = self
                    .windows
                    .iter()
                    .find(|(_, ids)| ids.contains(session))
                    .ok_or_else(|| IpcError::not_found(format!("no session {session:?}")))?;
                client.request(req)
            }
            _ => {
                let mut clients = turtle_tty_ipc::window_clients();
                let first = clients
                    .next()
                    .ok_or_else(|| IpcError::not_running("no running windows"))?;
                let result = first.request(req)?;
                if matches!(
                    req,
                    Request::Quit | Request::ReloadConfig | Request::SetTheme { name: Some(_) }
                ) {
                    for client in clients {
                        client.request(req)?.into_result()?;
                    }
                }
                Ok(result)
            }
        }
    }

    fn open_window(
        &mut self,
        profile: &str,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<Response, IpcError> {
        let config = turtle_tty_config::Config::load_from(
            &turtle_tty_config::config_dir().join("config.toml"),
        )
        .map_err(|e| IpcError::bad_request(e.to_string()))?
        .config;
        if !config.profiles.contains_key(profile)
            && !(config.profiles.is_empty() && profile == "local")
        {
            return Err(IpcError::not_found(format!("no profile named {profile:?}")));
        }
        let pid =
            start_gui_detached(Some(profile)).map_err(|e| IpcError::internal(e.to_string()))?;
        let (pipe, token) = turtle_tty_ipc::window_endpoint(pid)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let client = loop {
            if let Ok(client) = IpcClient::connect_to(&pipe, &token) {
                break client;
            }

            if Instant::now() >= deadline {
                return Err(IpcError::timeout("window did not start within 8 s"));
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        let read_session = || {
            client
                .request(&Request::Sessions)?
                .into_typed::<SessionsResult>()?
                .sessions
                .pop()
                .ok_or_else(|| IpcError::internal("window has no session"))
        };
        let mut session = read_session()?;
        if cols.is_some() || rows.is_some() {
            client
                .request(&Request::Resize {
                    session: session.id.clone(),
                    cols: cols.unwrap_or(session.cols),
                    rows: rows.unwrap_or(session.rows),
                })?
                .into_result()?;
            session = read_session()?;
        }
        Ok(Response::ok(serde_json::json!({"session":session})))
    }
}

/// Spawns another copy of this executable detached (no console window: the
/// binary is windows-subsystem; no console is allocated for GUI runs).
pub fn start_gui_detached(profile: Option<&str>) -> std::io::Result<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateProcessW, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    // A caller waiting for EOF on a redirected pipe must not wait for
    // the lifetime of the GUI. Null stdio alone still inherits other
    // inheritable handles. Explicitly disable all handle inheritance.
    let exe = std::env::current_exe()?.with_file_name("turtle-tty.exe");
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    // The profile is the final argument. Quote embedded quotes and trailing slashes.
    let mut args = String::from(" --start-for-cli");
    if let Some(name) = profile {
        args.push_str(" \"");
        let mut slashes = 0;
        for c in name.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            let count = if c == '"' { 2 * slashes + 1 } else { slashes };
            args.extend(std::iter::repeat_n('\\', count));
            slashes = 0;
            args.push(c);
        }
        args.extend(std::iter::repeat_n('\\', slashes * 2));
        args.push('"');
    }
    let mut command: Vec<u16> = std::iter::once(u16::from(b'"'))
        .chain(exe.as_os_str().encode_wide())
        .chain([u16::from(b'"')])
        .chain(args.encode_utf16())
        .chain(Some(0))
        .collect();
    let info = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: both strings are NUL terminated. Windows can modify the
    // command buffer. The returned handles belong to this caller.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            None,
            PCWSTR::null(),
            &info,
            &mut child,
        )
        .map_err(std::io::Error::other)?;
        let _ = CloseHandle(child.hThread);
        let _ = CloseHandle(child.hProcess);
    }
    Ok(child.dwProcessId)
}
