//! The order entries play in.

/// The order entries play in when nothing is queued.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PlaybackOrder {
    /// Each entry once, in order, then stop.
    #[default]
    Default,
    /// The same entry again, until the user skips.
    RepeatTrack,
    /// Each entry in order, from the first again after the last.
    RepeatPlaylist,
    /// Every entry once per pass, in a random order, then a new pass.
    Shuffle,
}

impl PlaybackOrder {
    /// A name that stays the same between versions, for storing the order.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::RepeatTrack => "repeat-track",
            Self::RepeatPlaylist => "repeat-playlist",
            Self::Shuffle => "shuffle",
        }
    }

    /// The order [`name`](Self::name) gave, or `None` for a name this version does not know.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Default,
            Self::RepeatTrack,
            Self::RepeatPlaylist,
            Self::Shuffle,
        ]
        .into_iter()
        .find(|order| order.name() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_is_found_again_by_its_name() {
        for order in [
            PlaybackOrder::Default,
            PlaybackOrder::RepeatTrack,
            PlaybackOrder::RepeatPlaylist,
            PlaybackOrder::Shuffle,
        ] {
            assert_eq!(PlaybackOrder::from_name(order.name()), Some(order));
        }
    }

    #[test]
    fn a_name_nobody_gave_is_not_an_order() {
        assert_eq!(PlaybackOrder::from_name("backwards"), None);
        assert_eq!(PlaybackOrder::from_name(""), None);
    }
}
