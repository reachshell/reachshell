//! The side of a `reachshell` command: one request, and the replies to it.

use std::pin::Pin;
use std::time::Duration;

use futures_util::{Stream, stream};
use reach_proto::limits::{IPC_DISCONNECT_TIMEOUT, IPC_INFO_TIMEOUT, MAX_COMMAND_LEN};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use super::frame::{self, Reply, Request};
use super::{IpcError, LocalSockets, validate_name};

/// The replies to one request. It ends after the last reply; a connection that
/// ends before that yields [`IpcError::Lost`].
pub type Replies = Pin<Box<dyn Stream<Item = Result<Reply, IpcError>> + Send>>;

impl LocalSockets {
    /// Sends `request` to the session process `name`.
    ///
    /// [`Request::Status`], [`Request::Disconnect`] and [`Request::Info`] are
    /// answered within a time limit, after which the replies end with
    /// [`IpcError::Lost`]. The others take as long as the approval, the command
    /// or the transfer does: a transfer has a limit for each of its steps in the
    /// session process and none for the whole, so its reply has none here, and
    /// the wait for it ends with the connection to the session process.
    ///
    /// Dropping the replies of a command or transfer leaves it running.
    ///
    /// # Errors
    ///
    /// [`IpcError::NoSession`] if nothing serves the name, and the others of
    /// [`IpcError`] if it cannot be asked.
    pub async fn request(&self, name: &str, request: Request) -> Result<Replies, IpcError> {
        validate_name(name)?;
        if let Request::Exec { text, .. } = &request
            && text.len() > MAX_COMMAND_LEN
        {
            return Err(IpcError::CommandTooLong);
        }
        let message = frame::encode(&request)?;
        let limit: Option<Duration> = match request {
            Request::Status => Some(self.request_timeout),
            Request::Disconnect => Some(IPC_DISCONNECT_TIMEOUT),
            Request::Info => Some(IPC_INFO_TIMEOUT),
            Request::Wait | Request::Exec { .. } | Request::Push { .. } | Request::Pull { .. } => {
                None
            }
        };
        let connection = timeout(self.request_timeout, async {
            let mut connection = self.place.connect(name).await?;
            connection
                .write_all(&message)
                .await
                .map_err(|_| IpcError::Lost)?;
            Ok::<_, IpcError>(connection)
        })
        .await
        .map_err(|_| IpcError::Lost)??;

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

/// Sends `request` to the current user's session process `name`; see
/// [`LocalSockets::request`].
///
/// # Errors
///
/// See [`LocalSockets::request`].
pub async fn request(name: &str, request: Request) -> Result<Replies, IpcError> {
    LocalSockets::user()?.request(name, request).await
}
