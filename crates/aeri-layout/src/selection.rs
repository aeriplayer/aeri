//! Which entries of a playlist view are selected, and what moving them somewhere means.

use std::collections::BTreeSet;

/// Where a drag of the selection lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drop {
    /// The selection would stay where it is, so nothing is sent.
    Nothing,
    /// Just before the entry at this position.
    Before(usize),
    /// After the last entry.
    End,
}

/// The selected entries, by position in the playlist. A selection belongs to a view and is not
/// stored.
///
/// The anchor is where a shift-click or shift-arrow range starts, and the focus is the current
/// entry, where the keyboard goes on from. There is a focus only once an entry has been picked,
/// and it stays when the entry is taken out of the selection again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    anchor: usize,
    focus: Option<usize>,
    picked: BTreeSet<usize>,
}

impl Selection {
    /// Whether the entry at `position` is selected.
    #[must_use]
    pub fn contains(&self, position: usize) -> bool {
        self.picked.contains(&position)
    }

    /// Whether nothing is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    /// How many entries are selected.
    #[must_use]
    pub fn len(&self) -> usize {
        self.picked.len()
    }

    /// The selected positions, lowest first.
    pub fn positions(&self) -> impl Iterator<Item = usize> + '_ {
        self.picked.iter().copied()
    }

    /// The position the keyboard goes on from, once an entry has been picked.
    #[must_use]
    pub const fn focus(&self) -> Option<usize> {
        self.focus
    }

    /// The current entry among `len`: the focus, and the first entry before there is one. `None`
    /// when there are no entries.
    #[must_use]
    pub fn current(&self, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        Some(self.focus.unwrap_or(0).min(last))
    }

    /// Selects the entry at `position` alone.
    pub fn click(&mut self, position: usize) {
        self.picked.clear();
        self.picked.insert(position);
        self.anchor = position;
        self.focus = Some(position);
    }

    /// Adds the entry at `position`, or takes it out when it is selected.
    pub fn toggle(&mut self, position: usize) {
        if !self.picked.remove(&position) {
            self.picked.insert(position);
        }
        self.anchor = position;
        self.focus = Some(position);
    }

    /// Selects everything from the anchor to `position`; with nothing selected, `position`
    /// alone.
    pub fn extend(&mut self, position: usize) {
        if self.picked.is_empty() {
            self.click(position);
            return;
        }
        let (low, high) = (self.anchor.min(position), self.anchor.max(position));
        self.picked = (low..=high).collect();
        self.focus = Some(position);
    }

    /// Selects all of `len` entries.
    pub fn all(&mut self, len: usize) {
        self.picked = (0..len).collect();
        self.anchor = 0;
        self.focus = len.checked_sub(1);
    }

    /// Selects nothing and forgets the focus: for when other entries are shown.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Moves from the [current](Self::current) entry by `delta` among `len`, stopping at the
    /// ends, and selects where that lands alone, or when `extend` is set everything from the
    /// anchor to it; with nothing selected, the anchor is the entry it moved from. Returns the
    /// new focus, or `None` when there are no entries.
    pub fn step(&mut self, delta: isize, extend: bool, len: usize) -> Option<usize> {
        let from = self.current(len)?;
        let to = from.saturating_add_signed(delta).min(len - 1);
        if extend {
            if self.picked.is_empty() {
                self.click(from);
            }
            self.extend(to);
        } else {
            self.click(to);
        }
        Some(to)
    }

    /// Moves the focus from the [current](Self::current) entry by `delta` among `len`, stopping
    /// at the ends, and leaves what is selected, and where a range starts, as they are. Returns
    /// the new focus, or `None` when there are no entries.
    pub fn move_focus(&mut self, delta: isize, len: usize) -> Option<usize> {
        let to = self.current(len)?.saturating_add_signed(delta).min(len - 1);
        self.focus = Some(to);
        Some(to)
    }

    /// Keeps the selected entries that `map` still places, at the positions it gives them: for
    /// when the playlist has changed under the view.
    pub fn remap(&mut self, map: impl Fn(usize) -> Option<usize>) {
        let picked: BTreeSet<usize> = self.picked.iter().filter_map(|at| map(*at)).collect();
        self.anchor = map(self.anchor)
            .or_else(|| picked.first().copied())
            .unwrap_or_default();
        // A focus whose entry is gone, with nothing selected to go to, stays where it was.
        self.focus = self.focus.map(|focus| {
            map(focus)
                .or_else(|| picked.last().copied())
                .unwrap_or(focus)
        });
        self.picked = picked;
    }

    /// What dropping the selection just before the entry at `at` among `len` does; `at` equal
    /// to `len` is the end. A drop that leaves the order as it is is [`Drop::Nothing`].
    #[must_use]
    pub fn drop_before(&self, at: usize, len: usize) -> Drop {
        let (Some(low), Some(high)) = (self.picked.first(), self.picked.last()) else {
            return Drop::Nothing;
        };
        let together = high - low + 1 == self.picked.len();
        if together && (*low..=*high + 1).contains(&at) {
            Drop::Nothing
        } else if at < len {
            Drop::Before(at)
        } else {
            Drop::End
        }
    }

    /// The drop that moves the selection up by one: before the entry above its first. Separate
    /// entries gather there, as when they are dragged.
    #[must_use]
    pub fn drop_up(&self) -> Drop {
        let Some(&first) = self.picked.first() else {
            return Drop::Nothing;
        };
        // No entry is past this one, so the drop is never read as the end.
        self.drop_before(first.saturating_sub(1), usize::MAX)
    }

    /// The drop that moves the selection down by one among `len`: after the entry below its
    /// last. Separate entries gather there, as when they are dragged.
    #[must_use]
    pub fn drop_down(&self, len: usize) -> Drop {
        let Some(&last) = self.picked.last() else {
            return Drop::Nothing;
        };
        self.drop_before((last + 2).min(len), len)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn selecting(positions: &[usize]) -> Selection {
        let mut selection = Selection::default();
        for position in positions {
            selection.toggle(*position);
        }
        selection
    }

    fn selected(selection: &Selection) -> Vec<usize> {
        selection.positions().collect()
    }

    #[test]
    fn nothing_is_selected_at_first() {
        let selection = Selection::default();

        assert!(selection.is_empty());
        assert_eq!(selection.focus(), None);
        assert_eq!(selection.len(), 0);
    }

    #[test]
    fn something_selected_is_not_empty_and_has_a_length() {
        let selection = selecting(&[1, 4]);

        assert!(!selection.is_empty());
        assert_eq!(selection.len(), 2);
    }

    #[test]
    fn the_current_entry_is_the_first_before_one_is_picked() {
        let selection = Selection::default();

        assert_eq!(selection.current(3), Some(0));
        assert_eq!(selection.current(0), None);
    }

    #[test]
    fn the_current_entry_stays_when_it_is_taken_out_of_the_selection() {
        let mut selection = selecting(&[2]);

        selection.toggle(2);

        assert!(selection.is_empty());
        assert_eq!(selection.current(5), Some(2));
        assert_eq!(selection.current(2), Some(1), "no further than the last");
        assert_eq!(selection.step(1, false, 5), Some(3));
    }

    #[test]
    fn remapping_moves_the_current_entry_when_nothing_is_selected() {
        let mut selection = selecting(&[3]);
        selection.toggle(3);

        selection.remap(|at| at.checked_sub(1));
        assert_eq!(selection.focus(), Some(2));

        selection.remap(|_| None);
        assert_eq!(selection.focus(), Some(2), "gone, so the place is kept");
    }

    #[test]
    fn clearing_forgets_the_current_entry() {
        let mut selection = selecting(&[2]);

        selection.clear();

        assert_eq!(selection.focus(), None);
    }

    #[test]
    fn a_step_of_nothing_with_nothing_selected_goes_to_the_first_entry() {
        assert_eq!(Selection::default().step(0, false, 4), Some(0));
    }

    #[test]
    fn a_click_selects_that_entry_alone() {
        let mut selection = selecting(&[1, 2]);

        selection.click(5);

        assert_eq!(selected(&selection), [5]);
        assert_eq!(selection.focus(), Some(5));
        assert!(selection.contains(5));
        assert!(!selection.contains(1));
    }

    #[test]
    fn a_toggle_adds_an_entry_and_a_second_takes_it_out() {
        let mut selection = selecting(&[1]);

        selection.toggle(4);
        assert_eq!(selected(&selection), [1, 4]);

        selection.toggle(4);
        assert_eq!(selected(&selection), [1]);
    }

    #[test]
    fn extending_selects_from_the_anchor_in_either_direction() {
        let mut selection = Selection::default();
        selection.click(3);

        selection.extend(6);
        assert_eq!(selected(&selection), [3, 4, 5, 6]);

        selection.extend(1);
        assert_eq!(selected(&selection), [1, 2, 3]);
        assert_eq!(selection.focus(), Some(1));
    }

    #[test]
    fn extending_with_nothing_selected_selects_that_entry() {
        let mut selection = Selection::default();

        selection.extend(2);

        assert_eq!(selected(&selection), [2]);
    }

    #[test]
    fn all_selects_every_entry_and_none_when_there_are_none() {
        let mut selection = Selection::default();

        selection.all(3);
        assert_eq!(selected(&selection), [0, 1, 2]);
        assert_eq!(selection.focus(), Some(2));

        selection.all(0);
        assert!(selection.is_empty());
    }

    #[test]
    fn clearing_selects_nothing() {
        let mut selection = selecting(&[1, 2]);

        selection.clear();

        assert!(selection.is_empty());
    }

    #[test]
    fn an_arrow_moves_the_selection_one_entry_and_stops_at_the_ends() {
        let mut selection = Selection::default();
        selection.click(1);

        assert_eq!(selection.step(1, false, 3), Some(2));
        assert_eq!(selection.step(1, false, 3), Some(2));
        assert_eq!(selected(&selection), [2]);
        assert_eq!(selection.step(-5, false, 3), Some(0));
        assert_eq!(selected(&selection), [0]);
    }

    #[test]
    fn an_arrow_before_an_entry_is_picked_starts_from_the_first() {
        let mut down = Selection::default();
        let mut up = Selection::default();

        assert_eq!(down.step(1, false, 4), Some(1));
        assert_eq!(up.step(-1, false, 4), Some(0));
        assert_eq!(selected(&up), [0]);
    }

    #[test]
    fn a_shift_arrow_with_nothing_selected_selects_from_the_current_entry() {
        let mut selection = selecting(&[2]);
        selection.toggle(2);

        selection.step(1, true, 5);

        assert_eq!(selected(&selection), [2, 3]);
    }

    #[test]
    fn a_shift_arrow_grows_the_selection_from_the_anchor() {
        let mut selection = Selection::default();
        selection.click(2);

        selection.step(1, true, 9);
        selection.step(1, true, 9);
        assert_eq!(selected(&selection), [2, 3, 4]);

        selection.step(-1, true, 9);
        assert_eq!(selected(&selection), [2, 3]);
    }

    #[test]
    fn an_arrow_with_no_entries_does_nothing() {
        let mut selection = Selection::default();

        assert_eq!(selection.step(1, false, 0), None);
        assert!(selection.is_empty());
    }

    #[test]
    fn remapping_keeps_what_is_still_there_where_it_now_is() {
        let mut selection = selecting(&[1, 3, 5]);
        selection.click(1);
        selection.toggle(3);
        selection.toggle(5);

        selection.remap(|at| (at != 3).then_some(at - 1));

        assert_eq!(selected(&selection), [0, 4]);
        assert_eq!(selection.focus(), Some(4));
    }

    #[test]
    fn remapping_when_the_anchor_and_focus_are_gone_falls_back_to_the_ends_of_what_is_left() {
        let mut selection = Selection::default();
        selection.click(2);
        selection.extend(8);

        selection.remap(|at| (at != 2 && at != 8).then_some(at));

        assert_eq!(selected(&selection), [3, 4, 5, 6, 7]);
        assert_eq!(selection.focus(), Some(7));
        selection.extend(1);
        assert_eq!(
            selected(&selection),
            [1, 2, 3],
            "the anchor is now the first left"
        );
    }

    #[test]
    fn remapping_everything_away_leaves_nothing() {
        let mut selection = selecting(&[1]);

        selection.remap(|_| None);

        assert!(selection.is_empty());
    }

    #[test]
    fn moving_the_current_entry_of_no_entries_does_nothing() {
        let mut selection = Selection::default();

        assert_eq!(selection.move_focus(1, 0), None);
        assert_eq!(selection.focus(), None);
    }

    #[test]
    fn a_shift_arrow_after_moving_the_current_entry_extends_from_where_it_was_picked() {
        let mut selection = Selection::default();
        selection.click(1);
        selection.move_focus(2, 6);

        selection.step(1, true, 6);

        assert_eq!(selected(&selection), [1, 2, 3, 4]);
    }

    #[test]
    fn moving_with_nothing_selected_does_nothing() {
        assert_eq!(Selection::default().drop_up(), Drop::Nothing);
        assert_eq!(Selection::default().drop_down(4), Drop::Nothing);
    }

    #[test]
    fn dropping_with_nothing_selected_does_nothing() {
        assert_eq!(Selection::default().drop_before(1, 4), Drop::Nothing);
    }

    #[test]
    fn dropping_a_block_on_or_beside_itself_does_nothing() {
        let mut selection = Selection::default();
        selection.click(2);
        selection.extend(3);

        for at in 2..=4 {
            assert_eq!(selection.drop_before(at, 6), Drop::Nothing, "{at}");
        }
        assert_eq!(selection.drop_before(1, 6), Drop::Before(1));
        assert_eq!(selection.drop_before(5, 6), Drop::Before(5));
    }

    #[test]
    fn dropping_past_the_last_entry_is_the_end() {
        let selection = selecting(&[1]);

        assert_eq!(selection.drop_before(4, 4), Drop::End);
    }

    #[test]
    fn scattered_entries_move_together_even_onto_one_of_themselves() {
        let selection = selecting(&[1, 3]);

        assert_eq!(selection.drop_before(2, 5), Drop::Before(2));
        assert_eq!(selection.drop_before(1, 5), Drop::Before(1));
    }

    /// The order of `len` positions after the picked ones move to just before `at`, as the
    /// player does it.
    fn moved(picked: &Selection, at: usize, len: usize) -> Vec<usize> {
        let block: Vec<usize> = picked.positions().collect();
        let mut staying: Vec<usize> = (0..len).filter(|p| !picked.contains(*p)).collect();
        let anchor = (at..len).find(|p| !picked.contains(*p));
        let to = anchor
            .and_then(|anchor| staying.iter().position(|p| *p == anchor))
            .unwrap_or(staying.len());
        staying.splice(to..to, block);
        staying
    }

    /// Any selection among any number of entries, with at least one of them selected.
    fn some_selected() -> impl Strategy<Value = (usize, Selection)> {
        (1usize..12).prop_flat_map(|len| {
            proptest::collection::btree_set(0..len, 1..=len.min(5)).prop_map(move |picked| {
                let mut selection = Selection::default();
                for position in picked {
                    selection.toggle(position);
                }
                (len, selection)
            })
        })
    }

    /// The order after the selection is dropped as `drop` says.
    fn after(selection: &Selection, drop: Drop, len: usize) -> Vec<usize> {
        match drop {
            Drop::Nothing => (0..len).collect(),
            Drop::Before(at) => moved(selection, at, len),
            Drop::End => moved(selection, len, len),
        }
    }

    /// Where the selected entries are in `order`.
    fn places(selection: &Selection, order: &[usize]) -> Vec<usize> {
        (0..order.len())
            .filter(|place| selection.contains(order[*place]))
            .collect()
    }

    proptest! {
        #[test]
        fn moving_up_gathers_the_selection_one_above_its_first(
            (len, selection) in some_selected(),
        ) {
            let picked: Vec<usize> = selection.positions().collect();

            let order = after(&selection, selection.drop_up(), len);

            let now = places(&selection, &order);
            let first = picked[0].saturating_sub(1);
            prop_assert_eq!(&now, &(first..first + picked.len()).collect::<Vec<_>>());
            let kept: Vec<usize> = now.iter().map(|place| order[*place]).collect();
            prop_assert_eq!(kept, picked);
        }

        #[test]
        fn moving_down_gathers_the_selection_one_below_its_last(
            (len, selection) in some_selected(),
        ) {
            let picked: Vec<usize> = selection.positions().collect();

            let order = after(&selection, selection.drop_down(len), len);

            let now = places(&selection, &order);
            let last = (picked[picked.len() - 1] + 1).min(len - 1);
            prop_assert_eq!(&now, &(last + 1 - picked.len()..=last).collect::<Vec<_>>());
            let kept: Vec<usize> = now.iter().map(|place| order[*place]).collect();
            prop_assert_eq!(kept, picked);
        }

        #[test]
        fn moving_the_current_entry_selects_nothing_else(
            (len, mut selection) in some_selected(),
            delta in -3isize..4,
        ) {
            let picked: Vec<usize> = selection.positions().collect();
            let from = selection.current(len).expect("there are entries");

            let to = selection.move_focus(delta, len);

            let expected = from.saturating_add_signed(delta).min(len - 1);
            prop_assert_eq!(to, Some(expected));
            prop_assert_eq!(selection.current(len), Some(expected));
            prop_assert_eq!(selection.positions().collect::<Vec<_>>(), picked);
        }

        #[test]
        fn a_drop_does_nothing_exactly_when_the_order_would_not_change(
            len in 1usize..12,
            picks in proptest::collection::vec(0usize..12, 1..6),
            at in 0usize..13,
        ) {
            let picks: Vec<usize> = picks.into_iter().filter(|p| *p < len).collect();
            prop_assume!(!picks.is_empty());
            let mut selection = Selection::default();
            for pick in &picks {
                selection.picked.insert(*pick);
            }
            let at = at.min(len);

            let unchanged = moved(&selection, at, len) == (0..len).collect::<Vec<_>>();

            prop_assert_eq!(selection.drop_before(at, len) == Drop::Nothing, unchanged);
        }
    }
}
