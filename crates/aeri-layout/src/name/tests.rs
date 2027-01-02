use super::{BUILT_IN, LayoutName, LayoutNameError, MAX_BYTES, built_in, listed};
use crate::Layout;

fn named(name: &str) -> LayoutName {
    LayoutName::new(name).expect("a name")
}

#[test]
fn a_name_is_what_a_file_can_be_called() {
    let long = "a".repeat(MAX_BYTES);
    for name in ["My layout", "90s: CDs", "Ünï", &long] {
        assert_eq!(named(name).as_str(), name);
        assert_eq!(named(name).to_string(), name);
    }
    for (name, error) in [
        ("", LayoutNameError::Empty),
        ("  ", LayoutNameError::Empty),
        (" a", LayoutNameError::Padded),
        ("a ", LayoutNameError::Padded),
        (".", LayoutNameError::Dot),
        ("..", LayoutNameError::Dot),
        (".hidden", LayoutNameError::Dot),
        ("a/b", LayoutNameError::Character),
        ("a\nb", LayoutNameError::Character),
        ("a\0b", LayoutNameError::Character),
        (&format!("{long}a"), LayoutNameError::Long),
    ] {
        assert_eq!(LayoutName::new(name), Err(error), "{name:?}");
    }
}

#[test]
fn names_are_the_same_whatever_their_case() {
    assert!(named("Été").matches("été"));
    assert!(!named("a").matches("b"));
    assert_eq!(built_in(&named("COLUMNS")), Some(&BUILT_IN[1]));
    assert_eq!(built_in(&named("Mine")), None);
}

#[test]
fn the_list_has_the_built_in_layouts_then_the_rest_by_name_each_once() {
    let stored = [named("zeta"), named("compact"), named("Alpha")];

    let names = listed(&stored, &named("mid"));

    assert_eq!(
        names,
        ["Default", "Columns", "Compact", "Alpha", "mid", "zeta"].map(named)
    );
    assert_eq!(listed(&stored, &named("ALPHA")).len(), 5);
}

#[test]
fn each_built_in_layout_parses_and_says_its_name() {
    let ids = [
        "cover",
        "filter",
        "health",
        "library-tree",
        "playlist",
        "playlist-tabs",
        "queue",
        "search",
        "seekbar",
        "status",
        "transport",
        "volume",
    ];
    for built_in in BUILT_IN {
        let layout = Layout::parse(built_in.text, &ids).expect(built_in.name);

        assert_eq!(layout.name.as_str(), built_in.name);
    }
}
