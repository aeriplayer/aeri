//! Text made safe to write to a terminal.

use std::fmt::{self, Write as _};

/// Text with each control character escaped: a tag, a file name, or an error that quotes one
/// can hold one, which a terminal would act on.
#[derive(Debug, Clone, Copy)]
pub struct Printable<'a>(pub &'a str);

impl fmt::Display for Printable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.chars().try_for_each(|character| {
            if character.is_control() {
                write!(f, "{}", character.escape_debug())
            } else {
                f.write_char(character)
            }
        })
    }
}
