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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_escaped_and_everything_else_is_left_as_it_is() {
        let shown = Printable("Sigur Rós — \x1b[31m\ta\nb\u{9b}").to_string();

        assert_eq!(shown, "Sigur Rós — \\u{1b}[31m\\ta\\nb\\u{9b}");
    }
}
