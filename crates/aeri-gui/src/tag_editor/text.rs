//! A field's values as the text of its text area: one value to a line.

use std::sync::Arc;

const BREAKS: [char; 2] = ['\n', '\r'];

/// `values` one to a line, or `None` when one holds a line break and so cannot be a line.
pub(crate) fn text_of(values: &[Arc<str>]) -> Option<String> {
    values
        .iter()
        .all(|value| !value.contains(BREAKS))
        .then(|| values.join("\n"))
}

/// The value on each line. Empty lines are no value.
pub(crate) fn values_of(text: &str) -> Vec<Arc<str>> {
    text.split(BREAKS)
        .filter(|line| !line.is_empty())
        .map(Arc::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use proptest::prelude::*;

    use super::{text_of, values_of};

    #[test]
    fn a_line_feed_or_a_return_ends_a_value_and_empty_lines_are_none() {
        assert_eq!(
            values_of("a\r\n\n b \n"),
            [Arc::from("a"), Arc::from(" b ")]
        );
    }

    #[test]
    fn a_value_with_a_line_break_cannot_be_a_line() {
        assert_eq!(text_of(&["a".into(), "b\nc".into()]), None);
        assert_eq!(text_of(&["a\rb".into()]), None);
    }

    proptest! {
        #[test]
        fn values_come_back_from_their_text(values in prop::collection::vec("[^\r\n]+", 0..8)) {
            let values: Vec<Arc<str>> = values.into_iter().map(Arc::from).collect();

            let text = text_of(&values).expect("no value holds a line break");

            prop_assert_eq!(values_of(&text), values);
        }
    }
}
