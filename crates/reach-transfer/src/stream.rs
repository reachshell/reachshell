//! How much of a transfer's content may be on the way.

use reach_proto::limits::{MAX_UNACKED_BLOCKS, TRANSFER_BLOCK};
use reach_proto::transfer::Failure;

/// A block and the bound on blocks, in the type of a file's size.
const BLOCK: u64 = TRANSFER_BLOCK as u64;
const MOST_BLOCKS: u64 = MAX_UNACKED_BLOCKS as u64;

/// The accounting of one transfer's content, the same on both sides: how many
/// bytes have moved and how many blocks of them were acknowledged.
///
/// Blocks are [`TRANSFER_BLOCK`] bytes of the content, however the bytes are cut
/// on their way; the last one may be shorter, and a size of 0 has none. The size
/// and the hash that travel with the content are not counted.
///
/// The sender asks [`may_send`](Self::may_send), then calls
/// [`sent`](Self::sent), and [`acknowledged`](Self::acknowledged) for what comes
/// back. The receiver calls [`received`](Self::received) as bytes arrive, before
/// it keeps them, and [`acknowledged`](Self::acknowledged) for what it sends
/// back once the blocks are written.
#[derive(Debug)]
pub struct Credit {
    size: u64,
    moved: u64,
    acknowledged: u64,
}

impl Credit {
    /// The accounting of a content of `size` bytes, before any has moved.
    pub fn new(size: u64) -> Self {
        Self {
            size,
            moved: 0,
            acknowledged: 0,
        }
    }

    /// How many bytes may move now, without another acknowledgement.
    pub fn may_send(&self) -> u64 {
        self.acknowledged
            .saturating_add(MOST_BLOCKS)
            .saturating_mul(BLOCK)
            .min(self.size)
            .saturating_sub(self.moved)
    }

    /// Counts bytes that were sent, of those [`may_send`](Self::may_send)
    /// allowed.
    pub fn sent(&mut self, bytes: u64) {
        self.moved = self.moved.saturating_add(bytes);
    }

    /// Counts acknowledgements that came back or were sent back.
    ///
    /// # Errors
    ///
    /// [`Failure::Mismatch`] if there are more than blocks that moved.
    pub fn acknowledged(&mut self, acks: usize) -> Result<(), Failure> {
        let acknowledged = self.acknowledged.saturating_add(acks as u64);
        if acknowledged > self.blocks(self.moved) {
            return Err(Failure::Mismatch);
        }
        self.acknowledged = acknowledged;
        Ok(())
    }

    /// Counts bytes that arrived. Returns how many acknowledgements are due once
    /// these bytes are written.
    ///
    /// # Errors
    ///
    /// [`Failure::Mismatch`] if that is more than the content has,
    /// [`Failure::Overrun`] if more than [`MAX_UNACKED_BLOCKS`] would be here
    /// and not acknowledged. The bytes are not counted then.
    pub fn received(&mut self, bytes: u64) -> Result<usize, Failure> {
        let moved = self.moved.saturating_add(bytes);
        if moved > self.size {
            return Err(Failure::Mismatch);
        }
        if bytes > self.may_send() {
            return Err(Failure::Overrun);
        }
        let due = self.blocks(moved).saturating_sub(self.blocks(self.moved));
        self.moved = moved;
        // Never more than the blocks that may be on the way.
        usize::try_from(due).map_err(|_| Failure::Overrun)
    }

    /// The blocks that are complete with the first `moved` bytes.
    fn blocks(&self, moved: u64) -> u64 {
        if moved >= self.size {
            self.size.div_ceil(BLOCK)
        } else {
            moved / BLOCK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_blocks_may_be_on_the_way_and_no_more() {
        let mut credit = Credit::new(100 * BLOCK);
        assert_eq!(credit.may_send(), 16 * BLOCK);
        // Cut unlike the blocks.
        credit.sent(BLOCK / 2);
        assert_eq!(credit.may_send(), 16 * BLOCK - BLOCK / 2);
        credit.sent(16 * BLOCK - BLOCK / 2);
        assert_eq!(credit.may_send(), 0);
        credit.acknowledged(3).unwrap();
        assert_eq!(credit.may_send(), 3 * BLOCK);
    }

    #[test]
    fn no_more_than_the_size_may_be_sent() {
        let mut credit = Credit::new(BLOCK + 5);
        assert_eq!(credit.may_send(), BLOCK + 5);
        credit.sent(BLOCK);
        assert_eq!(credit.may_send(), 5);
        credit.sent(5);
        assert_eq!(credit.may_send(), 0);
        credit.acknowledged(2).unwrap();
        assert_eq!(credit.may_send(), 0);
    }

    #[test]
    fn a_short_last_block_is_acknowledged() {
        let mut receiver = Credit::new(2 * BLOCK + 1);
        assert_eq!(receiver.received(BLOCK - 1), Ok(0));
        assert_eq!(receiver.received(BLOCK + 1), Ok(2));
        assert_eq!(receiver.received(1), Ok(1));

        let mut sender = Credit::new(2 * BLOCK + 1);
        sender.sent(2 * BLOCK);
        sender.acknowledged(2).unwrap();
        sender.sent(1);
        assert_eq!(sender.acknowledged(1), Ok(()));
    }

    #[test]
    fn a_whole_last_block_is_acknowledged_once() {
        let mut credit = Credit::new(2 * BLOCK);
        assert_eq!(credit.received(2 * BLOCK), Ok(2));
        assert_eq!(credit.received(0), Ok(0));
        credit.acknowledged(2).unwrap();
        assert_eq!(credit.acknowledged(1), Err(Failure::Mismatch));
    }

    #[test]
    fn more_than_was_allowed_is_an_overrun() {
        let mut credit = Credit::new(100 * BLOCK);
        assert_eq!(credit.received(16 * BLOCK), Ok(16));
        assert_eq!(credit.received(1), Err(Failure::Overrun));
        credit.acknowledged(1).unwrap();
        assert_eq!(credit.received(BLOCK + 1), Err(Failure::Overrun));
        assert_eq!(credit.received(BLOCK), Ok(1));
    }

    #[test]
    fn more_than_the_size_is_a_mismatch() {
        let mut credit = Credit::new(10);
        assert_eq!(credit.received(11), Err(Failure::Mismatch));
        assert_eq!(credit.received(u64::MAX), Err(Failure::Mismatch));
        assert_eq!(credit.received(10), Ok(1));
        assert_eq!(credit.received(1), Err(Failure::Mismatch));
        assert_eq!(credit.received(u64::MAX), Err(Failure::Mismatch));
    }

    #[test]
    fn more_acknowledgements_than_blocks_is_a_mismatch() {
        let mut credit = Credit::new(3 * BLOCK);
        assert_eq!(credit.acknowledged(1), Err(Failure::Mismatch));
        // A block that is not whole yet cannot have been written.
        credit.sent(2 * BLOCK - 1);
        assert_eq!(credit.acknowledged(2), Err(Failure::Mismatch));
        assert_eq!(credit.acknowledged(usize::MAX), Err(Failure::Mismatch));
        assert_eq!(credit.acknowledged(1), Ok(()));
        assert_eq!(credit.acknowledged(1), Err(Failure::Mismatch));
    }

    #[test]
    fn a_size_of_zero_needs_no_acknowledgement() {
        let mut credit = Credit::new(0);
        assert_eq!(credit.may_send(), 0);
        assert_eq!(credit.received(0), Ok(0));
        assert_eq!(credit.acknowledged(0), Ok(()));
        assert_eq!(credit.acknowledged(1), Err(Failure::Mismatch));
        assert_eq!(credit.received(1), Err(Failure::Mismatch));
    }
}
