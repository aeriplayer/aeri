use std::num::NonZeroU32;

use proptest::prelude::*;
use toml::Table;

use super::{
    Edit, Onto, Side, add_tab, configure, move_widget, removable, remove, rename_tab, replace,
    resize, split, widget,
};
use crate::Layout;
use crate::tree::{Node, Split};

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

fn new_widget(n: i64) -> Table {
    let mut settings = Table::new();
    settings.insert("n".to_owned(), n.into());
    widget("w", settings)
}

/// The layout with one split of two widgets, `n = 0` and `n = 1`, sized as `sizes` says.
fn row(sizes: &str) -> Table {
    toml::from_str(&format!(
        "[root]\nkind = 'split'\naxis = 'row'\nsizes = {sizes}\nchildren = [\n\
         {{ kind = 'widget', widget = 'w', settings = {{ n = 0 }} }},\n\
         {{ kind = 'widget', widget = 'w', settings = {{ n = 1 }} }},\n]"
    ))
    .expect("TOML")
}

/// The tree in a few characters: `r[1 0, 3 1]` is a row of widget 0 and widget 1.
fn shape(node: &Node) -> String {
    match node {
        Node::Widget(widget) => widget.settings.table["n"]
            .as_integer()
            .unwrap_or_default()
            .to_string(),
        Node::Split(Split { axis, panes }) => {
            let panes: Vec<_> = panes
                .iter()
                .map(|pane| format!("{} {}", pane.weight, shape(&pane.node)))
                .collect();
            let axis = super::axis_name(*axis).chars().next().unwrap_or_default();
            format!("{axis}[{}]", panes.join(", "))
        }
        Node::Tabs(tabs) => {
            let pages: Vec<_> = tabs
                .pages
                .iter()
                .map(|page| format!("{} {}", page.title, shape(&page.node)))
                .collect();
            format!("t[{}]", pages.join(", "))
        }
    }
}

fn read(file: &Table) -> Layout {
    let text = toml::to_string(file).expect("TOML");
    Layout::parse(&text, &["w"]).unwrap_or_else(|error| panic!("{error}\n{text}"))
}

#[test]
fn a_split_along_the_parents_axis_joins_it_with_half_the_room() {
    let mut file = row("[4, 2]");

    let edit = split(&mut file, &[0], Side::Right, new_widget(2));

    assert_eq!(shape(&read(&file).root), "r[2 0, 2 2, 2 1]");
    assert_eq!(edit.fresh, Some(vec![1]));
}

#[test]
fn an_odd_size_is_halved_by_doubling_them_all() {
    let mut file = row("[1, 3]");

    split(&mut file, &[0], Side::Left, new_widget(2));

    assert_eq!(shape(&read(&file).root), "r[1 2, 1 0, 6 1]");
}

#[test]
fn the_largest_sizes_can_still_be_split() {
    let mut file = row("[4294967295, 4294967295]");

    split(&mut file, &[1], Side::Right, new_widget(2));

    read(&file);
}

#[test]
fn a_split_across_the_parents_axis_wraps_the_pane() {
    let mut file = row("[1, 3]");

    let edit = split(&mut file, &[1], Side::Above, new_widget(2));

    assert_eq!(shape(&read(&file).root), "r[1 0, 3 c[1 2, 1 1]]");
    assert_eq!(edit.fresh, Some(vec![1, 0]));
}

#[test]
fn a_replaced_widget_is_both_gone_and_new() {
    let mut file = row("[1, 3]");

    let edit = replace(&mut file, &[1], new_widget(2));

    assert_eq!(shape(&read(&file).root), "r[1 0, 3 2]");
    assert_eq!((edit.gone, edit.fresh), (Some(vec![1]), Some(vec![1])));
}

#[test]
fn only_a_widget_is_replaced() {
    let mut file = row("[1, 3]");

    let edit = replace(&mut file, &[], new_widget(2));

    assert_eq!(edit, Edit::default());
    assert_eq!(file, row("[1, 3]"));
}

#[test]
fn a_tab_added_to_a_pane_wraps_it_and_one_added_to_a_stack_joins_it() {
    let mut file = row("[1, 3]");

    let first = add_tab(&mut file, &[1], new_widget(2), "One", "Two");
    let second = add_tab(&mut file, &[1], new_widget(3), "unused", "Three");

    assert_eq!(
        shape(&read(&file).root),
        "r[1 0, 3 t[One 1, Two 2, Three 3]]"
    );
    assert_eq!(first.fresh, Some(vec![1, 1]));
    assert_eq!(first.reveal, Some((vec![1], 1)));
    assert_eq!(second.fresh, Some(vec![1, 2]));
    assert_eq!(second.reveal, Some((vec![1], 2)));
}

#[test]
fn a_tab_is_renamed() {
    let mut file = row("[1, 3]");
    add_tab(&mut file, &[1], new_widget(2), "One", "Two");

    rename_tab(&mut file, &[1], 0, "First");

    assert_eq!(shape(&read(&file).root), "r[1 0, 3 t[First 1, Two 2]]");
}

#[test]
fn a_split_left_with_one_pane_becomes_that_pane() {
    let mut file = row("[1, 3]");
    split(&mut file, &[1], Side::Below, new_widget(2));

    let edit = remove(&mut file, &[1, 0]);

    assert_eq!(shape(&read(&file).root), "r[1 0, 3 2]");
    assert_eq!(edit.gone, Some(vec![1, 0]));
}

#[test]
fn a_stack_left_with_one_page_stays_and_one_left_with_none_goes() {
    let mut file = row("[1, 3]");
    add_tab(&mut file, &[1], new_widget(2), "One", "Two");

    remove(&mut file, &[1, 0]);
    assert_eq!(shape(&read(&file).root), "r[1 0, 3 t[Two 2]]");

    let edit = remove(&mut file, &[1, 0]);
    assert_eq!(shape(&read(&file).root), "0");
    assert_eq!(edit.gone, Some(vec![1]));
}

#[test]
fn the_last_widget_stays() {
    let mut file = row("[1, 3]");
    remove(&mut file, &[1]);
    let before = file.clone();

    assert!(!removable(&file, &[]));
    assert_eq!(remove(&mut file, &[]), Edit::default());
    assert_eq!(file, before);
}

#[test]
fn undoing_swaps_what_went_and_what_came() {
    let edit = Edit {
        gone: Some(vec![0]),
        fresh: Some(vec![1]),
        moved: None,
        reveal: Some((vec![], 1)),
    };

    assert_eq!(
        edit.undone(),
        Edit {
            gone: Some(vec![1]),
            fresh: Some(vec![0]),
            moved: None,
            reveal: None,
        }
    );
}

/// A node as the file has it, its widgets not yet told apart.
fn tree() -> impl Strategy<Value = Table> {
    let leaf = Just(new_widget(0));
    leaf.prop_recursive(4, 24, 4, |inner| {
        prop_oneof![
            (
                prop_oneof!["row", "column"],
                prop::collection::vec((inner.clone(), 1_u32..=u32::MAX), 1..4)
            )
                .prop_map(|(axis, panes)| {
                    let (children, sizes): (Vec<_>, Vec<_>) = panes
                        .into_iter()
                        .map(|(child, size)| {
                            (toml::Value::Table(child), toml::Value::Integer(size.into()))
                        })
                        .unzip();
                    let mut node = Table::new();
                    node.insert("kind".to_owned(), "split".into());
                    node.insert("axis".to_owned(), axis.into());
                    node.insert("sizes".to_owned(), sizes.into());
                    node.insert("children".to_owned(), children.into());
                    node
                }),
            prop::collection::vec(inner, 1..4).prop_map(|pages| {
                let titles: Vec<_> = pages.iter().map(|_| "page".into()).collect();
                let pages: Vec<_> = pages.into_iter().map(toml::Value::Table).collect();
                let mut node = Table::new();
                node.insert("kind".to_owned(), "tabs".into());
                node.insert("titles".to_owned(), toml::Value::Array(titles));
                node.insert("children".to_owned(), pages.into());
                node
            }),
        ]
    })
}

/// Gives each widget of `node` its own number.
fn number(node: &mut toml::Value, next: &mut i64) {
    if let Some(settings) = node.get_mut("settings") {
        settings["n"] = (*next).into();
        *next += 1;
    }
    for child in node
        .get_mut("children")
        .and_then(toml::Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        number(child, next);
    }
}

fn places(node: &Node, here: &[usize], all: &mut Vec<Vec<usize>>) {
    all.push(here.to_vec());
    let children: Vec<&Node> = match node {
        Node::Widget(_) => Vec::new(),
        Node::Split(split) => split.panes.iter().map(|pane| &pane.node).collect(),
        Node::Tabs(tabs) => tabs.pages.iter().map(|page| &page.node).collect(),
    };
    for (index, child) in children.into_iter().enumerate() {
        places(child, &[here, &[index]].concat(), all);
    }
}

fn numbers(node: &Node) -> Vec<i64> {
    match node {
        Node::Widget(widget) => widget.settings.table["n"]
            .as_integer()
            .into_iter()
            .collect(),
        Node::Split(split) => split.panes.iter().flat_map(|p| numbers(&p.node)).collect(),
        Node::Tabs(tabs) => tabs.pages.iter().flat_map(|p| numbers(&p.node)).collect(),
    }
}

fn node_at<'a>(mut node: &'a Node, place: &[usize]) -> &'a Node {
    for &index in place {
        node = match node {
            Node::Widget(_) => node,
            Node::Split(split) => &split.panes[index].node,
            Node::Tabs(tabs) => &tabs.pages[index].node,
        };
    }
    node
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    Split(Side),
    Replace,
    AddTab,
    Rename,
    Remove,
    /// To the node that the index picks: beside it on that side, or else into it as a page.
    Move(Option<Side>, prop::sample::Index),
}

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![
        Just(Side::Left),
        Just(Side::Right),
        Just(Side::Above),
        Just(Side::Below)
    ]
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        side().prop_map(Operation::Split),
        (prop::option::of(side()), any::<prop::sample::Index>())
            .prop_map(|(side, to)| Operation::Move(side, to)),
        Just(Operation::Replace),
        Just(Operation::AddTab),
        Just(Operation::Rename),
        Just(Operation::Remove),
    ]
}

proptest! {
    #[test]
    fn every_operation_leaves_a_layout_holding_every_widget_but_those_it_took(
        root in tree(),
        operations in prop::collection::vec((operation(), any::<prop::sample::Index>()), 1..8),
    ) {
        let mut root = toml::Value::Table(root);
        let mut next = 0;
        number(&mut root, &mut next);
        let mut file = Table::new();
        file.insert("root".to_owned(), root);

        for (operation, which) in operations {
            let before = read(&file).root;
            let mut all = Vec::new();
            places(&before, &[], &mut all);
            let place = which.get(&all).clone();
            let new = new_widget(next);
            let edit = match operation {
                Operation::Split(side) => split(&mut file, &place, side, new),
                Operation::Replace => replace(&mut file, &place, new),
                Operation::AddTab => add_tab(&mut file, &place, new, "old", "new"),
                Operation::Rename => {
                    rename_tab(&mut file, &place, 0, "other");
                    Edit::default()
                }
                Operation::Remove => remove(&mut file, &place),
                Operation::Move(side, to) => {
                    let onto = side.map_or(Onto::Stack { name: "moved" }, Onto::Beside);
                    move_widget(&mut file, &place, to.get(&all), onto)
                }
            };
            let after = read(&file).root;

            let went = edit.gone.as_deref().map_or_else(Vec::new, |gone| {
                numbers(node_at(&before, gone))
            });
            let came = edit.fresh.as_deref().map(|fresh| numbers(node_at(&after, fresh)));
            if let Some(came) = &came {
                prop_assert_eq!(came, &vec![next]);
            }
            if let Some((was, is)) = &edit.moved {
                prop_assert_eq!(numbers(node_at(&before, was)), numbers(node_at(&after, is)));
                prop_assert!(matches!(node_at(&after, is), Node::Widget(_)));
            }
            let mut expected = numbers(&before);
            expected.retain(|n| !went.contains(n));
            expected.extend(came.into_iter().flatten());
            let mut held = numbers(&after);
            expected.sort_unstable();
            held.sort_unstable();
            prop_assert_eq!(held, expected);
            next += 1;
        }
    }
}

#[test]
fn a_widget_alone_in_nested_splits_stays() {
    let mut file: Table = toml::from_str(
        "[root]\nkind = 'split'\naxis = 'row'\nsizes = [1]\nchildren = [\n\
         { kind = 'split', axis = 'column', sizes = [1], children = [\n\
         { kind = 'widget', widget = 'w' },\n] },\n]",
    )
    .expect("TOML");
    let before = file.clone();

    assert!(!removable(&file, &[0, 0]));
    remove(&mut file, &[0, 0]);

    assert_eq!(file, before);
}

#[test]
fn a_node_that_does_not_say_as_much_of_each_child_as_it_has_is_left_alone() {
    // Sizes for fewer and for more than the two children, and the same of titles.
    for root in [
        "kind = 'split'\naxis = 'row'\nsizes = [1]",
        "kind = 'split'\naxis = 'row'\nsizes = [1, 1, 1]",
        "kind = 'tabs'\ntitles = ['a']",
        "kind = 'tabs'\ntitles = ['a', 'b', 'c']",
    ] {
        let mut file: Table = toml::from_str(&format!(
            "[root]\n{root}\nchildren = [\n\
             {{ kind = 'widget', widget = 'w' }},\n\
             {{ kind = 'widget', widget = 'w' }},\n]"
        ))
        .expect("TOML");
        let before = file.clone();

        assert_eq!(remove(&mut file, &[1]), Edit::default(), "{root}");
        if root.contains("tabs") {
            let added = add_tab(&mut file, &[], new_widget(2), "one", "two");
            assert_eq!(added, Edit::default(), "{root}");
        }

        assert_eq!(file, before, "{root}");
    }
}

/// A row of widget 0, and a stack of widget 1 and of a column of widgets 2 and 3.
fn nested() -> Table {
    toml::from_str(
        "[root]\nkind = 'split'\naxis = 'row'\nsizes = [2, 2]\nchildren = [
    { kind = 'widget', widget = 'w', settings = { n = 0 } },
    { kind = 'tabs', titles = ['One', 'Two'], children = [
        { kind = 'widget', widget = 'w', settings = { n = 1 } },
        { kind = 'split', axis = 'column', sizes = [1, 1], children = [
            { kind = 'widget', widget = 'w', settings = { n = 2 } },
            { kind = 'widget', widget = 'w', settings = { n = 3 } },
        ] },
    ] },
]",
    )
    .expect("TOML")
}

/// What moving did, as the places of the widget before and after.
fn moved(from: &[usize], to: &[usize]) -> (Vec<usize>, Vec<usize>) {
    (from.to_vec(), to.to_vec())
}

#[test]
fn a_widget_moved_along_its_split_keeps_the_split_and_halves_its_new_neighbors_room() {
    let mut file = row("[4, 2]");

    let edit = move_widget(&mut file, &[1], &[0], Onto::Beside(Side::Left));

    assert_eq!(shape(&read(&file).root), "r[2 1, 2 0]");
    assert_eq!(edit.moved, Some(moved(&[1], &[0])));
}

#[test]
fn a_widget_moved_across_its_split_of_two_takes_the_splits_place() {
    let mut file = row("[1, 3]");

    let edit = move_widget(&mut file, &[0], &[1], Onto::Beside(Side::Below));

    assert_eq!(shape(&read(&file).root), "c[1 1, 1 0]");
    assert_eq!(edit.moved, Some(moved(&[0], &[1])));
}

#[test]
fn a_widget_moved_out_of_a_split_lifts_what_stays_there() {
    let mut file = nested();

    let edit = move_widget(&mut file, &[1, 1, 0], &[0], Onto::Beside(Side::Right));

    assert_eq!(shape(&read(&file).root), "r[1 0, 1 2, 2 t[One 1, Two 3]]");
    assert_eq!(edit.moved, Some(moved(&[1, 1, 0], &[1])));
}

#[test]
fn a_widget_moved_to_before_the_split_it_was_in_is_found_there() {
    let mut file = nested();

    let edit = move_widget(&mut file, &[0], &[1, 1, 1], Onto::Beside(Side::Above));

    assert_eq!(shape(&read(&file).root), "t[One 1, Two c[2 2, 1 0, 1 3]]");
    assert_eq!(edit.moved, Some(moved(&[0], &[1, 1])));
}

#[test]
fn a_widget_moved_into_a_stack_is_its_last_page_and_is_shown() {
    let mut file = nested();

    let edit = move_widget(&mut file, &[0], &[1], Onto::Stack { name: "Zero" });

    assert_eq!(
        shape(&read(&file).root),
        "t[One 1, Two c[1 2, 1 3], Zero 0]"
    );
    assert_eq!(edit.moved, Some(moved(&[0], &[2])));
    assert_eq!(edit.reveal, Some((Vec::new(), 2)));
}

#[test]
fn a_page_moved_to_another_stack_takes_its_title_along() {
    let mut file = nested();
    add_tab(&mut file, &[0], new_widget(4), "Zero", "Four");

    let edit = move_widget(&mut file, &[1, 0], &[0], Onto::Stack { name: "unused" });

    assert_eq!(
        shape(&read(&file).root),
        "r[2 t[Zero 0, Four 4, One 1], 2 t[Two c[1 2, 1 3]]]"
    );
    assert_eq!(edit.reveal, Some((vec![0], 2)));
}

#[test]
fn a_widget_deeper_in_a_page_can_become_a_page_of_the_stack() {
    let mut file = nested();

    let edit = move_widget(&mut file, &[1, 1, 1], &[1], Onto::Stack { name: "Three" });

    assert_eq!(
        shape(&read(&file).root),
        "r[2 0, 2 t[One 1, Two 2, Three 3]]"
    );
    assert_eq!(edit.moved, Some(moved(&[1, 1, 1], &[1, 2])));
}

#[test]
fn a_move_that_would_change_nothing_or_cannot_be_made_changes_nothing() {
    for (from, to, onto) in [
        // Beside itself.
        (&[0][..], &[0][..], Onto::Beside(Side::Right)),
        // Into the stack whose page it is.
        (&[1, 0], &[1], Onto::Stack { name: "x" }),
        // What is no widget does not move, and nothing goes beside it.
        (&[1], &[0], Onto::Beside(Side::Left)),
        (&[0], &[1], Onto::Beside(Side::Left)),
        // Only a stack takes a page.
        (&[0], &[1, 0], Onto::Stack { name: "x" }),
        // Nothing is there.
        (&[5], &[0], Onto::Beside(Side::Left)),
        (&[0], &[5], Onto::Beside(Side::Left)),
    ] {
        let mut file = nested();

        let edit = move_widget(&mut file, from, to, onto);

        assert_eq!((edit, file), (Edit::default(), nested()), "{from:?} {to:?}");
    }
}

#[test]
fn undoing_a_move_moves_the_widget_back() {
    let mut file = nested();

    let edit = move_widget(&mut file, &[0], &[1], Onto::Stack { name: "x" });

    assert_eq!(edit.undone().moved, Some(moved(&[2], &[0])));
}

#[test]
fn a_widget_given_other_settings_is_gone_and_fresh_where_it_is() {
    let mut changed = row("[1, 1]");
    let mut settings = Table::new();
    settings.insert("n".to_owned(), 5.into());

    let edit = configure(&mut changed, &[1], "w", settings);

    assert_eq!(edit.gone, Some(vec![1]));
    assert_eq!(edit.fresh, Some(vec![1]));
    assert_eq!(
        changed["root"]["children"][1]["settings"]["n"].as_integer(),
        Some(5)
    );
}

#[test]
fn settings_left_empty_are_left_out() {
    let mut changed = row("[1, 1]");

    configure(&mut changed, &[0], "w", Table::new());

    assert!(changed["root"]["children"][0].get("settings").is_none());
}

#[test]
fn the_settings_it_has_and_another_widget_change_nothing() {
    let mut changed = row("[1, 1]");
    let held = changed["root"]["children"][0]["settings"]
        .as_table()
        .expect("settings")
        .clone();

    assert_eq!(configure(&mut changed, &[0], "w", held), Edit::default());
    assert_eq!(
        configure(&mut changed, &[0], "other", Table::new()),
        Edit::default()
    );
    assert_eq!(
        configure(&mut changed, &[], "w", Table::new()),
        Edit::default()
    );

    assert_eq!(changed, row("[1, 1]"));
}
