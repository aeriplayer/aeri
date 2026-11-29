//! Arbitrary text through the format and query parsers must never panic, hang, or exhaust memory,
//! and one that parses must print as text that parses to the same value, under the empty table
//! and under foobar2000's.

#![no_main]

use aeri_script::{Fallbacks, Format, Query};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    for fallbacks in [Fallbacks::default(), Fallbacks::defaults()] {
        match Format::parse(&text, &fallbacks) {
            Ok(format) => {
                let shown = format.to_string();
                assert_eq!(
                    Format::parse(&shown, &fallbacks).as_ref(),
                    Ok(&format),
                    "{shown:?}"
                );
            }
            Err(error) => assert!(text.get(error.span.clone()).is_some(), "{error}"),
        }
        match Query::parse(&text, &fallbacks) {
            Ok(query) => {
                let shown = query.to_string();
                assert_eq!(
                    Query::parse(&shown, &fallbacks).as_ref(),
                    Ok(&query),
                    "{shown:?}"
                );
            }
            Err(error) => assert!(text.get(error.span.clone()).is_some(), "{error}"),
        }
    }
});
