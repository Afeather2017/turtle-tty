//! Diagnostic for the SSH agent pipe: sends one `list identities` request
//! to the real Windows OpenSSH agent and prints the response's declared
//! length and its first bytes as hex. Reads at most 20 bytes in total and
//! allocates nothing beyond that, so it is safe to run under a watchdog.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let path = r"\\.\pipe\openssh-ssh-agent";
    println!("opening {path}");
    let mut stream = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(path)
        .expect("open agent pipe");
    println!("opened; sending SSH_AGENTC_REQUEST_IDENTITIES (11), framed");

    // 4-byte big-endian length, then the request byte 11.
    stream.write_all(&[0, 0, 0, 1, 11]).await.expect("write request");
    stream.flush().await.expect("flush");
    println!("request sent");

    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.expect("read declared length");
    println!("declared-length bytes: {:02x?}", head);
    let len = u32::from_be_bytes(head) as usize;
    println!("declared length: {len} (0x{len:08x})");

    let take = len.min(16);
    let mut body = [0u8; 16];
    stream.read_exact(&mut body[..take]).await.expect("read body bytes");
    println!("first {take} body bytes: {:02x?}", &body[..take]);
    println!("done");
}
