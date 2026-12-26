//! Who is waiting for whom: the state of every session ID the relay knows.
//!
//! Pure and synchronous. The server keeps one table behind a mutex and never
//! holds it across an `await`.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use reach_proto::ids::SessionId;
use reach_proto::relay::Role;

/// Identifies one occupation of a slot, so that a connection which is late in
/// letting go cannot remove a newer one under the same session ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket(u64);

/// What a session ID is occupied by. `T` is how the waiting side is reached.
#[derive(Debug)]
enum Slot<T> {
    HostWaiting(Ticket, T),
    HelperWaiting(Ticket, T),
    Paired(Ticket),
}

/// The outcome of a connection joining a session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Join<T> {
    /// The newcomer now occupies the slot and waits for its partner.
    Waiting(Ticket),
    /// The other side was waiting. The slot is paired and stays held under the
    /// waiter's ticket.
    Pair { waiter: T, ticket: Ticket },
    /// A host is already registered, waiting or paired.
    Conflict,
    /// A helper is one too many. It takes no slot.
    Busy,
}

/// All occupied session IDs. An absent ID is free.
#[derive(Debug)]
pub(crate) struct Table<T> {
    slots: HashMap<SessionId, Slot<T>>,
    issued: u64,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self {
            slots: HashMap::new(),
            issued: 0,
        }
    }
}

impl<T> Table<T> {
    /// Registers a host or lets a helper join. `handle` is kept only if the
    /// newcomer has to wait.
    pub(crate) fn join(&mut self, session: SessionId, role: Role, handle: T) -> Join<T> {
        match self.slots.entry(session) {
            Entry::Vacant(free) => {
                // Cannot wrap: 2^64 connections are out of reach.
                self.issued = self.issued.wrapping_add(1);
                let ticket = Ticket(self.issued);
                free.insert(match role {
                    Role::Host => Slot::HostWaiting(ticket, handle),
                    Role::Helper => Slot::HelperWaiting(ticket, handle),
                });
                Join::Waiting(ticket)
            }
            Entry::Occupied(mut taken) => {
                let ticket = match (taken.get(), role) {
                    (Slot::HostWaiting(ticket, _), Role::Helper)
                    | (Slot::HelperWaiting(ticket, _), Role::Host) => *ticket,
                    (_, Role::Host) => return Join::Conflict,
                    (_, Role::Helper) => return Join::Busy,
                };
                match taken.insert(Slot::Paired(ticket)) {
                    Slot::HostWaiting(_, waiter) | Slot::HelperWaiting(_, waiter) => {
                        Join::Pair { waiter, ticket }
                    }
                    Slot::Paired(_) => Join::Busy,
                }
            }
        }
    }

    /// Frees the slot held under `ticket`, waiting or paired.
    pub(crate) fn leave(&mut self, session: SessionId, ticket: Ticket) {
        if let Entry::Occupied(taken) = self.slots.entry(session) {
            let (Slot::HostWaiting(held, _) | Slot::HelperWaiting(held, _) | Slot::Paired(held)) =
                taken.get();
            if *held == ticket {
                taken.remove();
            }
        }
    }

    /// Ends a wait that took too long. `false` means the slot is no longer
    /// waiting under `ticket`: the partner has arrived in the meantime.
    pub(crate) fn expire(&mut self, session: SessionId, ticket: Ticket) -> bool {
        let waiting = matches!(
            self.slots.get(&session),
            Some(Slot::HostWaiting(held, _) | Slot::HelperWaiting(held, _)) if *held == ticket
        );
        if waiting {
            self.slots.remove(&session);
        }
        waiting
    }

    /// Occupied session IDs.
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(n: u8) -> SessionId {
        SessionId::from_bytes([n; 16])
    }

    fn ticket(join: Join<&'static str>) -> Ticket {
        match join {
            Join::Waiting(ticket) => ticket,
            other => panic!("expected to wait, got {other:?}"),
        }
    }

    #[test]
    fn helper_joins_waiting_host() {
        let mut table = Table::default();
        let t = ticket(table.join(sid(1), Role::Host, "host"));
        assert_eq!(
            table.join(sid(1), Role::Helper, "helper"),
            Join::Pair {
                waiter: "host",
                ticket: t
            }
        );
    }

    #[test]
    fn host_registers_for_waiting_helper() {
        let mut table = Table::default();
        let t = ticket(table.join(sid(1), Role::Helper, "helper"));
        assert_eq!(
            table.join(sid(1), Role::Host, "host"),
            Join::Pair {
                waiter: "helper",
                ticket: t
            }
        );
    }

    #[test]
    fn second_host_is_a_conflict_while_waiting_and_while_paired() {
        let mut table = Table::default();
        table.join(sid(1), Role::Host, "host");
        assert_eq!(table.join(sid(1), Role::Host, "other"), Join::Conflict);
        table.join(sid(1), Role::Helper, "helper");
        assert_eq!(table.join(sid(1), Role::Host, "other"), Join::Conflict);
    }

    #[test]
    fn second_helper_does_not_displace_the_first() {
        let mut table = Table::default();
        table.join(sid(1), Role::Helper, "first");
        assert_eq!(table.join(sid(1), Role::Helper, "second"), Join::Busy);
        assert!(matches!(
            table.join(sid(1), Role::Host, "host"),
            Join::Pair {
                waiter: "first",
                ..
            }
        ));
        assert_eq!(table.join(sid(1), Role::Helper, "third"), Join::Busy);
    }

    #[test]
    fn sessions_are_independent() {
        let mut table = Table::default();
        table.join(sid(1), Role::Host, "host");
        ticket(table.join(sid(2), Role::Host, "host"));
        ticket(table.join(sid(3), Role::Helper, "helper"));
    }

    #[test]
    fn leaving_frees_the_session_whether_waiting_or_paired() {
        let mut table = Table::default();
        let t = ticket(table.join(sid(1), Role::Host, "host"));
        table.leave(sid(1), t);
        assert_eq!(table.len(), 0);

        let t = ticket(table.join(sid(1), Role::Host, "host"));
        table.join(sid(1), Role::Helper, "helper");
        table.leave(sid(1), t);
        assert_eq!(table.len(), 0);
    }

    #[test]
    fn an_old_ticket_does_not_remove_a_newer_slot() {
        let mut table = Table::default();
        let old = ticket(table.join(sid(1), Role::Host, "host"));
        table.leave(sid(1), old);
        table.join(sid(1), Role::Host, "new");
        table.leave(sid(1), old);
        assert!(!table.expire(sid(1), old));
        assert_eq!(table.join(sid(1), Role::Host, "other"), Join::Conflict);
    }

    #[test]
    fn a_timeout_removes_only_a_slot_that_is_still_waiting() {
        let mut table = Table::default();
        let t = ticket(table.join(sid(1), Role::Host, "host"));
        assert!(table.expire(sid(1), t));
        assert_eq!(table.len(), 0);

        let t = ticket(table.join(sid(1), Role::Helper, "helper"));
        table.join(sid(1), Role::Host, "host");
        assert!(!table.expire(sid(1), t));
        assert_eq!(table.join(sid(1), Role::Host, "other"), Join::Conflict);
    }
}
