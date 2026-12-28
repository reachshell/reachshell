//! What a transfer is made of on the wire, for a client or host that sends it
//! by hand.

use std::path::Path;

use aws_lc_rs::digest::{SHA256, digest};
use reach_proto::limits::TRANSFER_BLOCK;
use reach_proto::transfer::{PullHeader, PushHeader, Request, encode_request};

/// The content of a file of this size, in which no two blocks are alike.
pub fn content(size: usize) -> Vec<u8> {
    (0..size)
        .map(|at| (at / TRANSFER_BLOCK + at * 7) as u8)
        .collect()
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
