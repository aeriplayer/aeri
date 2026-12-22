//! Arbitrary bytes checked for a tag write, in memory, must never panic or hang.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // A refusal is an answer: only a panic or a hang is a finding.
    drop(aeri_library::check_bytes(data));
});
