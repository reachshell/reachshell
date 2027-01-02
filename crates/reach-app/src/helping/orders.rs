//! The orders of the model that wait for the helper's task.
//!
//! The model waits for nothing, so the place for them is limited, and none goes without
//! a word:
//!
//! - **What somebody waits for** is given back once [`HELPER_ORDERS`] wait, and the model
//!   answers it as lost.
//! - **What is given up** ([`CancelStart`](HelperOrder::CancelStart),
//!   [`Drop`](HelperOrder::Drop)) is never refused. What it is about may still wait here:
//!   then that goes, and nothing waits in its place. Otherwise the task has it, and has one
//!   at most.
//! - **What is so from now on** ([`InView`](HelperOrder::InView),
//!   [`Polls`](HelperOrder::Polls), [`List`](HelperOrder::List)) is never refused either.
//!   It takes the place of the one before, so the last one holds.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use super::HelperOrder;

/// How many orders may wait before one that is to be answered is given back. The task takes
/// them before anything else and never waits while it does. A press of a person gives
/// three at most, and so does a report; only "End and close" gives one for each session,
/// and those leave room for the others. So a full place means that nothing takes them.
pub(crate) const HELPER_ORDERS: usize = 64;
/// The places that orders to end a session leave free.
pub(crate) const NOT_FOR_ENDS: usize = 8;

/// For one task that takes them.
#[derive(Default)]
pub(crate) struct Orders {
    queue: Mutex<Queue>,
    is_new: Notify,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<HelperOrder>,
    /// Whether nobody takes them any more.
    is_closed: bool,
}

impl Orders {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives it to the task, without waiting. It comes back if it reaches nobody.
    #[must_use]
    pub(crate) fn gives(&self, order: HelperOrder) -> Option<HelperOrder> {
        use HelperOrder as Is;
        let mut queue = self.queue();
        if queue.is_closed {
            return Some(order);
        }
        let waiting = &mut queue.waiting;
        let count = waiting.len();
        match &order {
            Is::List => waiting.retain(|one| !matches!(one, Is::List)),
            Is::Polls(_) => waiting.retain(|one| !matches!(one, Is::Polls(_))),
            Is::InView(_) => waiting.retain(|one| !matches!(one, Is::InView(_))),
            Is::CancelStart { number } => {
                let is_it = |one: &Is| matches!(one, Is::Start { number: n, .. } if n == number);
                waiting.retain(|one| !is_it(one));
                if waiting.len() < count {
                    return None;
                }
                waiting.retain(|one| !matches!(one, Is::CancelStart { .. }));
            }
            Is::Drop { number } => {
                let is_it = |one: &Is| matches!(one, Is::Check { number: n, .. } if n == number);
                let waits = waiting.iter().any(is_it);
                let is_again = |one: &Is| matches!(one, Is::Again { number: n } if n == number);
                waiting.retain(|one| !is_it(one) && !is_again(one));
                if waits {
                    return None;
                }
                // It is about what was entered before as well.
                waiting.retain(|one| !matches!(one, Is::Drop { .. }));
            }
            Is::End(_) if count >= HELPER_ORDERS - NOT_FOR_ENDS => return Some(order),
            Is::Check { .. }
            | Is::Again { .. }
            | Is::StoreUnchecked { .. }
            | Is::StoreNow { .. }
            | Is::Start { .. }
                if count >= HELPER_ORDERS =>
            {
                return Some(order);
            }
            Is::End(_)
            | Is::Check { .. }
            | Is::Again { .. }
            | Is::StoreUnchecked { .. }
            | Is::StoreNow { .. }
            | Is::Start { .. } => {}
        }
        waiting.push_back(order);
        drop(queue);
        self.is_new.notify_one();
        None
    }

    /// The next one, as soon as there is one. Dropped before, it has taken none.
    pub(crate) async fn next(&self) -> HelperOrder {
        loop {
            if let Some(order) = self.queue().waiting.pop_front() {
                return order;
            }
            self.is_new.notified().await;
        }
    }

    /// Nobody takes them any more: from here on each is given back. Gives those that wait.
    pub(crate) fn closes(&self) -> VecDeque<HelperOrder> {
        let mut queue = self.queue();
        queue.is_closed = true;
        std::mem::take(&mut queue.waiting)
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::ids::{AccessToken, RelayUrl};
    use reach_proto::setup::RelaySetup;
    use zeroize::Zeroizing;

    use super::*;
    use crate::SessionName;

    fn starts(number: u64) -> HelperOrder {
        HelperOrder::Start {
            number,
            invite: Zeroizing::new("made up".to_owned()),
            typed: String::new(),
            session_id: String::new(),
            host_key: String::new(),
            label: None,
        }
    }

    fn checks(number: u64) -> HelperOrder {
        let setup = RelaySetup {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: Some(AccessToken::parse("made-up").unwrap()),
        };
        HelperOrder::Check { number, setup }
    }

    /// Takes all that wait, in short.
    fn all(orders: &Orders) -> Vec<String> {
        let left = std::mem::take(&mut orders.queue().waiting);
        let short = |order: &HelperOrder| match order {
            HelperOrder::Start { number, .. } => format!("start {number}"),
            HelperOrder::Check { number, .. } => format!("check {number}"),
            other => format!("{other:?}"),
        };
        left.iter().map(short).collect()
    }

    fn full() -> Orders {
        let orders = Orders::default();
        for number in 0..HELPER_ORDERS as u64 {
            assert!(orders.gives(HelperOrder::Again { number }).is_none());
        }
        orders
    }

    /// Else a session would go on that the person has cancelled, or a token stay.
    #[test]
    fn what_is_given_up_and_what_is_so_from_now_on_finds_a_place_where_all_are_taken() {
        let orders = full();
        let one = SessionName::parse("one").unwrap();
        for order in [
            starts(1),
            checks(1),
            HelperOrder::Again { number: 99 },
            HelperOrder::StoreNow { number: 1 },
            HelperOrder::StoreUnchecked { number: 1 },
            HelperOrder::End(one),
        ] {
            assert!(orders.gives(order).is_some());
        }
        for turn in 0..100 {
            for order in [
                HelperOrder::CancelStart { number: 100 + turn },
                HelperOrder::Drop { number: 100 + turn },
                HelperOrder::InView(Some(one)),
                HelperOrder::InView(None),
                HelperOrder::Polls(false),
                HelperOrder::Polls(true),
                HelperOrder::List,
            ] {
                assert!(orders.gives(order).is_none());
            }
        }
        let waiting = all(&orders);
        assert_eq!(
            waiting[HELPER_ORDERS..],
            [
                "CancelStart { number: 199 }",
                "Drop { number: 199 }",
                "InView(None)",
                "Polls(true)",
                "List"
            ]
        );
    }

    #[test]
    fn what_was_not_begun_is_given_up_here() {
        let orders = Orders::default();
        for order in [starts(1), checks(7), HelperOrder::Again { number: 7 }] {
            assert!(orders.gives(order).is_none());
        }
        assert!(
            orders
                .gives(HelperOrder::CancelStart { number: 1 })
                .is_none()
        );
        assert!(orders.gives(HelperOrder::Drop { number: 7 }).is_none());
        assert!(all(&orders).is_empty());
        // Another one is none of it.
        for order in [starts(2), checks(8), HelperOrder::Again { number: 7 }] {
            assert!(orders.gives(order).is_none());
        }
        assert!(
            orders
                .gives(HelperOrder::CancelStart { number: 1 })
                .is_none()
        );
        assert!(orders.gives(HelperOrder::Drop { number: 7 }).is_none());
        let left = [
            "start 2",
            "check 8",
            "CancelStart { number: 1 }",
            "Drop { number: 7 }",
        ];
        assert_eq!(all(&orders), left);
    }

    #[test]
    fn once_nobody_takes_them_every_one_comes_back() {
        let orders = Orders::default();
        assert!(orders.gives(HelperOrder::StoreNow { number: 1 }).is_none());
        let left = orders.closes();
        assert!(matches!(
            left.iter().collect::<Vec<_>>()[..],
            [HelperOrder::StoreNow { number: 1 }]
        ));
        for order in [starts(1), HelperOrder::CancelStart { number: 1 }] {
            assert!(orders.gives(order).is_some());
        }
        assert!(all(&orders).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn they_are_taken_in_their_order_and_waited_for() {
        let orders = Orders::default();
        let gives = async {
            tokio::task::yield_now().await;
            for number in 1..4 {
                assert!(orders.gives(HelperOrder::Again { number }).is_none());
            }
        };
        let takes = async {
            for number in 1..4 {
                let taken = orders.next().await;
                assert!(matches!(taken, HelperOrder::Again { number: n } if n == number));
            }
        };
        tokio::join!(takes, gives);
    }
}
