//! What the window says of a save that failed. The answers to saves can be taken in another
//! order than the saves were asked for, so each is judged by which save it answers.

use gpui_kit::SharedString;

/// A save, numbered in the order the saves were asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Save(u64);

#[derive(Debug, Default)]
pub(super) struct Notice {
    asked: Save,
    /// The latest save that succeeded.
    succeeded: Save,
    /// The latest save that failed, and what to say of it.
    failed: Option<(Save, SharedString)>,
}

impl Notice {
    /// The number of the save about to be asked for.
    pub(super) fn ask(&mut self) -> Save {
        self.asked.0 += 1;
        self.asked
    }

    pub(super) fn succeeded(&mut self, save: Save) {
        self.succeeded = self.succeeded.max(save);
    }

    pub(super) fn failed(&mut self, save: Save, why: SharedString) {
        if self.failed.as_ref().is_none_or(|(held, _)| *held < save) {
            self.failed = Some((save, why));
        }
    }

    /// Why the latest save that failed did, until a save asked for after it succeeds.
    pub(super) fn said(&self) -> Option<&SharedString> {
        self.failed
            .as_ref()
            .filter(|(save, _)| *save > self.succeeded)
            .map(|(_, why)| why)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Notice;

    /// Whether each save succeeds, and the order their answers are taken in.
    fn answers() -> impl Strategy<Value = (Vec<bool>, Vec<usize>)> {
        proptest::collection::vec(any::<bool>(), 0..8).prop_flat_map(|succeeds| {
            let order: Vec<usize> = (0..succeeds.len()).collect();
            (Just(succeeds), Just(order).prop_shuffle())
        })
    }

    proptest! {
        #[test]
        fn says_the_latest_failure_after_the_latest_success_in_any_order(
            (succeeds, order) in answers()
        ) {
            let mut notice = Notice::default();
            let saves: Vec<_> = succeeds.iter().map(|_| notice.ask()).collect();

            for at in order {
                if succeeds[at] {
                    notice.succeeded(saves[at]);
                } else {
                    notice.failed(saves[at], at.to_string().into());
                }
            }

            let expected = succeeds
                .iter()
                .rposition(|succeeded| !succeeded)
                .filter(|failed| !succeeds[*failed..].contains(&true))
                .map(|failed| failed.to_string());
            prop_assert_eq!(notice.said().map(ToString::to_string), expected);
        }
    }
}
