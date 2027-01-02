use std::fmt::Write as _;

use proptest::prelude::*;

use super::*;
use crate::DEFAULT_LAYOUT;

/// Every id the default layout names, which the GUI's registry must also have.
const DEFAULT_IDS: [&str; 12] = [
    "library-tree",
    "filter",
    "health",
    "queue",
    "search",
    "playlist-tabs",
    "playlist",
    "cover",
    "transport",
    "seekbar",
    "volume",
    "status",
];

const IDS: [&str; 3] = ["alpha", "beta", "gamma"];

fn parse(source: &str) -> Layout {
    Layout::parse(source, &IDS).unwrap_or_else(|error| panic!("{source}\n{error}"))
}

fn error(source: &str) -> LayoutError {
    Layout::parse(source, &IDS).expect_err("the layout does not parse")
}

fn widget(id: &str) -> String {
    format!("{{ kind = \"widget\", widget = \"{id}\" }}")
}

fn root(body: &str) -> String {
    format!("[root]\n{body}\n")
}

// ---- the default layout ----

#[test]
fn the_default_layout_parses_with_every_widget_it_names() {
    let layout = Layout::parse(DEFAULT_LAYOUT, &DEFAULT_IDS).expect("the default layout parses");

    assert_eq!(layout.window.width.get(), 1400);
    assert_eq!(layout.window.height.get(), 900);
    let Node::Split(split) = &layout.root else {
        panic!("the root is a split");
    };
    assert_eq!(split.axis, Axis::Row);
    assert_eq!(
        split
            .panes
            .iter()
            .map(|pane| pane.weight.get())
            .collect::<Vec<_>>(),
        [1, 3]
    );
}

fn walk(node: &Node, seen: &mut Vec<String>) {
    match node {
        Node::Split(split) => split.panes.iter().for_each(|pane| walk(&pane.node, seen)),
        Node::Tabs(tabs) => tabs.pages.iter().for_each(|page| walk(&page.node, seen)),
        Node::Widget(widget) => seen.push(widget.id.clone()),
    }
}

#[test]
fn the_default_layout_names_each_widget_id_it_is_read_against_and_no_other() {
    let mut seen = Vec::new();
    let layout = Layout::parse(DEFAULT_LAYOUT, &DEFAULT_IDS).expect("it parses");
    walk(&layout.root, &mut seen);
    seen.sort();
    let mut expected: Vec<String> = DEFAULT_IDS.iter().map(|id| (*id).to_owned()).collect();
    expected.sort();

    assert_eq!(seen, expected);
}

#[test]
fn a_widget_keeps_its_settings_and_the_line_they_start_on() {
    let layout = Layout::parse(DEFAULT_LAYOUT, &DEFAULT_IDS).expect("it parses");
    let Node::Split(outer) = &layout.root else {
        panic!("a split");
    };
    let Node::Split(right) = &outer.panes[1].node else {
        panic!("a split");
    };
    let Node::Widget(playlist) = &right.panes[1].node else {
        panic!("the playlist");
    };

    assert_eq!(playlist.id, "playlist");
    assert!(playlist.settings.table.contains_key("columns"));
    let line = DEFAULT_LAYOUT
        .lines()
        .nth(playlist.settings.line - 1)
        .expect("the line is in the file");
    assert!(line.contains("widget = \"playlist\""), "{line}");
}

// ---- every node kind ----

#[test]
fn a_split_a_tab_stack_and_a_widget_parse() {
    let layout = parse(&root(&format!(
        "kind = \"split\"\naxis = \"column\"\nsizes = [2, 1]\nchildren = [\n  {},\n  {{ kind = \"tabs\", titles = [\"One\", \"Two\"], children = [{}, {}] }},\n]",
        widget("alpha"),
        widget("beta"),
        widget("gamma"),
    )));

    let Node::Split(split) = layout.root else {
        panic!("a split");
    };
    assert_eq!(split.axis, Axis::Column);
    assert_eq!(split.panes[0].weight.get(), 2);
    let Node::Tabs(tabs) = &split.panes[1].node else {
        panic!("tabs");
    };
    assert_eq!(
        tabs.pages
            .iter()
            .map(|page| page.title.as_str())
            .collect::<Vec<_>>(),
        ["One", "Two"]
    );
}

#[test]
fn a_widget_without_settings_has_an_empty_table_and_the_place_of_its_node() {
    let layout = parse(&root("kind = \"widget\"\nwidget = \"alpha\""));

    let Node::Widget(widget) = layout.root else {
        panic!("a widget");
    };
    assert!(widget.settings.table.is_empty());
    assert_eq!(
        widget.settings.line, 1,
        "a table's span starts at its header"
    );
}

#[test]
fn a_missing_window_is_the_default_size_and_a_present_one_is_the_whole_truth() {
    let body = root(
        &widget("alpha")
            .replace("{ kind", "kind")
            .replace(" }", "")
            .replace(", widget", "\nwidget"),
    );

    assert_eq!(parse(&body).window.width.get(), 1400);
    let sized = format!("[window]\nwidth = 640\nheight = 480\n{body}");
    assert_eq!(parse(&sized).window.height.get(), 480);
    let half = format!("[window]\nwidth = 640\n{body}");
    assert!(error(&half).message.contains("height"), "{}", error(&half));
}

#[test]
fn a_window_title_format_is_read_with_where_it_is() {
    let body = root(
        &widget("alpha")
            .replace("{ kind", "kind")
            .replace(" }", "")
            .replace(", widget", "\nwidget"),
    );

    assert_eq!(parse(&body).window.title, None);
    let titled = format!("[window]\nwidth = 640\nheight = 480\ntitle = \"now - aeri\"\n{body}");
    let title = parse(&titled).window.title.expect("a title");
    assert_eq!(title.format, "now - aeri");
    assert_eq!((title.line, title.column), (4, 9));
    let wrong = format!("[window]\nwidth = 640\nheight = 480\ntitle = 3\n{body}");
    assert!(
        error(&wrong).message.contains("string"),
        "{}",
        error(&wrong)
    );
}

#[test]
fn the_window_size_is_a_positive_whole_number() {
    for bad in ["0", "-5", "4294967296"] {
        let source = format!(
            "[window]\nwidth = {bad}\nheight = 480\n[root]\nkind = \"widget\"\nwidget = \"alpha\"\n"
        );

        let found = error(&source);

        assert_eq!(found.line, 2, "{bad}");
        assert!(found.message.contains("width"), "{found}");
    }
}

// ---- the rules, one error each ----

#[test]
fn text_that_is_not_toml_is_an_error_at_the_place_it_breaks() {
    let found = error("[root\nkind = 1");

    assert_eq!(found.line, 1);
}

#[test]
fn an_unknown_key_is_named_at_its_line() {
    let found = error(&root("kind = \"widget\"\nwidget = \"alpha\"\ncolor = 3"));

    assert_eq!(found.line, 4);
    assert!(found.message.contains("color"), "{found}");
}

#[test]
fn an_unknown_key_in_the_window_is_named_too() {
    let found = error(
        "[window]\nwidth = 1\nheight = 1\ndepth = 2\n[root]\nkind = \"widget\"\nwidget = \"alpha\"\n",
    );

    assert_eq!(found.line, 4);
    assert!(found.message.contains("depth"), "{found}");
}

#[test]
fn an_unknown_kind_lists_the_three_there_are() {
    let found = error(&root("kind = \"grid\""));

    assert_eq!(found.line, 2);
    assert!(found.message.contains("`grid`"), "{found}");
    assert!(
        found.message.contains("`split`, `tabs` or `widget`"),
        "{found}"
    );
}

#[test]
fn an_unknown_widget_lists_the_ones_there_are() {
    let found = error(&root("kind = \"widget\"\nwidget = \"delta\""));

    assert_eq!(found.line, 3);
    assert!(found.message.contains("`delta`"), "{found}");
    assert!(
        found.message.contains("`alpha`, `beta`, `gamma`"),
        "{found}"
    );
}

#[test]
fn a_key_that_the_kind_does_not_take_is_refused() {
    let cases = [
        (
            "kind = \"widget\"\nwidget = \"alpha\"\naxis = \"row\"",
            "axis",
            "a widget",
        ),
        (
            "kind = \"widget\"\nwidget = \"alpha\"\nsizes = [1]",
            "sizes",
            "a widget",
        ),
        (
            "kind = \"widget\"\nwidget = \"alpha\"\ntitles = [\"x\"]",
            "titles",
            "a widget",
        ),
        (
            "kind = \"widget\"\nwidget = \"alpha\"\nchildren = []",
            "children",
            "a widget",
        ),
        (
            "kind = \"tabs\"\ntitles = []\nchildren = []\nwidget = \"alpha\"",
            "widget",
            "tabs",
        ),
        (
            "kind = \"tabs\"\ntitles = []\nchildren = []\nsettings = {}",
            "settings",
            "tabs",
        ),
        (
            "kind = \"tabs\"\ntitles = []\nchildren = []\naxis = \"row\"",
            "axis",
            "tabs",
        ),
        (
            "kind = \"tabs\"\ntitles = []\nchildren = []\nsizes = []",
            "sizes",
            "tabs",
        ),
        (
            "kind = \"split\"\naxis = \"row\"\nsizes = []\nchildren = []\ntitles = []",
            "titles",
            "a split",
        ),
        (
            "kind = \"split\"\naxis = \"row\"\nsizes = []\nchildren = []\nwidget = \"alpha\"",
            "widget",
            "a split",
        ),
        (
            "kind = \"split\"\naxis = \"row\"\nsizes = []\nchildren = []\nsettings = {}",
            "settings",
            "a split",
        ),
    ];

    for (body, key, what) in cases {
        let found = error(&root(body));

        assert!(
            found.message.contains(&format!("{what} has no `{key}`")),
            "{body}\n{found}"
        );
    }
}

#[test]
fn a_key_a_kind_needs_is_asked_for() {
    let cases = [
        ("kind = \"widget\"", "a widget needs `widget`"),
        (
            "kind = \"split\"\nsizes = [1]\nchildren = []",
            "a split needs `axis`",
        ),
        (
            "kind = \"split\"\naxis = \"row\"\nchildren = []",
            "a split needs `sizes`",
        ),
        (
            "kind = \"split\"\naxis = \"row\"\nsizes = [1]",
            "a split needs `children`",
        ),
        ("kind = \"tabs\"\nchildren = []", "tabs needs `titles`"),
        ("kind = \"tabs\"\ntitles = []", "tabs needs `children`"),
    ];

    for (body, expected) in cases {
        let found = error(&root(body));

        assert!(found.message.contains(expected), "{body}\n{found}");
        assert_eq!(found.line, 1, "the whole node is what is wrong: {body}");
    }
}

#[test]
fn an_axis_is_row_or_column() {
    let found = error(&root(&format!(
        "kind = \"split\"\naxis = \"diagonal\"\nsizes = [1]\nchildren = [{}]",
        widget("alpha")
    )));

    assert_eq!(found.line, 3);
    assert!(found.message.contains("`row` or `column`"), "{found}");
}

#[test]
fn a_split_or_tabs_with_no_children_is_refused() {
    let split = error(&root(
        "kind = \"split\"\naxis = \"row\"\nsizes = []\nchildren = []",
    ));
    let tabs = error(&root("kind = \"tabs\"\ntitles = []\nchildren = []"));

    assert!(split.message.contains("at least one child"), "{split}");
    assert!(tabs.message.contains("at least one child"), "{tabs}");
}

#[test]
fn sizes_and_titles_must_match_the_children_one_for_one() {
    let sizes = error(&root(&format!(
        "kind = \"split\"\naxis = \"row\"\nsizes = [1]\nchildren = [{}, {}]",
        widget("alpha"),
        widget("beta")
    )));
    let titles = error(&root(&format!(
        "kind = \"tabs\"\ntitles = [\"a\", \"b\", \"c\"]\nchildren = [{}]",
        widget("alpha")
    )));

    assert_eq!(sizes.line, 4);
    assert!(sizes.message.contains("2 children but 1 sizes"), "{sizes}");
    assert_eq!(titles.line, 3);
    assert!(
        titles.message.contains("1 children but 3 titles"),
        "{titles}"
    );
}

#[test]
fn a_size_is_a_whole_number_of_at_least_one() {
    for bad in ["0", "-1", "4294967296"] {
        let found = error(&root(&format!(
            "kind = \"split\"\naxis = \"row\"\nsizes = [{bad}]\nchildren = [{}]",
            widget("alpha")
        )));

        assert!(
            found.message.contains("a size is a whole number"),
            "{bad}: {found}"
        );
    }
}

#[test]
fn an_error_deep_in_the_tree_is_found_at_its_own_line() {
    let found = error(&root(&format!(
        "kind = \"split\"\naxis = \"row\"\nsizes = [1, 1]\nchildren = [\n  {},\n  {{ kind = \"tabs\", titles = [\"x\"], children = [\n    {{ kind = \"widget\", widget = \"nope\" }},\n  ] }},\n]",
        widget("alpha")
    )));

    assert_eq!(found.line, 8);
    assert!(found.message.contains("`nope`"), "{found}");
}

/// A layout `depth` containers deep, each wrapping the one inside it with `wrap`.
fn nested(depth: usize, wrap: impl Fn(&str) -> String) -> String {
    let mut text = widget("alpha");
    for _ in 1..depth {
        text = wrap(&text);
    }
    root(&format!(
        "kind = \"split\"\naxis = \"row\"\nsizes = [1]\nchildren = [{text}]"
    ))
}

#[test]
fn a_tree_nested_past_the_limit_is_refused_and_one_at_the_limit_is_not() {
    let split = |inner: &str| {
        format!("{{ kind = \"split\", axis = \"row\", sizes = [1], children = [{inner}] }}")
    };

    assert!(Layout::parse(&nested(MAX_DEPTH - 1, split), &IDS).is_ok());
    let found = error(&nested(MAX_DEPTH + 1, split));
    assert!(found.message.contains("nested more than"), "{found}");
}

#[test]
fn tabs_count_toward_the_nesting_limit_too() {
    let tabs =
        |inner: &str| format!("{{ kind = \"tabs\", titles = [\"t\"], children = [{inner}] }}");

    assert!(Layout::parse(&nested(MAX_DEPTH - 1, tabs), &IDS).is_ok());
    let found = error(&nested(MAX_DEPTH + 1, tabs));
    assert!(found.message.contains("nested more than"), "{found}");
}

#[test]
fn an_error_prints_as_its_place_and_what_to_do() {
    let found = error(&root("kind = \"grid\""));

    assert!(found.to_string().starts_with("2:8: "), "{found}");
}

// ---- generated layouts ----

/// A layout as the generator builds it, before it is printed as text.
#[derive(Debug, Clone)]
enum Model {
    Widget(usize, bool),
    Split(bool, Vec<(u32, Self)>),
    Tabs(Vec<(String, Self)>),
}

fn model() -> impl Strategy<Value = Model> {
    let leaf = (0..IDS.len(), any::<bool>()).prop_map(|(id, settings)| Model::Widget(id, settings));
    leaf.prop_recursive(4, 24, 4, |inner| {
        prop_oneof![
            (
                any::<bool>(),
                prop::collection::vec((1u32..9, inner.clone()), 1..4)
            )
                .prop_map(|(row, panes)| Model::Split(row, panes)),
            prop::collection::vec(("[a-z ]{0,6}", inner), 1..4).prop_map(Model::Tabs),
        ]
    })
}

fn print(model: &Model, out: &mut String) {
    match model {
        Model::Widget(id, settings) => {
            write!(out, "{{ kind = \"widget\", widget = \"{}\"", IDS[*id])
                .expect("a string takes text");
            if *settings {
                out.push_str(", settings = { n = 1, list = [\"x\"] }");
            }
            out.push_str(" }");
        }
        Model::Split(row, panes) => {
            let axis = if *row { "row" } else { "column" };
            let sizes: Vec<String> = panes.iter().map(|(size, _)| size.to_string()).collect();
            writeln!(
                out,
                "{{ kind = \"split\", axis = \"{axis}\", sizes = [{}], children = [",
                sizes.join(", ")
            )
            .expect("a string takes text");
            for (_, child) in panes {
                print(child, out);
                out.push_str(",\n");
            }
            out.push_str("] }");
        }
        Model::Tabs(pages) => {
            let titles: Vec<String> = pages
                .iter()
                .map(|(title, _)| format!("{title:?}"))
                .collect();
            writeln!(
                out,
                "{{ kind = \"tabs\", titles = [{}], children = [",
                titles.join(", ")
            )
            .expect("a string takes text");
            for (_, child) in pages {
                print(child, out);
                out.push_str(",\n");
            }
            out.push_str("] }");
        }
    }
}

fn text_of(model: &Model) -> String {
    let mut inline = String::new();
    print(model, &mut inline);
    format!("[root]\nkind = \"split\"\naxis = \"row\"\nsizes = [1]\nchildren = [\n{inline}\n]\n")
}

fn matches(model: &Model, node: &Node) -> bool {
    match (model, node) {
        (Model::Widget(id, settings), Node::Widget(widget)) => {
            widget.id == IDS[*id] && widget.settings.table.is_empty() != *settings
        }
        (Model::Split(row, panes), Node::Split(split)) => {
            (split.axis == Axis::Row) == *row
                && split.panes.len() == panes.len()
                && panes.iter().zip(&split.panes).all(|((size, child), pane)| {
                    pane.weight.get() == *size && matches(child, &pane.node)
                })
        }
        (Model::Tabs(pages), Node::Tabs(tabs)) => {
            tabs.pages.len() == pages.len()
                && pages.iter().zip(&tabs.pages).all(|((title, child), page)| {
                    page.title == *title && matches(child, &page.node)
                })
        }
        _ => false,
    }
}

proptest! {
    #[test]
    fn a_well_formed_layout_reads_back_as_the_tree_it_was_printed_from(model in model()) {
        let source = text_of(&model);

        let layout = Layout::parse(&source, &IDS).unwrap_or_else(|error| panic!("{source}\n{error}"));

        let Node::Split(outer) = &layout.root else { panic!("the root is a split") };
        prop_assert!(matches(&model, &outer.panes[0].node), "{}", source);
    }

    #[test]
    fn breaking_one_rule_gives_that_rules_error_at_its_line(
        model in model(),
        rule in 0usize..4,
    ) {
        let source = text_of(&model);
        let (broken, expected) = match rule {
            0 => (source.replacen("kind = \"widget\"", "kind = \"gadget\"", 1), "unknown node kind"),
            1 => (source.replacen(", widget = \"", ", color = 1, widget = \"", 1), "color"),
            2 => (source.replacen("widget = \"alpha\"", "widget = \"zeta\"", 1)
                      .replacen("widget = \"beta\"", "widget = \"zeta\"", 1)
                      .replacen("widget = \"gamma\"", "widget = \"zeta\"", 1), "unknown widget"),
            _ => (source.replacen("sizes = [1]", "sizes = [1, 1]", 1), "one size per child"),
        };
        prop_assume!(broken != source);

        let found = Layout::parse(&broken, &IDS).expect_err("a broken layout does not parse");

        prop_assert!(found.message.contains(expected), "{}\n{}", broken, found);
        let line = broken.lines().nth(found.line - 1).expect("the line is in the text");
        prop_assert!(line.chars().count() + 1 >= found.column, "{}\n{}", broken, found);
    }

    #[test]
    fn arbitrary_text_never_panics_and_an_error_lies_inside_it(text in "\\PC{0,200}") {
        if let Err(found) = Layout::parse(&text, &IDS) {
            prop_assert!(found.span.start <= text.len());
            prop_assert!(text.is_char_boundary(found.span.start.min(text.len())));
            prop_assert!(found.line >= 1 && found.column >= 1);
        }
    }

    #[test]
    fn text_made_of_a_layouts_own_pieces_never_panics(
        pieces in prop::collection::vec(
            prop::sample::select(vec![
                "[root]", "[window]", "kind", "=", "\"split\"", "\"tabs\"", "\"widget\"", "axis",
                "sizes", "titles", "children", "widget", "settings", "[", "]", "{", "}", ",", "\n",
                "1", "\"alpha\"", "\"row\"",
            ]),
            0..60,
        )
    ) {
        let text = pieces.join(" ");

        let _ = Layout::parse(&text, &IDS);
    }
}

#[test]
fn a_layout_is_called_what_it_says_and_my_layout_when_it_says_nothing() {
    let named = |source: &str| {
        Layout::parse(source, &["cover"]).map(|layout| layout.name.as_str().to_owned())
    };
    let root = "[root]\nkind = \"widget\"\nwidget = \"cover\"\n";

    assert_eq!(named(root), Ok("My layout".to_owned()));
    assert_eq!(
        named(&format!("name = \"Mine\"\n{root}")),
        Ok("Mine".to_owned())
    );
    let error = named(&format!("# a\nname = \"a/b\"\n{root}")).expect_err("not a file name");
    assert_eq!((error.line, error.column), (2, 8));
}
