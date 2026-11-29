//! Arbitrary text through the format and query parsers must never panic, hang, or exhaust memory,
//! and one that parses must print as text that parses to the same value.

#![no_main]

use aeri_script::{Format, Query};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    match text.parse::<Format>() {
        Ok(format) => {
            let shown = format.to_string();
            assert_eq!(shown.parse::<Format>().as_ref(), Ok(&format), "{shown:?}");
        }
        Err(error) => assert!(text.get(error.span.clone()).is_some(), "{error}"),
    }
    match text.parse::<Query>() {
        Ok(query) => {
            let shown = query.to_string();
            assert_eq!(shown.parse::<Query>().as_ref(), Ok(&query), "{shown:?}");
        }
        Err(error) => assert!(text.get(error.span.clone()).is_some(), "{error}"),
    }
});
