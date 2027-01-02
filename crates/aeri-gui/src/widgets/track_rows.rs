//! What the playlist view and the queue share: columns of formats, the rows drawn from them,
//! selecting rows by pointer and keys, separate ones among them, and what acts on the selected
//! files. Each is a [list](mod@super::list).

use std::path::PathBuf;
use std::time::Duration;

use aeri_core::Track;
use aeri_layout::Selection;
use aeri_player::Seek;
use aeri_script::{Fallbacks, Format, Key};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, ClickEvent, Context, Div, ElementId, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use serde::Deserialize;

use super::list::{self, Drawing, ListView, RowFacts};
use crate::actions::{
    AddToQueue, EditTags, ExtendNext, ExtendPrevious, MoveOrRename, PlayNext, ScanReplayGain,
    SeekBack, SeekForward, SelectAll, SelectNext, SelectPrevious,
};
use crate::commands::Command;
use crate::keys::MENU_CONTEXT;
use crate::models::Models;
use crate::relocate;
use crate::replay_gain;
use crate::tag_editor;
use crate::tokens;
use crate::widget::SettingsError;

/// The keymap context the bindings of a list of rows apply in.
pub(crate) const CONTEXT: &str = "Playlist";

/// How far the arrow keys seek.
const SEEK_STEP: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_rows, no_json)]
struct ToggleCurrent;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_rows, no_json)]
struct FocusPrevious;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_rows, no_json)]
struct FocusNext;

/// The keys that select separate rows, whether or not `keys.toml` names them. Bind them where
/// the built-in keys of lists are bound.
pub(crate) fn bindings() -> [KeyBinding; 3] {
    let context = format!("{CONTEXT} && !{MENU_CONTEXT}");
    let context = Some(context.as_str());
    // What `keys.toml` writes as `secondary`, which GPUI does not read here.
    let (up, down) = if cfg!(target_os = "macos") {
        ("cmd-shift-up", "cmd-shift-down")
    } else {
        ("ctrl-shift-up", "ctrl-shift-down")
    };
    [
        KeyBinding::new("shift-space", ToggleCurrent, context),
        KeyBinding::new(up, FocusPrevious, context),
        KeyBinding::new(down, FocusNext, context),
    ]
}

#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Align {
    #[default]
    Left,
    Right,
    Center,
}

impl Align {
    /// Every alignment, in the order the settings form goes through them.
    pub(crate) const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    /// As the settings write it.
    pub(crate) const fn written(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
        }
    }

    /// As the settings form shows it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Center => "Center",
        }
    }
}

/// A column as a widget's settings write it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ColumnFile {
    pub(crate) title: String,
    pub(crate) format: String,
    pub(crate) width: Option<u16>,
    #[serde(default)]
    pub(crate) align: Align,
    pub(crate) sort: Option<String>,
}

impl ColumnFile {
    /// A column that shares what is left of the width.
    pub(crate) fn flexible(title: &str, format: &str) -> Self {
        Self {
            title: title.to_owned(),
            format: format.to_owned(),
            width: None,
            align: Align::Left,
            sort: None,
        }
    }
}

/// One column: a format rendered for each row's track, under a title.
pub(crate) struct Column {
    pub(crate) title: SharedString,
    format: Format,
    width: Option<Pixels>,
    align: Align,
    /// What a click on the title sorts by: `sort` in the settings, or the column's own format
    /// when that is a key, and nothing when it is neither.
    pub(crate) sort: Option<Key>,
}

/// Why `key` of a widget's settings does not parse.
pub(crate) fn script(key: &'static str) -> impl Fn(aeri_script::ParseError) -> SettingsError {
    move |source| SettingsError::Script { key, source }
}

impl Column {
    /// Reads each of `files` as `parse` does, saying of an error which column it is in.
    pub(crate) fn parse_all(
        files: Vec<ColumnFile>,
        parse: impl Fn(ColumnFile) -> Result<Self, SettingsError>,
    ) -> Result<Vec<Self>, SettingsError> {
        files
            .into_iter()
            .enumerate()
            .map(|(index, file)| {
                parse(file).map_err(|source| SettingsError::Entry {
                    key: "columns",
                    index,
                    source: Box::new(source),
                })
            })
            .collect()
    }

    /// Reads a column, parsing its format and what it sorts by.
    pub(crate) fn parse(file: ColumnFile, fallbacks: &Fallbacks) -> Result<Self, SettingsError> {
        let ColumnFile {
            title,
            format,
            width,
            align,
            sort,
        } = file;
        let sort = match sort {
            Some(source) => Some(Key::parse(&source, fallbacks).map_err(script("sort"))?),
            None => Key::parse(&format, fallbacks).ok(),
        };
        Ok(Self {
            title: title.into(),
            format: Format::parse(&format, fallbacks).map_err(script("format"))?,
            width: width.map(|width| px(f32::from(width))),
            align,
            sort,
        })
    }
}

/// What a screen reader calls the title of the column at `index`: a column can have no title
/// to show.
pub(crate) fn column_name(title: &str, index: usize) -> SharedString {
    if title.is_empty() {
        format!("Column {}", index + 1).into()
    } else {
        title.to_owned().into()
    }
}

/// An empty cell of `column`'s width and alignment, for its text.
pub(crate) fn cell(column: &Column) -> Div {
    let cell = div().overflow_hidden().whitespace_nowrap().text_ellipsis();
    let cell = match column.width {
        Some(width) => cell.w(width).flex_none(),
        None => cell.flex_1().min_w_0(),
    };
    match column.align {
        Align::Left => cell,
        Align::Right => cell.text_right(),
        Align::Center => cell.text_center(),
    }
}

/// The row of column titles, holding `cells`, one per column.
pub(crate) fn header<V>(cells: impl IntoIterator<Item = impl IntoElement>, cx: &Context<V>) -> Div {
    let theme = cx.theme();
    div()
        .h(tokens::ROW_HEIGHT)
        .flex()
        .items_center()
        .px(tokens::SPACE_2)
        .gap(tokens::SPACE_2)
        .bg(theme.table_head)
        .text_color(theme.table_head_foreground)
        .text_size(tokens::TEXT_SMALL)
        .border_b_1()
        .border_color(theme.border)
        .children(cells)
}

/// The text that follows the pointer while `count` rows are dragged.
pub(crate) fn drag_label(count: usize) -> SharedString {
    match count {
        1 => SharedString::from("1 track"),
        count => SharedString::from(format!("{count} tracks")),
    }
}

/// A view that lists tracks in rows that can be selected.
pub(crate) trait TrackRows: ListView {
    fn selection(&mut self) -> &mut Selection;
    /// The files of the selected rows.
    fn selected_files(&self, cx: &gpui_kit::App) -> Vec<PathBuf>;
    fn models(&self) -> &Models;
    /// What a double-click on the row does.
    fn activate_at(&self, _position: usize, _cx: &mut gpui_kit::App) {}
}

/// What one row shows.
#[derive(Clone, Copy)]
pub(crate) struct Listed<'a> {
    /// The row's track, unless there is none to show.
    pub(crate) track: Option<&'a Track>,
    /// Where in the list it is, counting tracks.
    pub(crate) position: usize,
    pub(crate) selected: bool,
    /// Whether it is what is playing.
    pub(crate) marked: bool,
}

/// One track's row under [`header`]: the columns rendered for its track, selected by pointer,
/// and named to a screen reader by what the columns show.
pub(crate) fn track_row<V: TrackRows>(
    view: &V,
    id: impl Into<ElementId>,
    listed: Listed<'_>,
    columns: &[Column],
    (window, cx): Drawing<'_, '_, V>,
) -> Stateful<Div> {
    let Listed {
        track,
        position,
        selected,
        marked,
    } = listed;
    let texts: Vec<String> = columns
        .iter()
        .map(|column| {
            let mut text = String::new();
            if let Some(track) = track {
                column.format.render_into(track, &mut text);
            }
            text
        })
        .collect();
    let name = row_name(&texts, marked);
    let cells = columns
        .iter()
        .zip(texts)
        .map(|(column, text)| cell(column).child(SharedString::from(text)));
    let theme = cx.theme();
    let (hover, accent, selected_color) = (theme.list_hover, theme.primary, theme.list_active);
    let row = div()
        .id(id)
        .w_full()
        .h(tokens::ROW_HEIGHT)
        .flex()
        .items_center()
        .px(tokens::SPACE_2)
        .gap(tokens::SPACE_2)
        .border_l_2()
        .border_color(if marked {
            accent
        } else {
            gpui_kit::transparent_black()
        })
        .when(selected, |row| row.bg(selected_color))
        .hover(move |style| style.bg(hover))
        .children(cells)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event, window, cx| {
                mouse_down(this, position, event, window, cx);
            }),
        )
        .on_click(cx.listener(move |this, event, _, cx| clicked(this, position, event, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| right_mouse_down(this, position, window, cx)),
        );
    let row = if marked {
        row.font_weight(gpui_kit::FontWeight::SEMIBOLD)
    } else {
        row
    };
    let facts = RowFacts {
        name,
        position,
        selected,
    };
    list::row(row, view, facts, window, cx)
}

/// A row's name: what its columns show, and that it is playing when it is.
fn row_name(texts: &[String], playing: bool) -> SharedString {
    let mut parts: Vec<&str> = texts
        .iter()
        .map(String::as_str)
        .filter(|text| !text.is_empty())
        .collect();
    if playing {
        parts.push("playing");
    }
    parts.join(", ").into()
}

fn mouse_down<V: TrackRows>(
    view: &mut V,
    position: usize,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    window.focus(view.list().focus_handle(), cx);
    if event.modifiers.shift {
        view.selection().extend(position);
    } else if event.modifiers.secondary(cx) {
        view.selection().toggle(position);
    } else if !view.selection().contains(position) {
        view.selection().click(position);
    }
    cx.notify();
}

/// What the row's context menu acts on: the row alone, unless it is one of those selected.
fn right_mouse_down<V: TrackRows>(
    view: &mut V,
    position: usize,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    window.focus(view.list().focus_handle(), cx);
    context_row(view, position);
    cx.notify();
}

/// Selects the row at `position` alone, unless it is one of those selected.
pub(crate) fn context_row<V: TrackRows>(view: &mut V, position: usize) {
    if !view.selection().contains(position) {
        view.selection().click(position);
    }
}

/// Selects the row at `position` alone, as a click does, and scrolls to it.
pub(crate) fn go_to<V: TrackRows>(view: &mut V, position: usize, cx: &mut Context<V>) {
    view.selection().click(position);
    view.reveal(position);
    cx.notify();
}

/// A press and release on the same row that did not become a drag: a double-click activates
/// the row, and a plain click on one of several selected rows selects it alone.
fn clicked<V: TrackRows>(view: &mut V, position: usize, event: &ClickEvent, cx: &mut Context<V>) {
    let modifiers = event.modifiers();
    if modifiers.shift || modifiers.secondary(cx) {
        return;
    }
    if event.click_count() == 2 {
        view.activate_at(position, cx);
        return;
    }
    let selection = view.selection();
    if narrows_to_row(selection.len(), selection.contains(position)) {
        selection.click(position);
        cx.notify();
    }
}

/// Whether a plain click on a row narrows the selection to it: it does when the row is one of
/// several selected.
pub(crate) const fn narrows_to_row(selected: usize, row_is_selected: bool) -> bool {
    selected > 1 && row_is_selected
}

fn step<V: TrackRows>(view: &mut V, delta: isize, extend: bool, cx: &mut Context<V>) {
    view.sync(cx);
    let len = view.len();
    if let Some(to) = view.selection().step(delta, extend, len) {
        view.reveal(to);
    }
    cx.notify();
}

/// Adds the current row to the selection, or takes it out, as a secondary-click does.
fn toggle_current<V: TrackRows>(view: &mut V, cx: &mut Context<V>) {
    view.sync(cx);
    if let Some(current) = view.current() {
        view.selection().toggle(current);
        view.reveal(current);
        cx.notify();
    }
}

/// Moves the current row by `delta` and leaves the selection as it is.
fn move_focus<V: TrackRows>(view: &mut V, delta: isize, cx: &mut Context<V>) {
    view.sync(cx);
    let len = view.len();
    if let Some(to) = view.selection().move_focus(delta, len) {
        view.reveal(to);
        cx.notify();
    }
}

fn seek<V: TrackRows>(view: &V, to: Seek, cx: &mut Context<V>) {
    view.models().commands.send(Command::Seek(to), cx);
}

/// The selected files, when there are any.
fn files<V: TrackRows>(view: &mut V, cx: &Context<V>) -> Option<Vec<PathBuf>> {
    view.sync(cx);
    Some(view.selected_files(cx)).filter(|files| !files.is_empty())
}

/// `element` as a list of rows called `name`: the playlist's keys apply in it, to select rows,
/// to seek, and to edit, move and scan the selected files.
pub(crate) fn keyed<V: TrackRows>(
    element: Stateful<Div>,
    view: &V,
    name: SharedString,
    (window, cx): Drawing<'_, '_, V>,
) -> Stateful<Div> {
    list::keyed(element, view, CONTEXT, name, (window, cx))
        .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
            this.sync(cx);
            let len = this.len();
            this.selection().all(len);
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &SelectNext, _, cx| step(this, 1, false, cx)))
        .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| step(this, -1, false, cx)))
        .on_action(cx.listener(|this, _: &ExtendNext, _, cx| step(this, 1, true, cx)))
        .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| step(this, -1, true, cx)))
        .on_action(cx.listener(|this, _: &ToggleCurrent, _, cx| toggle_current(this, cx)))
        .on_action(cx.listener(|this, _: &FocusNext, _, cx| move_focus(this, 1, cx)))
        .on_action(cx.listener(|this, _: &FocusPrevious, _, cx| move_focus(this, -1, cx)))
        .on_action(cx.listener(|this, _: &SeekForward, _, cx| {
            seek(this, Seek::Forward(SEEK_STEP), cx);
        }))
        .on_action(cx.listener(|this, _: &SeekBack, _, cx| {
            seek(this, Seek::Back(SEEK_STEP), cx);
        }))
        .on_action(cx.listener(|this, _: &EditTags, window, cx| {
            if let Some(files) = files(this, cx) {
                let models = this.models();
                let host = tag_editor::Host {
                    library: &models.library,
                    error: &models.error,
                    commands: &models.commands,
                    jobs: &models.jobs,
                };
                tag_editor::open(files, &host, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &MoveOrRename, window, cx| {
            if let Some(files) = files(this, cx) {
                let models = this.models();
                let host = relocate::Host {
                    library: &models.library,
                    commands: &models.commands,
                    jobs: &models.jobs,
                    fallbacks: &models.fallbacks,
                    format: &models.settings.read(cx).running.files_format.clone().into(),
                    convert: &models.settings.read(cx).running.convert.clone(),
                };
                relocate::open(files, &host, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ScanReplayGain, window, cx| {
            if let Some(files) = files(this, cx) {
                replay_gain::dialog::open(files, this.models(), window, cx);
            }
        }))
}

/// The menu items of a row that every list of rows has, after whatever adds to a playlist.
pub(crate) fn menu_items(menu: PopupMenu) -> PopupMenu {
    menu.menu("Play next", Box::new(PlayNext))
        .menu("Add to queue", Box::new(AddToQueue))
        .menu("Edit tags…", Box::new(EditTags))
        .menu("Move or rename…", Box::new(MoveOrRename))
        .menu("Scan ReplayGain…", Box::new(ScanReplayGain))
}
