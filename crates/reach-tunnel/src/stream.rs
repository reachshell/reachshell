//! The paired WebSocket as a byte stream.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use futures_util::{Sink, Stream};
use reach_proto::limits::MAX_WS_MESSAGE;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::{Bytes, Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A paired relay connection as a byte stream. Message boundaries carry no
/// meaning.
///
/// **Reading** yields the payloads of the binary messages in order. At most one
/// message is held; what a small buffer leaves of it comes with the next read.
/// A close frame from the other end is end of stream (a read of zero bytes).
/// So is, over `ws://`, a TCP connection that ends without one. Over `wss://` a
/// TCP connection that ends without the TLS `close_notify` is an
/// [`io::ErrorKind::UnexpectedEof`] error instead, because it may have been cut.
/// Neither end of stream proves that all bytes arrived, so what runs inside
/// must notice truncation itself, as SSH does. A text message, an oversized one
/// or anything else that breaks the protocol is an
/// [`io::ErrorKind::InvalidData`] error. After an error every later read is an
/// error of the same kind.
///
/// **Writing** sends each call as one binary message of at most
/// [`MAX_WS_MESSAGE`] bytes and reports how many bytes it took. Bytes are only
/// certain to be on their way after a flush. Shutting down sends a close frame
/// and flushes; writing after that fails.
pub struct TunnelStream {
    socket: Socket,
    /// What the last message still holds for the reader.
    unread: Bytes,
    /// Why reading is over, once it is. The socket is not read after that: a
    /// peer that keeps it open would otherwise make the reader wait again.
    end: Option<End>,
}

#[derive(Clone, Copy)]
enum End {
    /// Closed, or the connection ended.
    Stream,
    /// The other side broke the protocol; nothing it sends counts any more.
    Protocol,
    /// The connection failed. Without this a later read would find the socket
    /// finished and report a clean end of stream.
    Failed(io::ErrorKind),
}

impl fmt::Debug for TunnelStream {
    /// Says nothing about the bytes in flight.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelStream").finish_non_exhaustive()
    }
}

impl TunnelStream {
    pub(crate) fn new(socket: Socket) -> Self {
        Self {
            socket,
            unread: Bytes::new(),
            end: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn socket(&self) -> &Socket {
        &self.socket
    }

    /// Ends reading for good and says so.
    fn finish(&mut self, end: End) -> Poll<io::Result<()>> {
        self.end = Some(end);
        Poll::Ready(end.result())
    }
}

impl End {
    fn result(self) -> io::Result<()> {
        match self {
            Self::Stream => Ok(()),
            Self::Protocol => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the relay sent something other than tunnel data",
            )),
            Self::Failed(kind) => Err(kind.into()),
        }
    }
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(end) = self.end {
            return Poll::Ready(end.result());
        }
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        // Filling nothing means end of stream, so an empty message must not
        // return here.
        while self.unread.is_empty() {
            match ready!(Pin::new(&mut self.socket).poll_next(cx)) {
                Some(Ok(Message::Binary(payload))) => self.unread = payload,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) => {
                    // The reply to a close goes out with the next read, so
                    // read once more. What it returns changes nothing.
                    let _ = Pin::new(&mut self.socket).poll_next(cx);
                    return self.finish(End::Stream);
                }
                None | Some(Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake))) => {
                    return self.finish(End::Stream);
                }
                Some(Err(Error::Io(error))) => {
                    self.end = Some(End::Failed(error.kind()));
                    return Poll::Ready(Err(error));
                }
                Some(Ok(Message::Text(_) | Message::Frame(_))) | Some(Err(_)) => {
                    return self.finish(End::Protocol);
                }
            }
        }
        let taken = self.unread.len().min(buf.remaining());
        buf.put_slice(&self.unread.split_to(taken));
        Poll::Ready(Ok(()))
    }
}

// Each `Pending` below comes from the WebSocket, which has then kept the waker.
impl AsyncWrite for TunnelStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        // Ready only once the message before this one has left the buffer, so
        // no more than one message ever queues.
        ready!(Pin::new(&mut self.socket).poll_ready(cx)).map_err(write_error)?;
        let chunk = data.get(..MAX_WS_MESSAGE).unwrap_or(data);
        Pin::new(&mut self.socket)
            .start_send(Message::binary(chunk.to_vec()))
            .map_err(write_error)?;
        Poll::Ready(Ok(chunk.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket)
            .poll_flush(cx)
            .map(finished_or_closed)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket)
            .poll_close(cx)
            .map(finished_or_closed)
    }
}

/// A connection that is already closed has nothing left to flush or close.
fn finished_or_closed(result: Result<(), Error>) -> io::Result<()> {
    match result {
        Ok(()) | Err(Error::ConnectionClosed | Error::AlreadyClosed) => Ok(()),
        Err(error) => Err(write_error(error)),
    }
}

fn write_error(error: Error) -> io::Error {
    match error {
        Error::Io(error) => error,
        // Closed, closing, or otherwise past sending.
        _ => io::Error::new(io::ErrorKind::BrokenPipe, "the tunnel is closed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever writes can tell a failing network from a tunnel that was closed.
    #[test]
    fn a_failed_write_keeps_the_kind_of_the_network_error() {
        let failed = Error::Io(io::ErrorKind::ConnectionReset.into());
        assert_eq!(write_error(failed).kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(
            write_error(Error::AlreadyClosed).kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
