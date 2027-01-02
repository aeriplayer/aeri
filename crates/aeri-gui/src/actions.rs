//! Every command a key can do, each an action with a stable id.
//!
//! The id is what `keys.toml` names. Add an action here and to [`ACTIONS`], and the keymap can
//! bind it.

use aeri_layout::LayoutName;
use gpui_kit::Action;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct TogglePause;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct Next;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct Previous;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SeekForward;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SeekBack;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct VolumeUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct VolumeDown;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct FocusSearch;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct NewPlaylist;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct Activate;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct RemoveSelected;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct MoveSelectedUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct MoveSelectedDown;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct AddToQueue;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct PlayNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SelectAll;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SelectNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SelectPrevious;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct ExtendNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct ExtendPrevious;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct EditTags;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct MoveOrRename;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct ScanReplayGain;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct MoveToTrash;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct OpenSettings;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct AddFolder;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct EditLayout;

/// Shows the layout of this name. The menu's, which makes one for each layout there is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri, no_json)]
pub(crate) struct SwitchLayout(pub(crate) LayoutName);

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct SaveLayoutAs;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct ResetLayout;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri)]
pub(crate) struct Quit;

/// How to make an action.
type Make = fn() -> Box<dyn Action>;

/// Each action by its id, and how to make it.
const ACTIONS: &[(&str, Make)] = &[
    ("toggle-pause", || Box::new(TogglePause)),
    ("next", || Box::new(Next)),
    ("previous", || Box::new(Previous)),
    ("seek-forward", || Box::new(SeekForward)),
    ("seek-back", || Box::new(SeekBack)),
    ("volume-up", || Box::new(VolumeUp)),
    ("volume-down", || Box::new(VolumeDown)),
    ("focus-search", || Box::new(FocusSearch)),
    ("new-playlist", || Box::new(NewPlaylist)),
    ("activate", || Box::new(Activate)),
    ("remove-selected", || Box::new(RemoveSelected)),
    ("move-selected-up", || Box::new(MoveSelectedUp)),
    ("move-selected-down", || Box::new(MoveSelectedDown)),
    ("add-to-queue", || Box::new(AddToQueue)),
    ("play-next", || Box::new(PlayNext)),
    ("select-all", || Box::new(SelectAll)),
    ("select-next", || Box::new(SelectNext)),
    ("select-previous", || Box::new(SelectPrevious)),
    ("extend-next", || Box::new(ExtendNext)),
    ("extend-previous", || Box::new(ExtendPrevious)),
    ("edit-tags", || Box::new(EditTags)),
    ("move-or-rename", || Box::new(MoveOrRename)),
    ("scan-replaygain", || Box::new(ScanReplayGain)),
    ("move-to-trash", || Box::new(MoveToTrash)),
    ("open-settings", || Box::new(OpenSettings)),
    ("add-folder", || Box::new(AddFolder)),
    ("edit-layout", || Box::new(EditLayout)),
    ("quit", || Box::new(Quit)),
];

/// The id of every action.
pub(crate) fn ids() -> Vec<&'static str> {
    ACTIONS.iter().map(|(id, _)| *id).collect()
}

/// The action with this id.
pub(crate) fn named(id: &str) -> Option<Box<dyn Action>> {
    ACTIONS
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, make)| make())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_id_makes_an_action_and_no_id_is_used_twice() {
        let ids = ids();

        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        for id in ids {
            assert!(named(id).is_some(), "{id}");
        }
        assert!(named("fly").is_none());
    }
}
