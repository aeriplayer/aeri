//! The dialog over the doubtful matches: the tracks grouped by the folder they were in and the
//! one their files may be in now. A group or a track can be left out, and a track with no certain
//! file is left out until one is chosen for it.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use aeri_core::Source;
use aeri_player::DoubtfulMatch;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::label::Label;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ListSizingBehavior, ParentElement as _, Pixels, Render, SharedString, Styled as _,
    TestSupportExt as _, Window, div, px, rems, uniform_list,
};

use super::Moved;
use crate::presentation::{moved_title, reconnect_label};
use crate::preview::{one_line, with_tooltip};
use crate::tokens;

const WIDTH: Pixels = px(760.0);
const ROW_HEIGHT: Pixels = px(28.0);
/// How much of the window's height the list may take.
const LIST_HEIGHT: f32 = 0.5;

/// Opens the dialog over the matches `moved` mentions now.
pub(crate) fn open(moved: &Entity<Moved>, window: &mut Window, cx: &mut App) {
    let choices: Vec<Choice> = moved.read(cx).mentioned().filter_map(Choice::of).collect();
    let review = cx.new(|_| Review::new(choices));
    let moved = moved.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = review.read(cx);
        let chosen = state.chosen().len();
        let dismiss = {
            let (review, moved) = (review.clone(), moved.clone());
            Button::new("dismiss-moved")
                .label("Dismiss")
                .on_click(move |_, window, cx| {
                    let paths = review.read(cx).paths();
                    moved.update(cx, |moved, cx| moved.dismiss(paths, cx));
                    window.close_dialog(cx);
                })
        };
        let accept = {
            let (review, moved) = (review.clone(), moved.clone());
            Button::new("accept-moved")
                .label(reconnect_label(chosen))
                .disabled(chosen == 0)
                .on_click(move |_, window, cx| {
                    let chosen = review.read(cx).chosen();
                    moved.update(cx, |moved, cx| moved.accept(chosen, cx));
                    window.close_dialog(cx);
                })
        };
        dialog
            .w(WIDTH)
            .title(Label::new(moved_title(state.choices.len())))
            .child(review.clone())
            .footer(
                DialogFooter::new()
                    .child(dismiss)
                    .child(
                        Button::new("close-moved")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(accept),
            )
            .on_ok(|_, _, _| false)
    });
}

/// One track of the dialog.
struct Choice {
    track: PathBuf,
    candidates: Vec<PathBuf>,
    /// Which candidate the track would take.
    file: Option<usize>,
    /// Whether the user has left the track in.
    included: bool,
    /// There was no certain file, so each candidate is offered.
    asks: bool,
}

impl Choice {
    fn of(found: &DoubtfulMatch) -> Option<Self> {
        let path = |source: &Source| match source {
            Source::File(path) => Some(path.clone()),
            _ => None,
        };
        let asks = found.unasked.is_none();
        Some(Self {
            track: path(&found.track.source)?,
            candidates: found
                .candidates
                .iter()
                .filter_map(|file| path(&file.source))
                .collect(),
            file: (!asks).then_some(0),
            included: true,
            asks,
        })
    }

    /// The file the track takes if the user accepts now.
    fn taken(&self) -> Option<&PathBuf> {
        self.candidates.get(self.file.filter(|_| self.included)?)
    }

    /// The track's file name, and the one it would take, if that is certain and another.
    fn label(&self) -> String {
        let old = name(&self.track);
        let new = self
            .candidates
            .first()
            .filter(|_| !self.asks)
            .map(|new| name(new))
            .filter(|new| *new != old);
        new.map_or_else(|| old.clone(), |new| format!("{old} → {new}"))
    }

    /// The folder the track was in, and the one every candidate is in, if they agree.
    fn folders(&self) -> (PathBuf, Option<PathBuf>) {
        let folder = |path: &Path| path.parent().map_or_default(Path::to_path_buf);
        let mut new = self.candidates.iter().map(|path| folder(path));
        let first = new.next();
        let first = first.filter(|first| new.all(|other| other == *first));
        (folder(&self.track), first)
    }
}

/// Whether a group's box is ticked, and whether there is anything it can tick.
#[derive(Debug, PartialEq, Eq)]
struct GroupBox {
    ticked: bool,
    enabled: bool,
}

impl GroupBox {
    /// Ticked when every track of the group that has a file is left in.
    fn of(group: &[Choice]) -> Self {
        let mut with_file = group
            .iter()
            .filter(|choice| choice.file.is_some())
            .peekable();
        let enabled = with_file.peek().is_some();
        Self {
            ticked: enabled && with_file.all(|choice| choice.included),
            enabled,
        }
    }
}

/// One line of the list, all of them equally high.
enum Row {
    /// The first line of a group: the folder its tracks were in, and the group's box.
    OldFolder {
        folder: SharedString,
        /// Where its tracks are in [`Review::choices`].
        choices: Range<usize>,
    },
    /// The second line of a group, with its own width so that neither folder crowds out the
    /// other.
    NewFolder(SharedString),
    Track(usize),
    Candidate {
        choice: usize,
        candidate: usize,
    },
}

struct Review {
    /// Ordered by group, and by path within one.
    choices: Vec<Choice>,
    rows: Vec<Row>,
}

impl Review {
    fn new(choices: Vec<Choice>) -> Self {
        let mut groups: BTreeMap<(PathBuf, Option<PathBuf>), Vec<Choice>> = BTreeMap::new();
        for choice in choices {
            groups.entry(choice.folders()).or_default().push(choice);
        }
        let mut review = Self {
            choices: Vec::new(),
            rows: Vec::new(),
        };
        for ((old, new), group) in groups {
            let new = new.map_or_else(|| "choose a file for each".to_owned(), |new| shown(&new));
            let start = review.choices.len();
            review.rows.push(Row::OldFolder {
                folder: shown(&old).into(),
                choices: start..start + group.len(),
            });
            review.rows.push(Row::NewFolder(new.into()));
            for choice in group {
                let at = review.choices.len();
                review.rows.push(Row::Track(at));
                if choice.asks {
                    let candidates = 0..choice.candidates.len();
                    review
                        .rows
                        .extend(candidates.map(|candidate| Row::Candidate {
                            choice: at,
                            candidate,
                        }));
                }
                review.choices.push(choice);
            }
        }
        review
    }

    /// Each track that is left in and has a file, with that file.
    fn chosen(&self) -> Vec<(PathBuf, PathBuf)> {
        self.choices
            .iter()
            .filter_map(|choice| Some((choice.track.clone(), choice.taken()?.clone())))
            .collect()
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.choices
            .iter()
            .map(|choice| choice.track.clone())
            .collect()
    }

    fn include(&mut self, choices: Range<usize>, included: bool, cx: &mut Context<Self>) {
        for at in choices {
            if let Some(choice) = self.choices.get_mut(at) {
                choice.included = included;
            }
            if included {
                self.claim(at);
            }
        }
        cx.notify();
    }

    /// Gives the track at `at` its candidate.
    fn choose(&mut self, at: usize, candidate: usize, cx: &mut Context<Self>) {
        if let Some(choice) = self.choices.get_mut(at) {
            choice.file = Some(candidate);
            choice.included = true;
            self.claim(at);
            cx.notify();
        }
    }

    /// Takes the file of the track at `at` from any other that had it: a track whose candidates
    /// are offered forgets its choice, and one with a certain file is left out, to be ticked
    /// again.
    fn claim(&mut self, at: usize) {
        let Some(file) = self.choices.get(at).and_then(Choice::taken).cloned() else {
            return;
        };
        for (other, choice) in self.choices.iter_mut().enumerate() {
            let has_it = choice.file.and_then(|file| choice.candidates.get(file)) == Some(&file);
            if other == at || !has_it {
                continue;
            }
            if choice.asks {
                choice.file = None;
            } else {
                choice.included = false;
            }
        }
    }

    fn row(&self, index: usize, row: &Row, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let line = div()
            .h(ROW_HEIGHT)
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap();
        Some(match row {
            Row::OldFolder { folder, choices } => {
                let state = GroupBox::of(self.choices.get(choices.clone())?);
                let choices = choices.clone();
                with_tooltip(line.id(("moved-row", index)), folder.clone()).child(
                    Checkbox::new(("moved-group", index))
                        .min_w_0()
                        .accessibility_label(folder.clone())
                        .child(
                            path_line(folder.clone())
                                .id(("moved-old", index))
                                .test_support(),
                        )
                        .checked(state.ticked)
                        .disabled(!state.enabled)
                        .on_click(cx.listener(move |review, checked: &bool, _, cx| {
                            review.include(choices.clone(), *checked, cx);
                        })),
                )
            }
            Row::NewFolder(folder) => with_tooltip(line.id(("moved-row", index)), folder.clone())
                // Under the old folder: the group's box is 1 rem, and the gap after it half.
                .pl(rems(1.5))
                .gap(tokens::SPACE_2)
                .child(div().id(("moved-arrow", index)).test_support().child("→"))
                .child(
                    path_line(folder.clone())
                        .id(("moved-new", index))
                        .test_support(),
                ),
            &Row::Track(at) => {
                let choice = self.choices.get(at)?;
                let whole = shown(&choice.track).into();
                with_tooltip(line.id(("moved-row", index)), whole)
                    .pl(tokens::SPACE_3)
                    .child(
                        Checkbox::new(("moved-track", at))
                            .label(choice.label())
                            .checked(choice.taken().is_some())
                            .disabled(choice.file.is_none())
                            .on_click(cx.listener(move |review, checked: &bool, _, cx| {
                                review.include(at..at + 1, *checked, cx);
                            })),
                    )
            }
            &Row::Candidate {
                choice: at,
                candidate,
            } => {
                let choice = self.choices.get(at)?;
                let path = choice.candidates.get(candidate)?;
                let whole: SharedString = shown(path).into();
                with_tooltip(line.id(("moved-row", index)), whole.clone())
                    .pl(tokens::SPACE_3 + tokens::SPACE_3)
                    .child(
                        Radio::new(("moved-candidate", index))
                            .min_w_0()
                            .accessibility_label(whole.clone())
                            .child(path_line(whole))
                            .checked(choice.file == Some(candidate))
                            .on_click(cx.listener(move |review, _, _, cx| {
                                review.choose(at, candidate, cx);
                            })),
                    )
            }
        })
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "moved-rows",
            self.rows.len(),
            cx.processor(|review, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| review.row(index, review.rows.get(index)?, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .max_h(window.viewport_size().height * LIST_HEIGHT);
        div().child(list)
    }
}

/// A path on one line, cut at its start: its end is what tells two apart.
fn path_line(path: SharedString) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_start()
        .child(path)
}

fn shown(path: &Path) -> String {
    one_line(&path.display().to_string())
}

fn name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| shown(path), |name| one_line(&name.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    fn choice(track: &str, candidates: &[&str], asks: bool) -> Choice {
        Choice {
            track: track.into(),
            candidates: candidates.iter().map(PathBuf::from).collect(),
            file: (!asks).then_some(0),
            included: true,
            asks,
        }
    }

    #[test]
    fn tracks_are_grouped_by_the_folder_they_left_and_the_one_they_may_be_in() {
        let review = Review::new(vec![
            choice("/b/one", &["/new/one"], false),
            choice("/a/two", &["/new/x", "/other/y"], true),
            choice("/a/three", &["/new/three", "/new/copy"], true),
        ]);

        let folders: Vec<&str> = review
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::OldFolder { folder, .. } | Row::NewFolder(folder) => Some(folder.as_ref()),
                _ => None,
            })
            .collect();

        assert_eq!(
            folders,
            ["/a", "choose a file for each", "/a", "/new", "/b", "/new"]
        );
    }

    #[test]
    fn candidates_have_a_folder_only_when_they_are_all_in_it() {
        let new = |candidates: &[&str]| choice("/a/track", candidates, true).folders().1;

        assert_eq!(new(&["/new/x", "/new/y"]), Some(PathBuf::from("/new")));
        assert_eq!(new(&["/new/x", "/other/y"]), None);
    }

    #[test]
    fn a_track_is_named_by_its_file_and_by_a_certain_new_name() {
        let label = |track, candidates: &[&str], asks| choice(track, candidates, asks).label();

        assert_eq!(label("/old/a", &["/new/a"], false), "a");
        assert_eq!(label("/old/a", &["/new/b"], false), "a → b");
        assert_eq!(label("/old/a", &["/new/b", "/new/c"], true), "a");
        assert_eq!(label("/old/line\nbreak", &[], true), "line\\nbreak");
    }

    #[test]
    fn a_group_box_is_ticked_when_every_track_with_a_file_is_left_in() {
        let certain = |included| Choice {
            included,
            ..choice("/old/a", &["/new/a"], false)
        };
        let unchosen = || choice("/old/b", &["/new/b", "/new/c"], true);
        let state = |group: &[Choice]| {
            let GroupBox { ticked, enabled } = GroupBox::of(group);
            (ticked, enabled)
        };

        assert_eq!(state(&[certain(true), unchosen()]), (true, true));
        assert_eq!(state(&[certain(true), certain(false)]), (false, true));
        assert_eq!(state(&[unchosen()]), (false, false));
    }

    #[gpui_kit::test]
    fn a_certain_track_whose_file_was_taken_can_take_it_back(app: &mut TestAppContext) {
        let review = app.new(|_| {
            Review::new(vec![
                choice("/old/a", &["/new/x"], false),
                choice("/old/b", &["/new/x", "/other/y"], true),
            ])
        });
        let pair = |track: &str, file: &str| (PathBuf::from(track), PathBuf::from(file));
        // The track with a choice is in the group of no one folder, which comes first.
        let certain = app.read_entity(&review, |review, _| {
            review.choices.iter().position(|choice| !choice.asks)
        });
        let certain = certain.expect("one is certain");
        let asking = 1 - certain;

        review.update(app, |review, cx| review.choose(asking, 0, cx));
        let chosen = app.read_entity(&review, |review, _| review.chosen());
        assert_eq!(chosen, [pair("/old/b", "/new/x")]);

        review.update(app, |review, cx| {
            review.include(certain..certain + 1, true, cx);
        });
        let chosen = app.read_entity(&review, |review, _| review.chosen());
        assert_eq!(chosen, [pair("/old/a", "/new/x")]);
    }
}
