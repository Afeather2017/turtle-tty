//! SSH agent access over Windows named pipes (the `russh` agent client is
//! not Unix-only: it speaks the same wire protocol over named pipes).

use std::ffi::OsStr;
use std::future::Future;
use std::time::Duration;

use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use ssh_key::PublicKey;

/// The named pipe of the Windows OpenSSH agent (`ssh-agent` service).
pub const OPENSSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Sentinel pipe name meaning "Pageant": its pipe name is derived from the
/// user name and obfuscated, so it is located through the `pageant` crate
/// (which also falls back to the legacy window-message transport).
pub const PAGEANT: &str = "pageant";

/// Upper bound for connecting to an agent and for one request.
const AGENT_TIMEOUT: Duration = Duration::from_secs(5);

/// The agents tried when `SshTarget::agent_pipes` is empty: the Windows
/// OpenSSH agent, then Pageant.
pub fn default_agent_pipes() -> Vec<String> {
    vec![OPENSSH_AGENT_PIPE.to_string(), PAGEANT.to_string()]
}

/// An agent client over any stream.
pub(crate) type BoxedAgent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

pub(crate) fn is_pageant(pipe: &str) -> bool {
    pipe.trim().eq_ignore_ascii_case(PAGEANT)
}

/// Connects to one agent pipe. A busy pipe (all instances in use) is
/// retried by russh until `AGENT_TIMEOUT`.
pub(crate) async fn connect_agent(pipe: &str) -> Result<BoxedAgent, russh::keys::Error> {
    let connect = async {
        if is_pageant(pipe) {
            AgentClient::connect_pageant().await.map(|c| c.dynamic())
        } else {
            AgentClient::connect_named_pipe(OsStr::new(pipe))
                .await
                .map(|c| c.dynamic())
        }
    };
    tokio::time::timeout(AGENT_TIMEOUT, connect)
        .await
        .unwrap_or(Err(russh::keys::Error::AgentFailure))
}

/// Lists the keys an agent holds, with their comments.
pub(crate) async fn identities(client: &mut BoxedAgent) -> Result<Vec<AgentIdentity>, russh::keys::Error> {
    tokio::time::timeout(AGENT_TIMEOUT, client.request_identities())
        .await
        .unwrap_or(Err(russh::keys::Error::AgentFailure))
}

/// The keys held by the agents on `pipes`, in order. Pipes that cannot be
/// opened (no agent running) are skipped. Duplicates are removed.
///
/// Returns an empty vector when no agent has keys — including for a running
/// agent with no identities.
pub fn list_agent_identities(pipes: &[String]) -> Vec<(PublicKey, String)> {
    let pipes = pipes.to_vec();
    run_isolated(async move {
        let mut out: Vec<(PublicKey, String)> = Vec::new();
        for pipe in &pipes {
            let Ok(mut client) = connect_agent(pipe).await else {
                continue;
            };
            let Ok(ids) = identities(&mut client).await else {
                continue;
            };
            for id in ids {
                let key = id.public_key().into_owned();
                if out.iter().any(|(k, _)| k.key_data() == key.key_data()) {
                    continue;
                }
                out.push((key, id.comment().to_string()));
            }
        }
        out
    })
    .unwrap_or_default()
}

/// Runs `f` on a private current-thread runtime. If the calling thread is
/// itself inside a tokio runtime (so it must not block), the runtime gets
/// its own thread, which is joined.
fn run_isolated<F>(f: F) -> Option<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn run<F>(f: F) -> Option<F::Output>
    where
        F: Future,
    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        Some(rt.block_on(f))
    }
    if tokio::runtime::Handle::try_current().is_ok() {
        let thread = std::thread::Builder::new()
            .name("putty-ssh-agent".to_string())
            .spawn(move || run(f))
            .ok()?;
        thread.join().ok()?
    } else {
        run(f)
    }
}
