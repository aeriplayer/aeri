//! Arbitrary bytes through the reader of the listener's requests must never panic, hang, or
//! exhaust memory.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Refusing them is the usual answer: only a crash is a failure.
    drop(aeri_player::read_request(data));
});
