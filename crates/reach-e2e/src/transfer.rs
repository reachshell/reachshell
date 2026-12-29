//! What a transfer is made of on the wire, for a client or host that sends it
//! by hand.

use std::path::Path;

use aws_lc_rs::digest::{SHA256, digest};
use reach_proto::limits::TRANSFER_BLOCK;
use reach_proto::transfer::{PullHeader, PushHeader, Request, encode_request};

/// The content of a file of this size, in which no two blocks are alike: each
/// begins with its number.
pub fn content(size: usize) -> Vec<u8> {
    let byte = |at: usize| {
        let (block, within) = (at / TRANSFER_BLOCK, at % TRANSFER_BLOCK);
        match (block as u64).to_be_bytes().get(within) {
            Some(&of_the_number) => of_the_number,
            None => (block + at * 7) as u8,
        }
    };
    (0..size).map(byte).collect()
}

/// Content and its hash, as an honest sender ends a file.
pub fn whole(content: &[u8]) -> Vec<u8> {
    [content, digest(&SHA256, content).as_ref()].concat()
}

pub fn push_header(seq: u32, path: &Path, size: usize, force: bool) -> Vec<u8> {
    encode_request(&Request::Push(PushHeader {
        seq: seq.into(),
        path: path.to_str().unwrap().to_owned(),
        size: size as u64,
        force,
    }))
}

pub fn pull_header(seq: u32, path: &Path) -> Vec<u8> {
    encode_request(&Request::Pull(PullHeader {
        seq: seq.into(),
        path: path.to_str().unwrap().to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// Also past the 256 blocks after which a byte comes round again.
    #[test]
    fn no_two_blocks_of_the_content_are_alike() {
        let blocks = 600;
        let content = content(blocks * TRANSFER_BLOCK + 1);
        let different: HashSet<&[u8]> = content.chunks(TRANSFER_BLOCK).collect();
        assert_eq!(different.len(), blocks + 1);
    }
}
