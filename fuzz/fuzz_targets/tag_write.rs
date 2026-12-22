//! Arbitrary bytes checked for a tag write, in memory, must never panic or hang.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    aeri_library::check_bytes(data);
});
