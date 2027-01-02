//! The walk of a window or a dialog by Tab, which says whether the keyboard reaches all of it and
//! whether all of it is named. Each window and dialog runs it in its own tests.

use std::collections::{BTreeMap, HashSet};

use gpui_kit::VisualTestContext;
use serde_json::Value;

use super::{redraw, tree};

/// What Tab is to stop at. What else takes a click or an arrow is part of a composite that has
/// one stop, as the items of a list are, or of a control listed here, as a number box's step
/// buttons are.
const CONTROLS: [&str; 10] = [
    "Button",
    "CheckBox",
    "ComboBox",
    "Link",
    "MultilineTextInput",
    "Slider",
    "SpinButton",
    "Splitter",
    "Switch",
    "TextInput",
];

/// A node of the tree.
struct Node<'a> {
    aria: &'a Value,
    parent: Option<&'a str>,
}

impl Node<'_> {
    fn role(&self) -> &str {
        self.aria["role"].as_str().unwrap_or_default()
    }

    /// What a screen reader calls it: its label, or for text, its value.
    fn name(&self) -> &str {
        let named = self.aria["label"].as_str().or_else(|| {
            matches!(self.role(), "Label")
                .then(|| self.aria["value"].as_str())
                .flatten()
        });
        named.unwrap_or_default()
    }

    /// Whether it does something, which a control that is disabled does not.
    fn enabled(&self) -> bool {
        self.aria["on_action"]
            .as_array()
            .is_some_and(|actions| !actions.is_empty())
    }
}

fn nodes(tree: &Value) -> BTreeMap<&str, Node<'_>> {
    let listed = tree["nodes"].as_object().expect("nodes");
    let parents: BTreeMap<&str, &str> = listed
        .iter()
        .flat_map(|(parent, node)| {
            let children = node["children"].as_array().into_iter().flatten();
            children.filter_map(move |child| Some((child.as_str()?, parent.as_str())))
        })
        .collect();
    listed
        .iter()
        .map(|(id, node)| {
            let node = Node {
                aria: &node["aria"],
                parent: parents.get(id.as_str()).copied(),
            };
            (id.as_str(), node)
        })
        .collect()
}

/// `id` and everything above it.
fn line<'a>(nodes: &BTreeMap<&'a str, Node<'a>>, id: &'a str) -> Vec<&'a str> {
    std::iter::successors(Some(id), |id| nodes[id].parent).collect()
}

/// The node a screen reader is told has the focus, by the id that stays with it from one frame
/// to the next.
fn focused(tree: &Value) -> (String, &Value) {
    let id = tree["active_descendant_focus"]
        .as_str()
        .or_else(|| tree["gpui_focus"].as_str())
        .expect("something has the focus");
    let node = &tree["nodes"][id];
    let lasting = node["accesskit_id"].as_str().unwrap_or(id);
    (lasting.to_owned(), &node["aria"])
}

/// Presses Tab until the focus is on the `role` called `name`.
pub(crate) fn tab_to(cx: &mut VisualTestContext, role: &str, name: &str) {
    let mut seen = Vec::new();
    for _ in 0..80 {
        cx.simulate_keystrokes("tab");
        redraw(cx);
        let tree = tree(cx);
        let (_, aria) = focused(&tree);
        if aria["role"] == role && aria["label"] == name {
            return;
        }
        seen.push(format!("{} {}", aria["role"], aria["label"]));
    }
    panic!("Tab never reaches {role} {name:?}: {seen:#?}");
}

/// Walks the window, or the dialog open in it, with Tab until the focus is back where the first
/// press put it, and returns the role and name of each stop. Panics unless:
///
/// - Tab comes back round, and stopped at every control that can be used,
/// - every stop, and everything shown, has a role and a name,
/// - no two controls side by side have the same name.
pub(crate) fn walk(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    walk_allowing(cx, &[])
}

/// [`walk`], for a window in which the component library draws a container of one of the roles
/// `unnamed` and gives no way to name it. One that holds items needs no name; each item does.
pub(crate) fn walk_allowing(cx: &mut VisualTestContext, unnamed: &[&str]) -> Vec<(String, String)> {
    let (stops, reached, tree) = round(cx);
    check(&tree, &reached, &stops, unnamed);
    stops
}

/// Presses Tab until the focus is back where the first press put it, and gives the role and name
/// of everything it stopped at on the way.
pub(crate) fn tab_round(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    round(cx).0
}

/// [`tab_round`], with the id of each stop and the tree once the focus is back.
fn round(cx: &mut VisualTestContext) -> (Vec<(String, String)>, Vec<String>, Value) {
    let mut stops: Vec<(String, String)> = Vec::new();
    let mut reached: Vec<String> = Vec::new();
    for _ in 0..80 {
        cx.simulate_keystrokes("tab");
        redraw(cx);
        let tree = tree(cx);
        let (id, aria) = focused(&tree);
        if reached.first() == Some(&id) {
            return (stops, reached, tree);
        }
        let fact = |name: &str| aria[name].as_str().unwrap_or_default().to_owned();
        reached.push(id);
        stops.push((fact("role"), fact("label")));
    }
    panic!("Tab never comes back round: {stops:#?}");
}

fn check(tree: &Value, reached: &[String], stops: &[(String, String)], unnamed: &[&str]) {
    for (role, name) in stops {
        assert!(
            !role.is_empty() && !name.is_empty(),
            "Tab stops at something with no role or no name: {stops:#?}"
        );
    }
    let nodes = nodes(tree);
    let listed = &tree["nodes"];
    // A dialog keeps Tab inside, so only what is in the one with the focus is to be reached.
    let (focus, _) = focused(tree);
    let is_dialog = |id: &&str| matches!(nodes[id].role(), "Dialog" | "AlertDialog");
    let dialog = nodes
        .keys()
        .copied()
        .find(|id| listed[*id]["accesskit_id"].as_str() == Some(&focus))
        .and_then(|id| line(&nodes, id).into_iter().find(is_dialog));
    let shown: Vec<&str> = nodes
        .keys()
        .copied()
        .filter(|id| dialog.is_none_or(|dialog| line(&nodes, id).contains(&dialog)))
        // The text inside a box, which the box holds.
        .filter(|id| nodes[id].role() != "TextRun")
        .collect();

    let stopped: HashSet<&str> = reached.iter().map(String::as_str).collect();
    // A stop counts for what holds it, as the box of a number does.
    let covered: HashSet<&str> = nodes
        .keys()
        .copied()
        .filter(|id| {
            listed[*id]["accesskit_id"]
                .as_str()
                .is_some_and(|lasting| stopped.contains(lasting))
        })
        .flat_map(|id| line(&nodes, id))
        .collect();

    let outside = reached.iter().filter(|&stop| {
        !shown
            .iter()
            .any(|id| listed[*id]["accesskit_id"].as_str() == Some(stop))
    });
    assert!(
        outside.count() == 0,
        "Tab leaves the dialog; it stops at {stops:#?}"
    );

    let mut beside: BTreeMap<(Option<&str>, &str, &str), usize> = BTreeMap::new();
    for id in shown {
        let node = &nodes[id];
        assert!(!node.role().is_empty(), "no role: {}", node.aria);
        let holds_items = unnamed.contains(&node.role()) && listed[id].get("children").is_some();
        assert!(
            holds_items || !node.name().is_empty(),
            "no name: {}",
            node.aria
        );
        if !CONTROLS.contains(&node.role()) {
            continue;
        }
        *beside
            .entry((node.parent, node.role(), node.name()))
            .or_default() += 1;
        let part_of_a_control = line(&nodes, id)
            .iter()
            .skip(1)
            .any(|above| CONTROLS.contains(&nodes[above].role()));
        assert!(
            part_of_a_control || !node.enabled() || covered.contains(id),
            "Tab never reaches {}; it stops at {stops:#?}",
            node.aria
        );
    }
    for ((_, role, name), count) in beside {
        assert!(count == 1, "{count} of {role} {name:?} side by side");
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::button::Button;
    use gpui_kit::{
        AppContext as _, Context, FocusHandle, IntoElement, ParentElement as _, Render,
        TestAppContext, VisualTestContext, Window, WindowOptions, div,
    };

    use super::walk;
    use crate::testing::{Rooted, bind_default_keys, opened, redraw};
    use crate::tokens;

    #[derive(Clone, Copy)]
    enum Flaw {
        None,
        NoName,
        Trap,
        Alike,
    }

    struct Flawed {
        flaw: Flaw,
        trap: FocusHandle,
    }

    impl Render for Flawed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let button = |id: &'static str, label: &'static str| {
                let button = Button::new(id).on_click(|_, _, _| {});
                if label.is_empty() {
                    button
                } else {
                    button.label(label)
                }
            };
            let second = match self.flaw {
                Flaw::NoName => "",
                Flaw::Alike => "One",
                Flaw::None | Flaw::Trap => "Two",
            };
            let trapped = matches!(self.flaw, Flaw::Trap);
            let first = div().child(button("one", "One"));
            div()
                .child(if trapped {
                    // Only what is in here is reached once the focus is in it.
                    gpui_kit::component::FocusTrapElement::focus_trap(first, "trap", &self.trap)
                        .into_any_element()
                } else {
                    first.into_any_element()
                })
                .child(button("two", second))
        }
    }

    fn flawed(app: &TestAppContext, flaw: Flaw) -> &mut VisualTestContext {
        app.update(|cx| {
            gpui_kit::init(cx);
            tokens::install(cx);
        });
        bind_default_keys(app);
        let window = opened(app, WindowOptions::default(), move |window, cx| {
            window.set_window_title("flawed");
            let trap = cx.focus_handle();
            let view = cx.new(|_| Flawed { flaw, trap });
            cx.new(|cx| Rooted::new(view.into(), window, cx))
        });
        let cx = VisualTestContext::from_window(window, app).into_mut();
        redraw(cx);
        cx
    }

    #[gpui_kit::test]
    fn the_walk_stops_at_each_button(app: &TestAppContext) {
        let stops = walk(flawed(app, Flaw::None));

        let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["One", "Two"]);
    }

    #[gpui_kit::test]
    #[should_panic(expected = "no role or no name")]
    fn the_walk_fails_for_a_control_with_no_name(app: &TestAppContext) {
        walk(flawed(app, Flaw::NoName));
    }

    #[gpui_kit::test]
    #[should_panic(expected = "Tab never reaches")]
    fn the_walk_fails_for_a_tab_trap(app: &TestAppContext) {
        walk(flawed(app, Flaw::Trap));
    }

    #[gpui_kit::test]
    #[should_panic(expected = "2 of Button \"One\" side by side")]
    fn the_walk_fails_for_two_controls_alike(app: &TestAppContext) {
        walk(flawed(app, Flaw::Alike));
    }
}
