//! The side of a `reachshell` command: one request, and the replies to it.

use std::pin::Pin;
use std::time::Duration;

use futures_util::{Stream, stream};
use reach_proto::limits::{IPC_DISCONNECT_TIMEOUT, IPC_INFO_TIMEOUT, MAX_COMMAND_LEN};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout, timeout_at};

use super::frame::{self, Reply, Request};
use super::{IpcError, LocalSockets, validate_name};

/// The replies to one request. It ends after the last reply; a connection that
/// ends before that yields [`IpcError::Lost`].
pub type Replies = Pin<Box<dyn Stream<Item = Result<Reply, IpcError>> + Send>>;

impl LocalSockets {
    /// Sends `request` to the session process `name`.
    ///
    /// [`Request::Status`], [`Request::Log`], [`Request::Disconnect`] and
    /// [`Request::Info`] are answered within a time limit, after which the replies end with
    /// [`IpcError::Lost`]. The others take as long as the approval, the command
    /// or the transfer does: a transfer has a limit for each of its steps in the
    /// session process and none for the whole, so its reply has none here, and
    /// the wait for it ends with the connection to the session process.
    ///
    /// Dropping the replies of a command or transfer leaves it running.
    ///
    /// # Errors
    ///
    /// [`IpcError::NoSession`] if nothing serves the name,
    /// [`IpcError::Unreached`] if no connection came about within the time
    /// limit, so that nothing was sent, and the others of [`IpcError`] if it
    /// cannot be asked.
    pub async fn request(&self, name: &str, request: Request) -> Result<Replies, IpcError> {
        let limit: Option<Duration> = match request {
            Request::Status | Request::Log => Some(self.request_timeout),
            Request::Disconnect => Some(IPC_DISCONNECT_TIMEOUT),
            Request::Info => Some(IPC_INFO_TIMEOUT),
            Request::Wait | Request::Exec { .. } | Request::Push { .. } | Request::Pull { .. } => {
                None
            }
        };
        self.request_within(name, request, limit).await
    }

    /// As [`request`](Self::request), but no reply has a time limit, whatever is asked: they
    /// end with the connection. It holds no thread meanwhile.
    ///
    /// For a program that would ask again. A connection that the session process has not
    /// taken keeps its place among those that wait, also once it was given up. On macOS
    /// there are 128, and with all of them taken the next is refused, which reads as
    /// [`IpcError::NoSession`] although the process is there.
    ///
    /// # Errors
    ///
    /// Those of [`request`](Self::request).
    pub async fn request_unlimited(
        &self,
        name: &str,
        request: Request,
    ) -> Result<Replies, IpcError> {
        self.request_within(name, request, None).await
    }

    async fn request_within(
        &self,
        name: &str,
        request: Request,
        limit: Option<Duration>,
    ) -> Result<Replies, IpcError> {
        validate_name(name)?;
        if let Request::Exec { text, .. } = &request
            && text.len() > MAX_COMMAND_LEN
        {
            return Err(IpcError::CommandTooLong);
        }
        let message = frame::encode(&request)?;
        let connect = self.place.connect(name);
        let connection = send(connect, &message, self.request_timeout).await?;

        Ok(Box::pin(stream::unfold(
            Some(connection),
            move |connection| async move {
                let mut connection = connection?;
                let reply = match limit {
                    Some(limit) => timeout(limit, frame::read::<Reply, _>(&mut connection))
                        .await
                        .unwrap_or(Err(IpcError::Lost)),
                    None => frame::read(&mut connection).await,
                };
                let more = matches!(&reply, Ok(reply) if !reply.is_last());
                Some((reply, more.then_some(connection)))
            },
        )))
    }
}

/// Connects with `connect` and sends `message`, both within `limit`.
///
/// Only a limit that ends before there is a connection shows that nothing was
/// sent. Once the sending has begun, the system may have passed on all of it.
async fn send<C: AsyncWrite + Unpin>(
    connect: impl Future<Output = Result<C, IpcError>>,
    message: &[u8],
    limit: Duration,
) -> Result<C, IpcError> {
    let end = Instant::now() + limit;
    let mut connection = timeout_at(end, connect)
        .await
        .map_err(|_| IpcError::Unreached)??;
    match timeout_at(end, connection.write_all(message)).await {
        Ok(Ok(())) => Ok(connection),
        Ok(Err(_)) | Err(_) => Err(IpcError::Lost),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::{pending, ready};

    use tokio::io::{DuplexStream, duplex};
    use tokio::time::sleep;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    #[tokio::test(start_paused = true)]
    async fn a_request_that_found_no_place_says_that_nothing_was_sent() {
        let connect = pending::<Result<DuplexStream, IpcError>>();
        let error = send(connect, b"request", LIMIT).await.unwrap_err();
        assert!(matches!(error, IpcError::Unreached), "{error:?}");
        let said = error.to_string();
        assert!(said.contains("Nothing was sent"), "{said}");
        assert!(!said.contains("unknown"), "{said}");
    }

    /// The system may have passed on all of it, whatever the client heard.
    #[tokio::test(start_paused = true)]
    async fn the_outcome_of_a_request_is_unknown_once_its_sending_has_begun() {
        // Takes one byte and no more.
        let (near, _far) = duplex(1);
        let error = send(ready(Ok(near)), b"request", LIMIT).await.unwrap_err();
        assert!(matches!(error, IpcError::Lost), "{error:?}");
        // Closed by the other end.
        let (near, far) = duplex(1);
        drop(far);
        let error = send(ready(Ok(near)), b"request", LIMIT).await.unwrap_err();
        assert!(matches!(error, IpcError::Lost), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn connecting_and_sending_share_one_time_limit() {
        let since = Instant::now();
        let (near, _far) = duplex(1);
        let connect = async {
            sleep(LIMIT / 2).await;
            Ok(near)
        };
        let error = send(connect, b"request", LIMIT).await.unwrap_err();
        assert!(matches!(error, IpcError::Lost), "{error:?}");
        assert_eq!(since.elapsed(), LIMIT);
    }
}
