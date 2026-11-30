//! The visible nodes of a library tree: the roots, and the children of every node that is open.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::Arc;

/// The values of one level, each with how many tracks have it.
pub type Values = Vec<(Arc<str>, usize)>;

/// One row of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// The value at each level down to this node.
    pub path: Vec<Arc<str>>,
    /// How many tracks it holds.
    pub count: usize,
    /// How deep it is, the roots being 0.
    pub depth: usize,
    /// Whether it has a level below it to open.
    pub openable: bool,
    /// Whether it is open.
    pub open: bool,
}

/// The nodes in view, in order: each root, then, when it is open and its children are known,
/// theirs, down `levels` levels. A node that is open but whose children are not yet known shows
/// none.
#[must_use]
pub fn visible<S: BuildHasher, T: BuildHasher>(
    roots: &[(Arc<str>, usize)],
    levels: usize,
    children: &HashMap<Vec<Arc<str>>, Values, S>,
    open: &HashSet<Vec<Arc<str>>, T>,
) -> Vec<Node> {
    let mut nodes = Vec::new();
    let walk = Walk {
        levels,
        children,
        open,
    };
    walk.push(&mut nodes, roots, &[]);
    nodes
}

/// What a walk down the tree reads.
struct Walk<'a, S, T> {
    levels: usize,
    children: &'a HashMap<Vec<Arc<str>>, Values, S>,
    open: &'a HashSet<Vec<Arc<str>>, T>,
}

impl<S: BuildHasher, T: BuildHasher> Walk<'_, S, T> {
    fn push(&self, nodes: &mut Vec<Node>, values: &[(Arc<str>, usize)], parent: &[Arc<str>]) {
        for (value, count) in values {
            let mut path = parent.to_vec();
            path.push(Arc::clone(value));
            let depth = parent.len();
            let openable = depth + 1 < self.levels;
            let is_open = openable && self.open.contains(&path);
            nodes.push(Node {
                path: path.clone(),
                count: *count,
                depth,
                openable,
                open: is_open,
            });
            if is_open && let Some(below) = self.children.get(&path) {
                self.push(nodes, below, &path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(names: &[(&str, usize)]) -> Values {
        names
            .iter()
            .map(|(name, count)| (Arc::from(*name), *count))
            .collect()
    }

    fn path(names: &[&str]) -> Vec<Arc<str>> {
        names.iter().map(|name| Arc::from(*name)).collect()
    }

    fn paths(nodes: &[Node]) -> Vec<Vec<&str>> {
        nodes
            .iter()
            .map(|node| node.path.iter().map(|value| &**value).collect())
            .collect()
    }

    #[test]
    fn closed_roots_are_the_whole_tree() {
        let roots = values(&[("A", 3), ("B", 1)]);

        let nodes = visible(&roots, 2, &HashMap::new(), &HashSet::new());

        assert_eq!(paths(&nodes), [vec!["A"], vec!["B"]]);
        assert!(nodes.iter().all(|node| node.openable && !node.open));
        assert_eq!(nodes[0].count, 3);
    }

    #[test]
    fn an_open_node_shows_its_children_below_it() {
        let roots = values(&[("A", 3), ("B", 1)]);
        let children = HashMap::from([(path(&["A"]), values(&[("x", 2), ("y", 1)]))]);
        let open = HashSet::from([path(&["A"])]);

        let nodes = visible(&roots, 2, &children, &open);

        assert_eq!(
            paths(&nodes),
            [vec!["A"], vec!["A", "x"], vec!["A", "y"], vec!["B"]]
        );
        assert!(nodes[0].open);
        assert_eq!(nodes[1].depth, 1);
    }

    #[test]
    fn the_last_level_cannot_be_opened() {
        let roots = values(&[("A", 1)]);
        let children = HashMap::from([(path(&["A"]), values(&[("x", 1)]))]);
        let open = HashSet::from([path(&["A"])]);

        let one_level = visible(&roots, 1, &children, &open);

        assert_eq!(paths(&one_level), [vec!["A"]]);
        assert!(!one_level[0].openable && !one_level[0].open);
    }

    #[test]
    fn an_open_node_whose_children_are_not_known_shows_none() {
        let roots = values(&[("A", 1)]);
        let open = HashSet::from([path(&["A"])]);

        let nodes = visible(&roots, 2, &HashMap::new(), &open);

        assert_eq!(paths(&nodes), [vec!["A"]]);
        assert!(nodes[0].open);
    }

    #[test]
    fn nodes_open_at_every_depth() {
        let roots = values(&[("A", 1)]);
        let children = HashMap::from([
            (path(&["A"]), values(&[("x", 1)])),
            (path(&["A", "x"]), values(&[("1", 1)])),
        ]);
        let open = HashSet::from([path(&["A"]), path(&["A", "x"])]);

        let nodes = visible(&roots, 3, &children, &open);

        assert_eq!(
            paths(&nodes),
            [vec!["A"], vec!["A", "x"], vec!["A", "x", "1"]]
        );
        assert_eq!(nodes[2].depth, 2);
    }

    #[test]
    fn a_closed_node_hides_children_that_are_known() {
        let roots = values(&[("A", 1)]);
        let children = HashMap::from([(path(&["A"]), values(&[("x", 1)]))]);

        let nodes = visible(&roots, 2, &children, &HashSet::new());

        assert_eq!(paths(&nodes), [vec!["A"]]);
    }
}
