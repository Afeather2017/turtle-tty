//! The Windows plumbing: pipe name, the security descriptor (current user
//! + SYSTEM + Administrators only), the token file, randomness.

#![expect(
    clippy::as_conversions,
    reason = "Win32 security descriptors require typed pointer casts and DWORD sizes."
)]

use std::ffi::c_void;
use std::path::PathBuf;

use turtle_tty_config::state_dir;

use crate::schema::{ErrorCode, IpcError};

/// The default pipe name: `\\.\pipe\turtle-tty-<current user SID>`, so
/// different users on one machine never share a control channel.
pub fn pipe_name() -> String {
    match current_user_sid() {
        Ok(sid) => format!("\\\\.\\pipe\\turtle-tty-{sid}"),
        // Without a SID (token failure) the pipe would be shared; refuse
        // the ambiguous name and let the caller fail with a clear error.
        Err(_) => String::new(),
    }
}

/// The default token file: `<state_dir>\ipc-token` (so
/// `%LOCALAPPDATA%\turtle-tty\ipc-token` in normal use; tests redirect the
/// whole tree with `TURTLE_TTY_STATE_DIR`).
pub fn default_token_path() -> PathBuf {
    state_dir().join("ipc-token")
}

/// Each GUI process owns one independent endpoint. Never fall back to a shared name.
pub fn window_endpoint(pid: u32) -> Result<(String, PathBuf), IpcError> {
    let base = pipe_name();
    if base.is_empty() {
        return Err(IpcError::internal("cannot determine the current user SID"));
    }
    Ok((
        format!("{base}-{pid}"),
        state_dir().join(format!("ipc-token-{pid}")),
    ))
}

/// A forced exit can leave a stale token. Only live pipes participate in routing.
pub fn window_clients() -> impl Iterator<Item = crate::IpcClient> {
    let mut files: Vec<_> = std::fs::read_dir(state_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = entry
                .file_name()
                .to_str()?
                .strip_prefix("ipc-token-")?
                .parse::<u32>()
                .ok()?;
            Some((entry.metadata().ok()?.modified().ok()?, pid))
        })
        .collect();
    files.sort_unstable();
    files.into_iter().filter_map(|(_, pid)| {
        let (pipe, token) = window_endpoint(pid).ok()?;
        crate::IpcClient::connect_to(&pipe, &token).ok()
    })
}

/// A short, stable-looking session id: eight hex characters from the OS
/// RNG (collision odds are negligible for the handful of windows a user has).
pub fn new_session_id() -> String {
    let mut bytes = [0u8; 4];
    if random_bytes(&mut bytes).is_err() {
        // Without RNG, fall back to time + address entropy; ids only need
        // to be unique within one run, and two calls in the same nanosecond
        // on the same id length are vanishingly unlikely to collide.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::from(d.subsec_nanos()) ^ d.as_secs())
            .unwrap_or(0);
        return format!("{nanos:08x}");
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Cryptographically random bytes from `BCryptGenRandom`.
pub fn random_bytes(buf: &mut [u8]) -> Result<(), IpcError> {
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    if buf.is_empty() {
        return Ok(());
    }
    // SAFETY: `buf` is a valid mutable slice; the system-preferred RNG
    // needs no algorithm handle.
    let status = unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.0 != 0 {
        return Err(IpcError::new(
            ErrorCode::Internal,
            format!("BCryptGenRandom failed with status {}", status.0),
        ));
    }
    Ok(())
}

/// The per-run token: 32 random bytes as 64 hex characters.
pub fn random_token() -> Result<String, IpcError> {
    let mut bytes = [0u8; 32];
    random_bytes(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The current user's SID as an SDDL string (`S-1-5-21-...`).
pub fn current_user_sid() -> Result<String, IpcError> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = Default::default();
        // SAFETY: out-parameter token is closed below; the pseudo process
        // handle needs no close.
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| IpcError::internal(format!("OpenProcessToken failed: {e}")))?;
        let result = (|| {
            let mut len = 0u32;
            // First call: learn the required size (deliberately fails).
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            let mut buf = vec![0u8; len as usize];
            // SAFETY: `buf` is sized as the API asked; the returned pointer
            // points into it and is only read here.
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut c_void),
                len,
                &mut len,
            )
            .map_err(|e| IpcError::internal(format!("GetTokenInformation failed: {e}")))?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut pwstr = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut pwstr)
                .map_err(|e| IpcError::internal(format!("ConvertSidToStringSidW failed: {e}")))?;
            // SAFETY: `pwstr` points at a NUL-terminated UTF-16 string
            // allocated by ConvertSidToStringSidW, valid until LocalFree.
            let sid = pwstr
                .to_string()
                .map_err(|e| IpcError::internal(format!("{e}")));
            // SAFETY: ConvertSidToStringSidW allocated `pwstr`; LocalFree is
            // the documented way to release it.
            LocalFree(Some(HLOCAL(pwstr.as_ptr() as *mut c_void)));
            sid
        })();
        // SAFETY: token is a valid handle from OpenProcessToken.
        let _ = CloseHandle(token);
        result
    }
}

/// Creates one instance of the server pipe with the restrictive DACL
/// (current user, SYSTEM, Administrators; nobody else).
/// Returns `HANDLE(-1)` on failure — check with `is_invalid`.
pub(crate) fn create_pipe_instance(name: &str) -> windows::Win32::Foundation::HANDLE {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    let wide = wide_string(name);
    let mut sa = match security_attributes("GA") {
        Some(sa) => sa,
        None => return INVALID_HANDLE_VALUE,
    };
    // SAFETY: `wide` is NUL-terminated; `sa.lpSecurityDescriptor` is freed
    // by `drop_security_descriptor` right after the call.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR::from_raw(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            1 << 20, // output buffer (server -> client)
            1 << 20, // input buffer (client -> server)
            0,
            Some(&sa),
        )
    };
    drop_security_descriptor(&mut sa);
    handle
}

/// Same DACL as the pipe, but a *second or later* instance
/// (no `FILE_FLAG_FIRST_PIPE_INSTANCE`).
pub(crate) fn create_pipe_instance_again(name: &str) -> windows::Win32::Foundation::HANDLE {
    // Identical to `create_pipe_instance` minus the first-instance flag;
    // kept separate so the flag is never silently lost on instance #1.
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    let wide = wide_string(name);
    let mut sa = match security_attributes("GA") {
        Some(sa) => sa,
        None => return INVALID_HANDLE_VALUE,
    };
    // SAFETY: as in `create_pipe_instance`.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR::from_raw(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            1 << 20,
            1 << 20,
            0,
            Some(&sa),
        )
    };
    drop_security_descriptor(&mut sa);
    handle
}

/// Creates (or truncates) `path` holding `text`, readable only by the
/// current user, SYSTEM and Administrators (the DACL of the token file).
pub(crate) fn write_secure_file(path: &std::path::Path, text: &str) -> Result<(), IpcError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
        FILE_SHARE_MODE,
    };

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| IpcError::internal(format!("cannot create {}: {e}", parent.display())))?;
    }
    let wide = wide_string(&path.to_string_lossy());
    let mut sa = security_attributes("FR")
        .ok_or_else(|| IpcError::internal("cannot build the token-file security descriptor"))?;
    // SAFETY: `wide` is NUL-terminated; `sa` is dropped after CloseHandle.
    let file = unsafe {
        CreateFileW(
            PCWSTR::from_raw(wide.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            Some(&sa),
            CREATE_ALWAYS,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0),
            None,
        )
    };
    drop_security_descriptor(&mut sa);
    let file =
        file.map_err(|e| IpcError::internal(format!("cannot create {}: {e}", path.display())))?;
    let write = {
        let bytes = text.as_bytes();
        let mut written = 0u32;
        // SAFETY: `file` is a valid handle and `bytes` outlives the call.
        unsafe {
            WriteFile(file, Some(bytes), Some(&mut written), None)
                .map_err(|e| IpcError::internal(format!("cannot write {}: {e}", path.display())))
        }
    };
    // SAFETY: `file` is a valid handle from CreateFileW.
    unsafe {
        let _ = CloseHandle(file);
    }
    write
}

/// Builds a `SECURITY_ATTRIBUTES` whose DACL allows `right` (`"GA"` =
/// generic all, `"FR"` = file read) to the current user, SYSTEM and
/// Administrators, and nobody else. The descriptor inside must be released
/// with [`drop_security_descriptor`] after its last use.
fn security_attributes(right: &str) -> Option<windows::Win32::Security::SECURITY_ATTRIBUTES> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    let sid = current_user_sid().ok()?;
    // `P` = protect (no inherited ACEs); exactly three allow-ACEs.
    let sddl = format!("D:P(A;;{right};;;{sid})(A;;{right};;;SY)(A;;{right};;;BA)");
    let wide = wide_string(&sddl);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `wide` is NUL-terminated; `descriptor` is freed by
    // `drop_security_descriptor`.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR::from_raw(wide.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    };
    if ok.is_err() || descriptor.0.is_null() {
        return None;
    }
    Some(SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    })
}

/// Frees the security descriptor a [`security_attributes`] carries.
fn drop_security_descriptor(sa: &mut windows::Win32::Security::SECURITY_ATTRIBUTES) {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    if !sa.lpSecurityDescriptor.is_null() {
        // SAFETY: the pointer came from ConvertStringSecurityDescriptor…,
        // whose memory belongs to LocalFree.
        unsafe { LocalFree(Some(HLOCAL(sa.lpSecurityDescriptor))) };
        sa.lpSecurityDescriptor = std::ptr::null_mut();
    }
}

/// A Win32 handle that may be moved to another thread. The value is only
/// ever passed to handle APIs (which the OS synchronises); nothing here
/// dereferences it.
pub(crate) struct SendHandle(pub windows::Win32::Foundation::HANDLE);

impl SendHandle {
    pub(crate) fn into_raw(self) -> windows::Win32::Foundation::HANDLE {
        self.0
    }
}
// SAFETY: HANDLE is an opaque process-wide value; all uses go through
// Win32 calls that are safe from any thread that owns the handle.
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

/// UTF-16, NUL-terminated, for the `*W` APIs.
pub(crate) fn wide_string(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
