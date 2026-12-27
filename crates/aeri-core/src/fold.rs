//! Text folded for matching and sorting: one key per spelling a person would type for it.

use std::borrow::Cow;

use icu_casemap::CaseMapper;
use icu_normalizer::{ComposingNormalizer, DecomposingNormalizer};
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

/// `text` folded for matching and sorting: compatibility-decomposed, case folded, stripped of
/// nonspacing marks, with the Latin letters that have no decomposition mapped to their nearest
/// ASCII spelling.
///
/// `Dødheimsgard`, `Motörhead` and `Weiß` fold to `dodheimsgard`, `motorhead` and `weiss`. Text in
/// other scripts is folded but not transliterated. The result is borrowed when `text` is already
/// folded, so text that is plain lower-case ASCII costs no allocation, and other ASCII is lower-cased without
/// calling ICU.
#[must_use]
pub fn fold(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        };
    }

    let folded = folded(text);
    if folded == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(folded)
    }
}

/// `text` in composed Unicode (NFC), the form aeri names files in.
#[must_use]
pub fn nfc(text: &str) -> Cow<'_, str> {
    ComposingNormalizer::new_nfc().normalize(text)
}

/// `name` as a disk that ignores case and Unicode form compares it.
///
/// Two names with one key can be one file there. Accents stay, unlike in [`fold`], so
/// `Motörhead` and `Motorhead` keep two keys.
#[must_use]
pub fn name_key(name: &str) -> String {
    // Decomposed first, so that folding sees each letter apart from its marks.
    let decomposed = DecomposingNormalizer::new_nfd().normalize(name);
    let cased = CaseMapper::new().fold_string(&decomposed);
    ComposingNormalizer::new_nfc()
        .normalize(&cased)
        .into_owned()
}

fn folded(text: &str) -> String {
    let decompose = DecomposingNormalizer::new_nfkd();
    let marks = CodePointMapData::<GeneralCategory>::new();

    // Folding can produce characters that decompose again (a dotted capital I folds to an `i`
    // and a combining dot), and decomposing can produce capitals, so each runs after the other.
    // Folding runs first as well, because it turns a mark (an iota subscript) into a letter, and
    // decomposing reorders marks but never letters: a mark folded after that is left where the
    // input's case happened to put it.
    let mapper = CaseMapper::new();
    let first = mapper.fold_string(text);
    let decomposed = decompose.normalize(&first);
    let cased = mapper.fold_string(&decomposed);
    let settled = decompose.normalize(&cased);

    let mut out = String::with_capacity(settled.len());
    for letter in settled.chars() {
        if marks.get(letter) == GeneralCategory::NonspacingMark {
            continue;
        }
        match plain(letter) {
            Some(spelling) => out.push_str(spelling),
            None => out.push(letter),
        }
    }
    out
}

/// The letters that Unicode does not decompose into a base and a mark, though a reader sees them as
/// a variant of an ASCII spelling. Each is already case folded.
const fn plain(letter: char) -> Option<&'static str> {
    Some(match letter {
        'ø' => "o",
        'ł' => "l",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        'ð' | 'đ' => "d",
        'ħ' => "h",
        'ı' => "i",
        'ŧ' => "t",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn nfc_composes_and_changes_nothing_else() {
        assert_eq!(nfc("Mo\u{308}tley AC/DC"), "M\u{f6}tley AC/DC");
    }

    #[test]
    fn a_name_key_ignores_case_and_unicode_form_and_keeps_accents() {
        for (one, other) in [
            ("A.flac", "a.flac"),
            ("Mot\u{f6}rhead", "MOTO\u{308}RHEAD"),
            ("Wei\u{df}", "WEISS"),
        ] {
            assert_eq!(name_key(one), name_key(other), "{one} {other}");
        }
        assert_ne!(name_key("Mot\u{f6}rhead"), name_key("Motorhead"));
    }

    proptest! {
        #[test]
        fn a_name_key_is_its_own_key(name in any::<String>()) {
            let key = name_key(&name);

            prop_assert_eq!(name_key(&key), key.as_str());
        }
    }

    #[test]
    fn names_from_a_metal_library_fold_to_the_spelling_a_keyboard_types() {
        let cases = [
            ("Dødheimsgard", "dodheimsgard"),
            ("Mgła", "mgla"),
            ("Ævangelist", "aevangelist"),
            ("Þursaflokkurinn", "thursaflokkurinn"),
            ("Ðrudkh", "drudkh"),
            ("Motörhead", "motorhead"),
            ("Mötley Crüe", "motley crue"),
            ("Sólstafir", "solstafir"),
            ("Weiß", "weiss"),
            ("Öxxö Xööx", "oxxo xoox"),
            ("Blue Öyster Cült", "blue oyster cult"),
            ("MØ", "mo"),
        ];

        for (name, key) in cases {
            assert_eq!(fold(name), key, "{name}");
        }
    }

    #[test]
    fn every_mapped_letter_is_exercised_in_both_cases() {
        let cases = [
            ("Ø", "o"),
            ("Ł", "l"),
            ("Æ", "ae"),
            ("Œ", "oe"),
            ("Þ", "th"),
            ("Ð", "d"),
            ("Đ", "d"),
            ("Ħ", "h"),
            ("I\u{307}", "i"),
            ("ı", "i"),
            ("Ŧ", "t"),
            ("ŧ", "t"),
        ];

        for (letter, key) in cases {
            assert_eq!(fold(letter), key, "{letter}");
        }
    }

    #[test]
    fn ligatures_and_compatibility_forms_are_spread() {
        assert_eq!(fold("ﬁnal"), "final");
        assert_eq!(fold("ĳsselmeer"), "ijsselmeer");
        assert_eq!(fold("ｆｕｌｌｗｉｄｔｈ"), "fullwidth");
    }

    #[test]
    fn composed_and_decomposed_spellings_fold_alike() {
        assert_eq!(fold("Sigur Rós"), fold("Sigur Ros\u{301}"));
        assert_eq!(fold("Sigur Rós"), "sigur ros");
    }

    #[test]
    fn greek_final_sigma_folds_to_the_ordinary_one() {
        assert_eq!(fold("ΟΔΟΣ"), fold("οδος"));
    }

    #[test]
    fn a_mark_that_case_folding_turns_into_a_letter_does_not_make_the_key_depend_on_case() {
        let text = "ᾷ\u{113cf}";
        assert_eq!(fold(text), fold(&text.to_uppercase()));
    }

    #[test]
    fn other_scripts_are_folded_but_not_transliterated() {
        assert_eq!(fold("Аркона"), "аркона");
        assert_eq!(fold("東京"), "東京");
    }

    #[test]
    fn text_that_is_already_folded_is_borrowed() {
        for text in ["", "plain ascii 42", "аркона", "dodheimsgard"] {
            assert!(matches!(fold(text), Cow::Borrowed(_)), "{text:?}");
        }
        assert!(matches!(fold("Dødheimsgard"), Cow::Owned(_)));
        assert!(matches!(fold("PLAIN"), Cow::Owned(_)));
    }

    proptest! {
        #[test]
        fn folding_twice_is_folding_once(text in "\\PC{0,24}") {
            let once = fold(&text).into_owned();
            prop_assert_eq!(fold(&once), once.as_str());
        }

        #[test]
        fn folding_ignores_case(text in "\\PC{0,24}") {
            let (upper, lower) = (text.to_uppercase(), text.to_lowercase());
            prop_assert_eq!(fold(&upper), fold(&lower));
        }

        #[test]
        fn ascii_folds_to_its_lower_case(text in "[ -~]{0,24}") {
            prop_assert_eq!(fold(&text), text.to_ascii_lowercase());
        }
    }
}
