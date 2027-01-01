use std::num::NonZeroU32;

use toml::Table;

use super::resize;

const FILE: &str = r#"
[root]
kind = "split"
axis = "row"
sizes = [1, 3]
children = [
    { kind = "widget", widget = "a" },
    { kind = "tabs", titles = ["One"], children = [
        { kind = "split", axis = "column", sizes = [1, 1], children = [
            { kind = "widget", widget = "b" },
            { kind = "widget", widget = "c" },
        ] },
    ] },
]
"#;

fn file() -> Table {
    toml::from_str(FILE).expect("TOML")
}

fn sizes(values: &[u32]) -> Vec<NonZeroU32> {
    values
        .iter()
        .map(|value| NonZeroU32::new(*value).expect("non-zero"))
        .collect()
}

#[test]
fn the_sizes_of_the_split_at_the_place_change_and_nothing_else() {
    let mut changed = file();

    resize(&mut changed, &[1, 0], &sizes(&[200, 300]));

    let expected: Table =
        toml::from_str(&FILE.replace("sizes = [1, 1]", "sizes = [200, 300]")).expect("TOML");
    assert_eq!(changed, expected);
}

#[test]
fn the_root_is_the_place_with_no_steps() {
    let mut changed = file();

    resize(&mut changed, &[], &sizes(&[200, 300]));

    let expected: Table =
        toml::from_str(&FILE.replace("sizes = [1, 3]", "sizes = [200, 300]")).expect("TOML");
    assert_eq!(changed, expected);
}

#[test]
fn a_place_without_a_split_of_as_many_panes_changes_nothing() {
    let mut changed = file();

    resize(&mut changed, &[0], &sizes(&[5, 5]));
    resize(&mut changed, &[7], &sizes(&[5, 5]));
    resize(&mut changed, &[], &sizes(&[5, 5, 5]));

    assert_eq!(changed, file());
}
