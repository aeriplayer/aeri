//! Arbitrary bytes through the tag reader must never panic, hang, or exhaust memory.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    aeri_library::read_bytes(data);
});
