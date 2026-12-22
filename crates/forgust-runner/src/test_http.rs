//! A server for unit tests: one HTTP/1.1 request a connection.

use std::future::Future;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What's answered: the status (`200 OK`), headers (each ended by `\r\n`), the body.
pub(crate) type Answer = (&'static str, String, Vec<u8>);

/// Serve requests with `answer`, given the request's head in lower case and
/// its body: the server's URL.
pub(crate) async fn serve<F, A>(answer: F) -> String
where
    F: Fn(String, Vec<u8>) -> A + Send + Sync + 'static,
    A: Future<Output = Answer> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let (mut buf, mut piece) = (Vec::new(), [0u8; 4096]);
                let (head, body) = loop {
                    let n = s.read(&mut piece).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&piece[..n]);
                    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4) else { continue };
                    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                    let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
                    if buf.len() >= end + len {
                        break (head, buf[end..end + len].to_vec());
                    }
                };
                let (status, headers, body) = answer(head, body).await;
                // a 204 has no body, nor a length
                let len = if status.starts_with("204") { String::new() } else { format!("content-length: {}\r\n", body.len()) };
                let _ = s.write_all(format!("HTTP/1.1 {status}\r\n{headers}{len}connection: close\r\n\r\n").as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    base
}
