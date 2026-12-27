//! The helper's self-chosen name, on its way to the host person's screen.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_host::fuzzing::helper_label;
use reach_proto::limits::MAX_LABEL_CHARS;

fuzz_target!(|user: &str| {
    let label = helper_label(user);
    assert!(!label.is_empty());
    assert!(label.chars().count() <= MAX_LABEL_CHARS);
    assert!(!label.chars().any(char::is_control), "{label:?}");
});
