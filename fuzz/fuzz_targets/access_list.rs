//! The integrity labels in an access list, as Windows gives it out for a pipe or a
//! folder that another program can have made.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_transfer::fuzzing::labels_in;

/// What is before the entries, and the shortest entry with a label.
const HEADER: usize = 8;
const LABEL: usize = 20;

fuzz_target!(|list: &[u8]| {
    if let Some(labels) = labels_in(list) {
        // None is made up: each has its own bytes in the list.
        assert!(HEADER + labels.len() * LABEL <= list.len(), "{labels:?}");
    }
});
