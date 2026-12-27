//! What differs between operating systems.

use std::io;

use reach_proto::limits::{KEEPALIVE_INTERVAL, KEEPALIVE_MAX};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;

/// Has the operating system probe a silent connection, so that a network that
/// died without a word ends it: after [`KEEPALIVE_INTERVAL`] without traffic a
/// probe goes out, and then one per interval until [`KEEPALIVE_MAX`] have gone
/// unanswered. Where a system fixes the interval or the number itself, its own
/// values apply.
pub(crate) fn enable_keepalive(tcp: &TcpStream) -> io::Result<()> {
    let keepalive = TcpKeepalive::new().with_time(KEEPALIVE_INTERVAL);
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let keepalive = keepalive
        .with_interval(KEEPALIVE_INTERVAL)
        .with_retries(u32::try_from(KEEPALIVE_MAX).unwrap_or(u32::MAX));
    SockRef::from(tcp).set_tcp_keepalive(&keepalive)
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn keepalive_uses_the_protocol_limits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let socket = SockRef::from(&tcp);
        assert!(!socket.keepalive().unwrap());

        enable_keepalive(&tcp).unwrap();

        assert!(socket.keepalive().unwrap());
        #[cfg(not(windows))]
        assert_eq!(socket.tcp_keepalive_time().unwrap(), KEEPALIVE_INTERVAL);
        // Windows can set the interval but socket2 cannot read it back there.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert_eq!(socket.tcp_keepalive_interval().unwrap(), KEEPALIVE_INTERVAL);
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let retries = usize::try_from(socket.tcp_keepalive_retries().unwrap()).unwrap();
            assert_eq!(retries, KEEPALIVE_MAX);
        }
    }
}
