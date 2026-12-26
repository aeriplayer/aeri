//! Arbitrary bytes through the M3U parser must never panic, hang, or exhaust memory.

#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let list = aeri_player::parse_m3u(data, Path::new("/library"));
    let lines = data.split(|&byte| byte == b'\n').count();
    assert!(list.sources.len() + list.skipped.len() <= lines);
});
