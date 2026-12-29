//! What the host says about this computer when the helper asks.

use std::sync::Arc;

use bytes::Bytes;
use reach_audit::Record;
use reach_proto::limits::EXIT_REACHSHELL_ERROR;
use reach_proto::transfer::{Failure, HostInfo, InfoHeader};
use tokio::sync::OwnedSemaphorePermit;

use crate::events::HostEvent;
use crate::exec::{Commands, Fault, Refusal, Wire, reason};
use crate::runner::{Runner, release, shells, user_name};
use crate::transfer::on_disk;

/// Looks for the shells on the disk.
fn host_info(elevated: bool) -> HostInfo {
    HostInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        release: release(),
        user: user_name().unwrap_or_else(|| "unknown".to_owned()),
        elevated,
        default_shell: Runner::default_shell(),
        shells: shells(),
    }
}

/// One line of JSON.
fn answer(elevated: bool) -> Option<Bytes> {
    let mut line = serde_json::to_vec(&host_info(elevated)).ok()?;
    line.push(b'\n');
    Some(line.into())
}

impl Commands {
    /// Answers a request for information. As for a command, the record and the
    /// event come first, and without them nothing is said.
    pub(crate) async fn inform(
        &self,
        header: InfoHeader,
        wire: Wire,
        permit: Arc<OwnedSemaphorePermit>,
    ) {
        let seq = header.seq;
        let fault = if self.log.append(Record::InfoSent { seq }).await.is_err() {
            tracing::error!(seq, "no information: the audit log cannot be written");
            Some((Fault::Audit, Refusal::AuditFailed))
        } else if !self.tell(HostEvent::InfoSent { seq }).await {
            Some((Fault::FrontEnd, Refusal::NoLiveView))
        } else {
            None
        };
        let error = EXIT_REACHSHELL_ERROR.into();
        if let Some((fault, refusal)) = fault {
            self.fault(fault);
            let rest = vec![reason(refusal)];
            return self.end(wire, rest, error, true, permit).await;
        }
        let elevated = self.elevated;
        let answered = on_disk(move || answer(elevated).ok_or(Failure::Io)).await;
        let (piece, status) = match answered {
            Ok(line) => ((false, line), 0),
            // The disk stands still: names, flags and a list of them can always
            // be written as JSON.
            _ => (reason(Refusal::NotStarted), error),
        };
        self.end(wire, vec![piece], status, false, permit).await;
    }
}
