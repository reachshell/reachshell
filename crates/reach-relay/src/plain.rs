//! Requests that are no WebSocket upgrade: a browser, a monitoring check.
//!
//! What they get depends on the method and the target alone, never on the token,
//! a session or anything the relay holds, so there is nothing to learn from it.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::tungstenite::handshake::machine::TryParse;
use tokio_tungstenite::tungstenite::handshake::server::{Request, create_response};
use tokio_tungstenite::tungstenite::http::{HeaderMap, Method, Version};

/// An answer. Both parts are fixed, so it is the same bytes every time.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    head: &'static str,
    body: &'static str,
}

/// Says that the relay is there, and nothing else about it.
const HEALTHY: Answer = Answer {
    head: "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\
           Cache-Control: no-store\r\nConnection: close\r\n\r\n",
    body: "ok\n",
};

const NOT_FOUND: Answer = Answer {
    head: "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 10\r\n\
           Cache-Control: no-store\r\nConnection: close\r\n\r\n",
    body: "not found\n",
};

/// A whole request head that asks for no upgrade.
pub(crate) struct PlainRequest {
    /// For the address of the client; the answer does not depend on them.
    pub(crate) headers: HeaderMap,
    /// All that goes back before the connection is closed.
    pub(crate) answer: String,
}

/// Reads a request that the WebSocket handshake turned down, from the bytes the
/// handshake took. `None` if its head is not whole, or if it is an upgrade after
/// all, turned down for its target or for what came after it.
pub(crate) fn plain_request(taken: &[u8]) -> Option<PlainRequest> {
    // As the HTTP parser does, which skips empty lines before a request.
    let start = taken.iter().position(|byte| !b"\r\n".contains(byte))?;
    let mut parts = taken.get(start..)?.splitn(2, |byte| *byte == b'\n');
    let (line, rest) = (parts.next()?, parts.next()?);
    // Not read as the library's request type, which knows no method but GET, no
    // HTTP/1.0 and no target that is not a URI.
    let (_, headers) = HeaderMap::try_parse(rest).ok()??;
    let mut words = line.trim_ascii_end().split(|byte| *byte == b' ');
    let (method, target, version) = (words.next()?, words.next()?, words.next()?);
    // What an upgrade is, the library says. The target has no part in it, so one
    // that is no URI does not make a plain request of an upgrade.
    let mut request = Request::new(());
    *request.method_mut() = Method::from_bytes(method).ok()?;
    if version != b"HTTP/1.1" {
        *request.version_mut() = Version::HTTP_10;
    }
    *request.headers_mut() = headers;
    if create_response(&request).is_ok() {
        return None;
    }
    let answer = match (method, target) {
        // One spelling, as for a session: no query, no other form of the path.
        (b"GET" | b"HEAD", b"/health") => HEALTHY,
        _ => NOT_FOUND,
    };
    let body = if method == b"HEAD" { "" } else { answer.body };
    Some(PlainRequest {
        headers: request.into_parts().0.headers,
        answer: [answer.head, body].concat(),
    })
}

/// A stream that keeps a copy of what is read from it. The WebSocket handshake
/// does not give back a request that it turns down; and it alone limits how much
/// is read, and so how much is kept.
pub(crate) struct Kept<S> {
    pub(crate) stream: S,
    pub(crate) taken: Vec<u8>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Kept<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        ready!(Pin::new(&mut this.stream).poll_read(cx, buf))?;
        let new = buf.filled().get(before..).unwrap_or_default();
        // No more room than needed: there is one of these for each connection.
        this.taken.reserve_exact(new.len());
        this.taken.extend_from_slice(new);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Kept<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stated_length_is_that_of_the_body() {
        for answer in [HEALTHY, NOT_FOUND] {
            let length = format!("\r\nContent-Length: {}\r\n", answer.body.len());
            assert!(answer.head.contains(&length), "{answer:?}");
            assert!(answer.head.ends_with("\r\n\r\n"), "{answer:?}");
        }
    }

    #[test]
    fn a_head_is_read_only_when_it_is_whole() {
        let whole = "\r\nGET /health HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n";
        for end in 0..whole.len() {
            assert!(plain_request(&whole.as_bytes()[..end]).is_none(), "{end}");
        }
        let request = plain_request(whole.as_bytes()).unwrap();
        assert_eq!(request.headers.len(), 1);
        assert_eq!(request.headers["x-forwarded-for"], "203.0.113.9");
        assert!(request.answer.starts_with("HTTP/1.1 200 OK\r\n"));
    }
}
