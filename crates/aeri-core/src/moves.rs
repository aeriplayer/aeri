//! Files that have moved, so that a path from before can be followed to the file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where the files that moved are now. A file moved twice is followed in one step, from
/// either of its earlier paths.
#[derive(Debug, Clone, Default)]
pub struct Moves(BTreeMap<PathBuf, PathBuf>);

impl Moves {
    /// Records that the file at `from` is now at `to`.
    pub fn add(&mut self, from: PathBuf, to: PathBuf) {
        if from == to {
            return;
        }
        for earlier in self.0.values_mut() {
            if *earlier == from {
                earlier.clone_from(&to);
            }
        }
        // What is at `to` now is this file, so nothing moves on from there, and a file that
        // moved back has not moved.
        self.0.remove(&to);
        self.0.retain(|old, new| old != new);
        self.0.insert(from, to);
    }

    /// Where the file that was at `from` is now, if it moved.
    #[must_use]
    pub fn get(&self, from: &Path) -> Option<&Path> {
        self.0.get(from).map(PathBuf::as_path)
    }

    /// Forgets the moves from each path that `occupied` says has a file again: that path now
    /// means the new file.
    pub fn forget(&mut self, occupied: impl Fn(&Path) -> bool) {
        self.0.retain(|from, _| !occupied(from));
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
}
