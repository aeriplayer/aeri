//! The page of the settings window that edits the fallback table: a row for each name, with the
//! fields tried when it is missing, separated by commas.
//!
//! A row with a mistake is written as it last was, so that it holds back no other row.

use std::collections::BTreeMap;

use aeri_player::{Settings, SettingsChange, SettingsState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::setting::{SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    ParentElement as _, SharedString, Stateful, Styled as _, Subscription, WeakEntity, Window, div,
};

use super::{Cause, Outcome, SettingsView};
use crate::widgets::control;

/// A name and its chain, as `[fallbacks]` writes them.
type Entry = (String, Vec<String>);
/// The whole of `[fallbacks]`.
type Table = BTreeMap<String, Vec<String>>;

/// Why what a row holds cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mistake {
    NoName,
    NameTwice,
    EmptyField,
}

impl Mistake {
    const fn said(self) -> &'static str {
        match self {
            Self::NoName => "A fallback needs a name",
            Self::NameTwice => "This name is used twice",
            Self::EmptyField => "A field in the list is empty",
        }
    }
}

/// The entry that the two boxes of a row ask for. An empty box of fields is an empty chain.
fn read(name: &str, chain: &str) -> Result<Entry, Mistake> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Mistake::NoName);
    }
    let fields = if chain.trim().is_empty() {
        Vec::new()
    } else {
        chain
            .split(',')
            .map(|field| {
                let field = field.trim();
                (!field.is_empty())
                    .then(|| field.to_owned())
                    .ok_or(Mistake::EmptyField)
            })
            .collect::<Result<_, _>>()?
    };
    Ok((name.to_owned(), fields))
}

/// How the box of fields shows a chain.
fn joined(chain: &[String]) -> String {
    chain.join(", ")
}

/// Whether the boxes can show `entry` and give it back exactly.
fn writable(entry: &Entry) -> bool {
    let (name, chain) = entry;
    let mut all = std::iter::once(name).chain(chain);
    !all.any(|text| text.contains(char::is_control))
        && read(name, &joined(chain)).as_ref() == Ok(entry)
}

/// One row, as it stands, for judging it against the others.
struct Standing {
    /// What its boxes ask for.
    read: Result<Entry, Mistake>,
    /// The name in its box.
    name: String,
    /// What it is written as while it cannot be saved: what it last held that could be.
    kept: Option<Entry>,
}

impl Standing {
    /// Whether this row holds `name`, in its box or, when it has a `mistake` and so is written
    /// as it was, in the file. Names ignore case.
    fn holds(&self, name: &str, mistake: bool) -> bool {
        let kept = self.kept.as_ref().filter(|_| mistake);
        [Some(self.name.trim()), kept.map(|(kept, _)| kept.as_str())]
            .into_iter()
            .flatten()
            .any(|held| held.eq_ignore_ascii_case(name))
    }
}

/// What each row asks for, or why it cannot be saved. A row that is new and has nothing in it
/// yet asks for nothing and has no mistake.
fn judge(rows: &[Standing]) -> Vec<Option<Result<Entry, Mistake>>> {
    let mut mistaken: Vec<bool> = rows.iter().map(|row| row.read.is_err()).collect();
    // A mistake makes its row hold its old name too, which another row may be asking for, so
    // this goes on until no more are found.
    let twice = loop {
        let twice: Vec<bool> = rows
            .iter()
            .enumerate()
            .map(|(at, row)| {
                row.read.as_ref().is_ok_and(|(name, _)| {
                    rows.iter()
                        .zip(&mistaken)
                        .enumerate()
                        .any(|(other, (row, mistake))| other != at && row.holds(name, *mistake))
                })
            })
            .collect();
        let mut found = false;
        for (mistake, twice) in mistaken.iter_mut().zip(&twice) {
            found |= *twice && !*mistake;
            *mistake |= *twice;
        }
        if !found {
            break twice;
        }
    };
    rows.iter()
        .zip(twice)
        .map(|(row, twice)| match &row.read {
            Err(Mistake::NoName) if row.kept.is_none() && row.name.is_empty() => None,
            Err(mistake) => Some(Err(*mistake)),
            Ok(_) if twice => Some(Err(Mistake::NameTwice)),
            Ok(entry) => Some(Ok(entry.clone())),
        })
        .collect()
}

/// A row of the page.
enum Row {
    /// One the boxes cannot write back exactly: it is shown, and kept as it is.
    Locked(Entry),
    Open {
        name: Entity<InputState>,
        chain: Entity<InputState>,
        kept: Option<Entry>,
        _events: [Subscription; 2],
    },
}

impl Row {
    fn new(entry: Option<Entry>, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        if let Some(entry) = &entry
            && !writable(entry)
        {
            return Self::Locked(entry.clone());
        }
        let mut input = |placeholder: &'static str, text: String| {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(placeholder);
                input.set_value(text, window, cx);
                input
            });
            let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                // A mistake shows as it is typed.
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.save_table(Cause::Typed, cx);
                }
                InputEvent::Focus => {}
            });
            (input, events)
        };
        let (name, chain) = entry
            .as_ref()
            .map_or_else(Default::default, |(name, chain)| {
                (name.clone(), joined(chain))
            });
        let (name, on_name) = input("Name", name);
        let (chain, on_chain) = input("Fields, separated by commas", chain);
        Self::Open {
            name,
            chain,
            kept: entry,
            _events: [on_name, on_chain],
        }
    }

    fn standing(&self, cx: &App) -> Standing {
        match self {
            Self::Locked(entry) => Standing {
                read: Ok(entry.clone()),
                name: entry.0.clone(),
                kept: Some(entry.clone()),
            },
            Self::Open {
                name, chain, kept, ..
            } => {
                let name = name.read(cx).value();
                Standing {
                    read: read(&name, &chain.read(cx).value()),
                    name: name.to_string(),
                    kept: kept.clone(),
                }
            }
        }
    }
}

/// What the page holds.
#[derive(Default)]
pub(super) struct Rows {
    drawn: Vec<Row>,
    /// What the file is taken to hold. When it holds another thing, it was changed elsewhere,
    /// and the rows follow. `None` makes the rows follow whatever it holds.
    pub(super) seen: Option<Table>,
    /// The saves not yet answered, while which the rows are left alone.
    saving: u32,
}

/// A row as it is drawn.
enum Drawn {
    Locked(Entry),
    Open {
        name: Entity<InputState>,
        chain: Entity<InputState>,
        mistake: Option<Mistake>,
    },
}

impl SettingsView {
    fn judged(&self, cx: &App) -> Vec<Option<Result<Entry, Mistake>>> {
        let standing: Vec<Standing> = self
            .table
            .drawn
            .iter()
            .map(|row| row.standing(cx))
            .collect();
        judge(&standing)
    }

    /// Puts in the rows what the file has, where that is new.
    pub(super) fn follow_table(
        &mut self,
        saved: &Table,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.table.saving == 0 && self.table.seen.as_ref() != Some(saved) {
            self.table.drawn = saved
                .iter()
                .map(|(name, chain)| Row::new(Some((name.clone(), chain.clone())), window, cx))
                .collect();
            self.table.seen = Some(saved.clone());
        }
    }

    /// Saves the table the rows ask for, if it is not what the file has. When that fails, what
    /// was typed stays, to be saved again, but after a button the file's rows come back, so
    /// that the page shows what the file holds.
    fn save_table(&mut self, cause: Cause, cx: &Context<Self>) {
        if self.receiver.borrow().problem.is_some() {
            return;
        }
        if cause == Cause::Typed && self.table.seen.is_none() {
            return;
        }
        let judged = self.judged(cx);
        let mut table = Table::new();
        for (row, judged) in self.table.drawn.iter_mut().zip(judged) {
            let written = match row {
                Row::Locked(entry) => Some(&*entry),
                Row::Open { kept, .. } => {
                    if let Some(Ok(entry)) = judged {
                        *kept = Some(entry);
                    }
                    kept.as_ref()
                }
            };
            table.extend(written.cloned());
        }
        if self.table.seen.as_ref() == Some(&table) {
            return;
        }
        self.table.seen = Some(table.clone());
        self.table.saving += 1;
        let save = self.notice.ask();
        let answer = self
            .commands
            .change_setting(SettingsChange::Fallbacks(table), cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // A window that has closed has nobody to tell; the player logs what failed.
            drop(this.update(cx, |this, cx| {
                this.table.saving -= 1;
                if this.report(save, answer, cx) == Outcome::Failed {
                    this.table.seen = match cause {
                        Cause::Typed => Some(this.receiver.borrow().saved.fallbacks.clone()),
                        Cause::Button => None,
                    };
                }
                cx.notify();
            }));
        })
        .detach();
    }

    /// Saves what is typed in a box of the table and not yet saved.
    pub(super) fn commit_table(&mut self, cx: &Context<Self>) {
        self.save_table(Cause::Typed, cx);
    }

    fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = Row::new(None, window, cx);
        if let Row::Open { name, .. } = &row {
            name.focus_handle(cx).focus(window, cx);
        }
        self.table.drawn.push(row);
        cx.notify();
    }

    fn remove_row(&mut self, at: usize, cx: &mut Context<Self>) {
        // Not there when the rows have followed the file since the button was drawn.
        if self.table.drawn.get(at).is_some() {
            self.table.drawn.remove(at);
            self.save_table(Cause::Button, cx);
            cx.notify();
        }
    }

    fn restore_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.table.drawn = Settings::default()
            .fallbacks
            .into_iter()
            .map(|entry| Row::new(Some(entry), window, cx))
            .collect();
        self.save_table(Cause::Button, cx);
        cx.notify();
    }

    /// The page, over the settings as `state` has them.
    pub(super) fn table_page(&self, state: &SettingsState, cx: &Context<Self>) -> SettingPage {
        let judged = self.judged(cx);
        let settled: Option<Table> = judged
            .iter()
            .map(|judged| judged.clone().and_then(Result::ok))
            .collect();
        let at_default = settled == Some(Settings::default().fallbacks)
            && state.saved.fallbacks == Settings::default().fallbacks;
        let rows: Vec<Drawn> = self
            .table
            .drawn
            .iter()
            .zip(judged)
            .map(|(row, judged)| match row {
                Row::Locked(entry) => Drawn::Locked(entry.clone()),
                Row::Open { name, chain, .. } => Drawn::Open {
                    name: name.clone(),
                    chain: chain.clone(),
                    mistake: judged.and_then(Result::err),
                },
            })
            .collect();
        let keywords: Vec<SharedString> = std::iter::once("fallbacks".into())
            .chain(
                state
                    .saved
                    .fallbacks
                    .iter()
                    .map(|(name, chain)| format!("{name} {}", joined(chain)).into()),
            )
            .collect();
        let mut about = String::from(
            "The fields tried, in order, when one is missing. Changes take effect the next time \
             aeri starts.",
        );
        if state.saved.fallbacks != state.running.fallbacks {
            about.push_str(" Changes are waiting for that.");
        }
        let disabled = state.problem.is_some();
        let view = cx.weak_entity();
        let item = SettingItem::render(move |_, _, cx| {
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap_2()
                .children(
                    rows.iter()
                        .enumerate()
                        .map(|(at, row)| draw(at, row, disabled, &view, cx)),
                )
                .child(buttons(disabled, at_default, &view))
        })
        .keywords(keywords);
        SettingPage::new("Fallbacks")
            .resettable(false)
            .description(about)
            .group(SettingGroup::new().item(item))
    }
}

fn draw(
    at: usize,
    row: &Drawn,
    disabled: bool,
    view: &WeakEntity<SettingsView>,
    cx: &App,
) -> Stateful<Div> {
    let line = div().flex().items_center().gap_2();
    // Names this row, so that what two rows say alike stays two things to a screen reader.
    let column = div().id(("fallback", at)).flex().flex_col().gap_1();
    match row {
        Drawn::Locked((name, chain)) => column
            .child(
                line.child(
                    div()
                        .w_40()
                        .child(Label::new(name.escape_debug().to_string())),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Label::new(joined(chain).escape_debug().to_string())),
                ),
            )
            .child(
                Label::new("These boxes cannot keep this one as it is; edit it in config.toml.")
                    .text_color(cx.theme().muted_foreground),
            ),
        Drawn::Open {
            name,
            chain,
            mistake,
        } => {
            let remove = view.clone();
            let number = at + 1;
            // A box has no description a screen reader would read, so the one that is wrong
            // carries the error in its name.
            let named = |what: &str, wrong: bool| {
                let name = format!("{what} of fallback {number}");
                match mistake.filter(|_| wrong) {
                    Some(mistake) => format!("{name}: {}", mistake.said()),
                    None => name,
                }
            };
            let in_chain = *mistake == Some(Mistake::EmptyField);
            column
                .child(
                    line.child(
                        div().w_40().child(
                            Input::new(name)
                                .aria_label(named("Name", !in_chain))
                                .disabled(disabled),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            Input::new(chain)
                                .aria_label(named("Fields", in_chain))
                                .disabled(disabled),
                        ),
                    )
                    .child(control(
                        Button::new(("remove-fallback", at))
                            .icon(IconName::Delete)
                            .accessibility_label(format!("Remove fallback {number}"))
                            .ghost()
                            .small()
                            .tooltip("Remove")
                            .disabled(disabled)
                            .on_click(move |_, _, cx| {
                                // Gone only with the window that drew the button.
                                drop(remove.update(cx, |view, cx| view.remove_row(at, cx)));
                            }),
                    )),
                )
                .when_some(*mistake, |column, mistake| {
                    column.child(Label::new(mistake.said()).text_color(cx.theme().danger))
                })
        }
    }
}

fn buttons(disabled: bool, at_default: bool, view: &WeakEntity<SettingsView>) -> Div {
    let (add, restore) = (view.clone(), view.clone());
    div()
        .flex()
        .gap_2()
        .child(control(
            Button::new("add-fallback")
                .label("Add a name")
                .small()
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    drop(add.update(cx, |view, cx| view.add_row(window, cx)));
                }),
        ))
        .child(control(
            Button::new("default-fallbacks")
                .label("Put back to the defaults")
                .small()
                .disabled(disabled || at_default)
                .on_click(move |_, window, cx| {
                    drop(restore.update(cx, |view, cx| view.restore_defaults(window, cx)));
                }),
        ))
}

#[cfg(test)]
impl SettingsView {
    /// Each row as the name and the fields it shows.
    pub(super) fn rows_shown(&self, cx: &App) -> Vec<(String, String)> {
        self.table
            .drawn
            .iter()
            .map(|row| match row {
                Row::Locked((name, chain)) => (name.clone(), joined(chain)),
                Row::Open { name, chain, .. } => (
                    name.read(cx).value().to_string(),
                    chain.read(cx).value().to_string(),
                ),
            })
            .collect()
    }

    /// The boxes of the row `at`, when it has them.
    pub(super) fn row_inputs(&self, at: usize) -> Option<(Entity<InputState>, Entity<InputState>)> {
        match self.table.drawn.get(at)? {
            Row::Locked(_) => None,
            Row::Open { name, chain, .. } => Some((name.clone(), chain.clone())),
        }
    }
}
