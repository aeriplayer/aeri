//! Files that have moved, so that a path from before can be followed to the file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Where the files that moved are now. A file moved twice is followed in one step, from
/// either of its earlier paths.
#[derive(Debug, Clone, Default)]
pub struct Moves {
    to: BTreeMap<PathBuf, PathBuf>,
    /// The paths that lead to each path in `to`, so that moving a whole folder does not look
    /// through every earlier move for each of its files.
    from: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

impl Moves {
    /// Records that the file at `from` is now at `to`.
    pub fn add(&mut self, from: PathBuf, to: PathBuf) {
        if from == to {
            return;
        }
        let mut earlier = self.from.remove(&from).unwrap_or_default();
        // What is at `to` now is this file, so nothing moves on from there, and a file that
        // moved back has not moved.
        self.remove(&to);
        earlier.remove(&to);
        self.remove(&from);
        earlier.insert(from);
        for path in &earlier {
            self.to.insert(path.clone(), to.clone());
        }
        self.from.entry(to).or_default().extend(earlier);
    }

    fn remove(&mut self, path: &Path) {
        if let Some(now) = self.to.remove(path)
            && let Some(leading) = self.from.get_mut(&now)
        {
            leading.remove(path);
            if leading.is_empty() {
                self.from.remove(&now);
            }
        }
    }

    /// Where the file that was at `from` is now, if it moved.
    #[must_use]
    pub fn get(&self, from: &Path) -> Option<&Path> {
        self.to.get(from).map(PathBuf::as_path)
    }

    /// Forgets the moves from each path that `occupied` says has a file again: that path now
    /// means the new file.
    pub fn forget(&mut self, occupied: impl Fn(&Path) -> bool) {
        let gone: Vec<PathBuf> = self
            .to
            .keys()
            .filter(|path| occupied(path))
            .cloned()
            .collect();
        for path in gone {
            self.remove(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn moves(steps: &[(&str, &str)]) -> Moves {
        let mut moves = Moves::default();
        for (from, to) in steps {
            moves.add(from.into(), to.into());
        }
        moves
    }

    fn to<'a>(moves: &'a Moves, from: &str) -> Option<&'a str> {
        moves.get(Path::new(from)).and_then(Path::to_str)
    }

    #[test]
    fn a_file_moved_twice_is_followed_from_either_earlier_path() {
        let moves = moves(&[("a", "b"), ("b", "c")]);

        assert_eq!(to(&moves, "a"), Some("c"));
        assert_eq!(to(&moves, "b"), Some("c"));
        assert_eq!(to(&moves, "c"), None);
    }

    #[test]
    fn a_file_moved_back_has_not_moved() {
        let moves = moves(&[("a", "b"), ("b", "a")]);

        assert_eq!(to(&moves, "a"), None);
        assert_eq!(to(&moves, "b"), Some("a"));
    }

    #[test]
    fn a_path_with_a_file_again_is_forgotten() {
        let mut moves = moves(&[("a", "b"), ("c", "d")]);

        moves.forget(|path| path == Path::new("a"));

        assert_eq!(to(&moves, "a"), None);
        assert_eq!(to(&moves, "c"), Some("d"));
    }

    proptest! {
        #[test]
        fn a_path_is_always_followed_in_one_step(steps in prop::collection::vec((0..5u8, 0..5u8), 0..20)) {
            let mut moves = Moves::default();
            for (from, to) in steps {
                moves.add(from.to_string().into(), to.to_string().into());
                if from != to {
                    let now = to.to_string();
                    prop_assert_eq!(moves.get(Path::new(&from.to_string())), Some(Path::new(&now)));
                }
            }
            for from in 0..5u8 {
                if let Some(to) = moves.get(Path::new(&from.to_string())) {
                    prop_assert_eq!(moves.get(to), None);
                    let start = PathBuf::from(from.to_string());
                    prop_assert_ne!(to, start.as_path());
                }
            }
        }
    }

    proptest! {
        #[test]
        fn moving_and_forgetting_agree_with_the_rules_applied_to_a_plain_map(
            steps in prop::collection::vec((0..5u8, 0..5u8, any::<bool>()), 0..30),
        ) {
            let mut moves = Moves::default();
            let mut model = BTreeMap::<PathBuf, PathBuf>::new();
            for (from, to, forget) in steps {
                let (from, to) = (PathBuf::from(from.to_string()), PathBuf::from(to.to_string()));
                if forget {
                    moves.forget(|path| path == from);
                    model.remove(&from);
                } else {
                    moves.add(from.clone(), to.clone());
                    if from != to {
                        for earlier in model.values_mut().filter(|now| **now == from) {
                            earlier.clone_from(&to);
                        }
                        model.remove(&to);
                        model.retain(|old, now| old != now);
                        model.insert(from, to);
                    }
                }
                for path in 0..5u8 {
                    let path = PathBuf::from(path.to_string());
                    prop_assert_eq!(moves.get(&path), model.get(&path).map(PathBuf::as_path));
                }
            }
        }
    }
}
