//! The rows of a playlist view: its entries, with a header where a group begins.

/// One row of a playlist view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// The header of a group, standing before the entry at this position.
    Header(usize),
    /// The entry at this position.
    Entry(usize),
}

/// The rows of `len` entries, with a header before the first entry and before each entry whose
/// group key differs from the one before it.
///
/// `key(at, out)` writes the group key of the entry at position `at` into `out`, which is empty
/// when it is called. Two buffers are reused for every entry, so a long playlist allocates
/// once.
pub fn rows(len: usize, mut key: impl FnMut(usize, &mut String)) -> Vec<Row> {
    let mut rows = Vec::with_capacity(len + 1);
    let mut previous = String::new();
    let mut current = String::new();
    for at in 0..len {
        current.clear();
        key(at, &mut current);
        if at == 0 || current != previous {
            rows.push(Row::Header(at));
        }
        rows.push(Row::Entry(at));
        std::mem::swap(&mut previous, &mut current);
    }
    rows
}

/// The rows of `len` entries with no headers.
#[must_use]
pub fn ungrouped(len: usize) -> Vec<Row> {
    (0..len).map(Row::Entry).collect()
}

/// The index in `rows` of the entry at `position`, which `rows` must hold, as a row index counts
/// the headers before it.
#[must_use]
pub fn row_of(rows: &[Row], position: usize) -> usize {
    rows.partition_point(|row| match *row {
        Row::Header(first) => first <= position,
        Row::Entry(at) => at < position,
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn rows_of(keys: &[&str]) -> Vec<Row> {
        rows(keys.len(), |at, out| out.push_str(keys[at]))
    }

    #[test]
    fn a_playlist_with_no_entries_has_no_rows() {
        assert_eq!(rows_of(&[]), []);
    }

    #[test]
    fn the_first_entry_starts_a_group_even_when_its_key_is_empty() {
        assert_eq!(rows_of(&[""]), [Row::Header(0), Row::Entry(0)]);
    }

    #[test]
    fn a_header_stands_where_the_key_changes() {
        assert_eq!(
            rows_of(&["a", "a", "b", "b", "b"]),
            [
                Row::Header(0),
                Row::Entry(0),
                Row::Entry(1),
                Row::Header(2),
                Row::Entry(2),
                Row::Entry(3),
                Row::Entry(4),
            ]
        );
    }

    #[test]
    fn a_key_that_comes_back_starts_a_new_group() {
        assert_eq!(
            rows_of(&["a", "b", "a"]),
            [
                Row::Header(0),
                Row::Entry(0),
                Row::Header(1),
                Row::Entry(1),
                Row::Header(2),
                Row::Entry(2),
            ]
        );
    }

    #[test]
    fn ungrouped_rows_are_the_entries_alone() {
        assert_eq!(ungrouped(2), [Row::Entry(0), Row::Entry(1)]);
    }

    #[test]
    fn a_row_index_counts_the_headers_before_it() {
        let rows = rows_of(&["a", "a", "b"]);

        assert_eq!(row_of(&rows, 0), 1);
        assert_eq!(row_of(&rows, 1), 2);
        assert_eq!(row_of(&rows, 2), 4);
    }

    proptest! {
        #[test]
        fn every_entry_has_exactly_one_row_and_a_header_precedes_each_group(
            keys in proptest::collection::vec(0u8..3, 0..40)
        ) {
            let rows = rows(keys.len(), |at, out| out.push(char::from(b'a' + keys[at])));

            let entries: Vec<usize> = rows
                .iter()
                .filter_map(|row| match row { Row::Entry(at) => Some(*at), Row::Header(_) => None })
                .collect();
            prop_assert_eq!(entries, (0..keys.len()).collect::<Vec<_>>());
            for (index, row) in rows.iter().enumerate() {
                if let Row::Header(first) = row {
                    prop_assert_eq!(rows[index + 1], Row::Entry(*first));
                }
            }
            for at in 0..keys.len() {
                prop_assert_eq!(rows[row_of(&rows, at)], Row::Entry(at));
            }
        }
    }
}
