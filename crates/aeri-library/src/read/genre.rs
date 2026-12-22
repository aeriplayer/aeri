//! The genres a `TCON` value names by number.

use lofty::id3::v1::GENRES;

/// The genres one `TCON` value holds.
///
/// A value is a number or `RX` or `CR`, or else `ID3v2.3`'s references in parentheses. Text after
/// the references is the genre, and replaces them. Anything else is kept as written.
pub(crate) fn names(value: &str) -> Vec<String> {
    if let Some(name) = name(value) {
        return vec![name.to_owned()];
    }
    let mut rest = value;
    let mut references = Vec::new();
    while let Some((reference, after)) = rest
        .strip_prefix('(')
        .and_then(|inside| inside.split_once(')'))
        .filter(|(inside, _)| is_reference(inside))
    {
        let written = &rest[..rest.len() - after.len()];
        references.push(name(reference).unwrap_or(written).to_owned());
        rest = after;
    }
    if references.is_empty() {
        vec![value.to_owned()]
    } else if rest.is_empty() {
        references
    } else {
        vec![rest.replace("((", "(")]
    }
}

fn is_reference(text: &str) -> bool {
    matches!(text, "RX" | "CR") || is_number(text)
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// What a reference stands for, when it stands for anything.
fn name(reference: &str) -> Option<&'static str> {
    match reference {
        "RX" => Some("Remix"),
        "CR" => Some("Cover"),
        _ if is_number(reference) => GENRES.get(reference.parse::<usize>().ok()?).copied(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn any_value_is_resolved_without_panicking(value in any::<String>()) {
            names(&value);
        }

        #[test]
        fn a_value_with_nothing_like_a_reference_comes_back_as_it_was(value in "[^0-9RC(]*") {
            prop_assert_eq!(names(&value), [value]);
        }

        #[test]
        fn values_built_like_references_never_panic(value in "[()0-9RXC a]{0,24}") {
            names(&value);
        }
    }

    #[test]
    fn a_number_below_192_is_the_genre_of_that_number() {
        assert_eq!(names("0"), ["Blues"]);
        assert_eq!(names("17"), ["Rock"]);
        assert_eq!(names("191"), ["Psybient"]);
    }

    #[test]
    fn rx_and_cr_are_remix_and_cover() {
        assert_eq!(names("RX"), ["Remix"]);
        assert_eq!(names("CR"), ["Cover"]);
        assert_eq!(names("(RX)(CR)"), ["Remix", "Cover"]);
    }

    #[test]
    fn each_reference_in_parentheses_is_a_genre() {
        assert_eq!(names("(17)"), ["Rock"]);
        assert_eq!(names("(17)(31)"), ["Rock", "Trance"]);
    }

    #[test]
    fn text_after_the_references_is_the_genre_alone() {
        assert_eq!(names("(4)Eurodisco"), ["Eurodisco"]);
        assert_eq!(names("(17)(31)Psy"), ["Psy"]);
        assert_eq!(names("(200)Psy"), ["Psy"]);
    }

    #[test]
    fn two_opening_parentheses_in_the_text_are_one() {
        assert_eq!(names("(17)((Live)"), ["(Live)"]);
        assert_eq!(names("(17)A ((B)"), ["A (B)"]);
    }

    #[test]
    fn a_number_that_names_no_genre_is_kept_as_written() {
        assert_eq!(names("192"), ["192"]);
        assert_eq!(names("(192)"), ["(192)"]);
        assert_eq!(names("(17)(999)"), ["Rock", "(999)"]);
        assert_eq!(
            names("99999999999999999999999"),
            ["99999999999999999999999"]
        );
    }

    #[test]
    fn anything_else_is_kept_as_written() {
        for value in [
            "",
            "Synthwave",
            "+17",
            " 17",
            "rx",
            "()",
            "(17",
            "(Not) Pop",
            "((17)",
            "Rock (17)",
        ] {
            assert_eq!(names(value), [value], "{value:?}");
        }
    }
}
