//! The settings window: the fades, the crossfade, the file name format and the fallback table,
//! each saved to `config.toml` as it is changed, and the library's folders. There is at most
//! one.

use std::sync::Arc;

use aeri_player::{
    ConfigEditError, Job, PlayerError, Settings, SettingsChange, SettingsError, SettingsState,
};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::label::Label;
use gpui_kit::component::setting::{SettingGroup, SettingItem, SettingPage, Settings as Pages};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, Global,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    SharedString, Styled as _, Subscription, WeakEntity, Window, WindowId, div, open_window, px,
    size,
};
use tokio::sync::watch;

use self::notice::{Notice, Save};

use crate::actions::OpenSettings;
use crate::commands::{Answer, Commands};
use crate::folders::Folders;
use crate::models::Models;
use crate::startup::chain;
use crate::tokens;
use crate::widgets;

mod fallbacks;
mod library;
mod notice;

const WIDTH: f32 = 720.0;
/// The width of a number's box with its button, and of what is said under them.
const NUMBER_WIDTH: Pixels = px(180.0);
const HEIGHT: f32 = 440.0;

/// The settings window, if there is one.
enum SettingsWindow {
    /// Asked for, and not there yet: asking again makes no second one.
    Opening,
    Open(AnyWindowHandle, WeakEntity<SettingsView>),
}

impl Global for SettingsWindow {}

/// Makes [`OpenSettings`] open the window over `models`, and a quit save what is being typed in
/// it. Call before the player is set to be released on quit, which this has to come before.
pub(crate) fn install(models: &Models, cx: &mut App) {
    let models = models.clone();
    cx.on_action(move |_: &OpenSettings, cx| {
        let models = models.clone();
        // The window that asks is borrowed while its action runs, and may be this one.
        cx.defer(move |cx| open(&models, cx));
    });
    cx.on_app_quit(|cx| {
        commit(cx);
        std::future::ready(())
    })
    .detach();
}

/// Quits when the window `closed` leaves no window but the settings: they close with the main
/// one, which closes as it did without them.
pub(crate) fn window_closed(cx: &mut App, closed: WindowId) {
    if let Some(SettingsWindow::Open(window, _)) = cx.try_global()
        && window.window_id() == closed
    {
        cx.remove_global::<SettingsWindow>();
    }
    let windows = cx.windows();
    if windows.iter().all(|window| is_open_in(*window, cx)) {
        commit(cx);
        for window in windows {
            if let Err(error) = window.update(cx, |_, window, _| window.remove_window()) {
                tracing::debug!(%error, "the settings window closed by itself");
            }
        }
        cx.quit();
    }
}

/// Whether `window` is the settings window.
pub(crate) fn is_open_in(window: AnyWindowHandle, cx: &App) -> bool {
    matches!(cx.try_global(), Some(SettingsWindow::Open(held, _)) if *held == window)
}

/// Saves what is typed and not yet saved.
fn commit(cx: &mut App) {
    if let Some(SettingsWindow::Open(_, view)) = cx.try_global()
        && let Some(view) = view.upgrade()
    {
        view.update(cx, SettingsView::commit);
    }
}

/// Brings the settings window forward, opening it first when there is none.
fn open(models: &Models, cx: &mut App) {
    let held = match cx.try_global() {
        Some(SettingsWindow::Opening) => return,
        Some(&SettingsWindow::Open(window, _)) => Some(window),
        None => None,
    };
    if let Some(window) = held
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let Some(receiver) = models.commands.settings() else {
        return;
    };
    let options = crate::window_options(size(px(WIDTH), px(HEIGHT)), cx);
    cx.set_global(SettingsWindow::Opening);
    let models = models.clone();
    let opening = open_window(options, cx, move |window, cx| {
        tokens::follow_the_system(window).detach();
        window.set_window_title("aeri settings");
        let view = cx.new(|cx| SettingsView::new(&models, receiver, window, cx));
        cx.set_global(SettingsWindow::Open(
            window.window_handle(),
            view.downgrade(),
        ));
        view
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            tracing::error!("the settings window cannot open: {error:#}");
            cx.update(App::remove_global::<SettingsWindow>);
        }
    })
    .detach();
}

/// A setting the window changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Fade,
    Crossfade,
    FilesFormat,
}

impl Key {
    const ALL: [Self; 3] = [Self::Fade, Self::Crossfade, Self::FilesFormat];

    const fn title(self) -> &'static str {
        match self {
            Self::Fade => "Fade length",
            Self::Crossfade => "Crossfade",
            Self::FilesFormat => "Format for file names",
        }
    }

    const fn about(self) -> &'static str {
        match self {
            Self::Fade => {
                "How long pause, resume, stop, seek and skip take to fade, in milliseconds. \
                 0 cuts."
            }
            Self::Crossfade => {
                "How long a track that ends by itself overlaps the next, in seconds. 0 is \
                 gapless."
            }
            Self::FilesFormat => {
                "Where renamed, moved and copied files go. A / makes a folder. Saved on Enter."
            }
        }
    }

    /// The id of the button that puts it back.
    const fn reset_id(self) -> &'static str {
        match self {
            Self::Fade => "reset-fade",
            Self::Crossfade => "reset-crossfade",
            Self::FilesFormat => "reset-format",
        }
    }

    /// The largest number it takes, for one that is a number. A number is saved as it changes,
    /// text when the user is done with it.
    fn longest(self) -> Option<u16> {
        match self {
            Self::Fade => Some(Settings::LONGEST_FADE_MS),
            Self::Crossfade => Some(Settings::LONGEST_CROSSFADE_SECONDS.into()),
            Self::FilesFormat => None,
        }
    }

    /// What `settings` hold for it, as its box shows it.
    fn text(self, settings: &Settings) -> String {
        match self {
            Self::Fade => settings.fade_ms.to_string(),
            Self::Crossfade => settings.crossfade_seconds.to_string(),
            Self::FilesFormat => settings.files_format.clone(),
        }
    }

    /// The change that `text` asks for, or what is wrong with it.
    fn change(self, text: &str, fallbacks: &Fallbacks) -> Result<SettingsChange, SharedString> {
        let wrong = || {
            let longest = self.longest().unwrap_or_default();
            SharedString::from(format!("A whole number from 0 to {longest}"))
        };
        let number = || {
            text.parse::<u16>()
                .ok()
                .filter(|number| Some(*number) <= self.longest())
                .ok_or_else(wrong)
        };
        match self {
            Self::Fade => number().map(SettingsChange::FadeMs),
            Self::Crossfade => number()
                .and_then(|seconds| u8::try_from(seconds).map_err(|_| wrong()))
                .map(SettingsChange::CrossfadeSeconds),
            Self::FilesFormat => Format::parse(text, fallbacks)
                .map(|_| SettingsChange::FilesFormat(text.to_owned()))
                .map_err(|error| error.to_string().into()),
        }
    }
}

/// What is left to do after a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Nothing: it was saved, or the file is being read again.
    Taken,
    /// It failed, and what was to be saved is for its box to decide on.
    Failed,
}

/// What asked for a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// A box that is done with. One that does not yet stand for the file, before the first
    /// frame or once the file has been found changed, has nothing typed in it to save.
    Typed,
    /// A button, which put something else in the box or took rows away.
    Button,
}

/// The box of one setting.
struct Field {
    input: Entity<InputState>,
    /// What the file is taken to hold. When it holds another thing, it was changed elsewhere,
    /// and the box follows. `None` makes the box follow whatever it holds.
    seen: Option<String>,
    /// The saves not yet answered, while which the box is left alone.
    saving: u32,
    /// Why what is in the box cannot be saved.
    mistake: Option<SharedString>,
    /// What a screen reader is to call the box, as last given to it.
    named: SharedString,
    _events: Subscription,
}

/// What the window draws.
pub(crate) struct SettingsView {
    commands: Commands,
    /// The settings as they are now, which the model that redraws the window may lag behind.
    receiver: watch::Receiver<SettingsState>,
    fallbacks: Fallbacks,
    /// One per [`Key`], in the order of [`Key::ALL`].
    fields: [Field; 3],
    /// The rows of the fallback table.
    table: fallbacks::Rows,
    notice: Notice,
    folders: Entity<Folders>,
    jobs: Entity<Arc<[Job]>>,
    focus: FocusHandle,
    _observed: [Subscription; 4],
}

impl SettingsView {
    fn new(
        models: &Models,
        receiver: watch::Receiver<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = Key::ALL.map(|key| Self::field(key, window, cx));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let observed = [
            cx.observe(&models.settings, |_, _, cx| cx.notify()),
            cx.observe(&models.folders, |_, _, cx| cx.notify()),
            cx.observe(&models.jobs, |_, _, cx| cx.notify()),
            // The file may have been changed while the window was away.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.reload(cx);
                }
            }),
        ];
        // Closing the window saves what was typed, as leaving the box does.
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, Self::commit);
            }
            true
        });
        let this = Self {
            commands: models.commands.clone(),
            receiver,
            fallbacks: models.fallbacks.clone(),
            fields,
            table: fallbacks::Rows::default(),
            notice: Notice::default(),
            folders: models.folders.clone(),
            jobs: models.jobs.clone(),
            focus,
            _observed: observed,
        };
        this.reload(cx);
        this
    }

    fn field(key: Key, window: &mut Window, cx: &mut Context<Self>) -> Field {
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx);
            match key.longest() {
                Some(longest) => input.step(1.0).min(0.0).max(f64::from(longest)),
                None => input,
            }
        });
        let events = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.typed(key, cx),
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.save(key, Cause::Typed, cx);
            }
            InputEvent::Focus => {}
        });
        Field {
            input,
            seen: None,
            saving: 0,
            mistake: None,
            named: SharedString::default(),
            _events: events,
        }
    }

    fn reload(&self, cx: &App) {
        self.commands.reload_settings(cx).detach();
    }

    /// Saves what is typed and not yet saved.
    fn commit(&mut self, cx: &mut Context<Self>) {
        self.save(Key::FilesFormat, Cause::Typed, cx);
        self.commit_table(cx);
    }

    /// Shows what is wrong with the box of `key` as it is typed in, and saves a number.
    fn typed(&mut self, key: Key, cx: &mut Context<Self>) {
        let text = self.fields[key as usize].input.read(cx).value();
        self.fields[key as usize].mistake = key.change(&text, &self.fallbacks).err();
        if key.longest().is_some() {
            self.save(key, Cause::Typed, cx);
        }
        cx.notify();
    }

    /// Saves what the box of `key` holds, if it is valid and not what the file has.
    fn save(&mut self, key: Key, cause: Cause, cx: &Context<Self>) {
        if self.receiver.borrow().problem.is_some() {
            return;
        }
        let field = &mut self.fields[key as usize];
        if cause == Cause::Typed && field.seen.is_none() {
            return;
        }
        let text = field.input.read(cx).value().to_string();
        if field.seen.as_ref() == Some(&text) {
            return;
        }
        let Ok(change) = key.change(&text, &self.fallbacks) else {
            return;
        };
        field.seen = Some(text);
        field.saving += 1;
        let save = self.notice.ask();
        let answer = self.commands.change_setting(change, cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // A window that has closed has nobody to tell; the player logs what failed.
            drop(this.update(cx, |this, cx| this.saved(key, save, answer, cx)));
        })
        .detach();
    }

    fn saved(&mut self, key: Key, save: Save, answer: Answer<()>, cx: &mut Context<Self>) {
        let file = key.text(&self.receiver.borrow().saved);
        self.fields[key as usize].saving -= 1;
        if self.report(save, answer, cx) == Outcome::Failed {
            // A number goes back to the file's; text stays, to be saved again.
            self.fields[key as usize].seen = key.longest().is_none().then_some(file);
        }
        cx.notify();
    }

    /// Says how `save` went. A file found changed is read again, and everything follows it.
    fn report(&mut self, save: Save, answer: Answer<()>, cx: &App) -> Outcome {
        match answer {
            Some(Ok(())) => self.notice.succeeded(save),
            Some(Err(PlayerError::SettingsNotSaved(ConfigEditError::Changed { .. }))) => {
                self.notice.failed(
                    save,
                    "config.toml was changed outside aeri, so your change was not saved. These \
                     are the values in the file."
                        .into(),
                );
                for field in &mut self.fields {
                    field.seen = None;
                }
                self.table.seen = None;
                self.reload(cx);
            }
            Some(Err(error)) => {
                self.notice
                    .failed(save, format!("Not saved: {}", chain(&error)).into());
                return Outcome::Failed;
            }
            None => {}
        }
        Outcome::Taken
    }

    /// Puts in each box what the file has, where that is new.
    fn follow(&mut self, saved: &Settings, window: &mut Window, cx: &mut Context<Self>) {
        for (key, field) in Key::ALL.into_iter().zip(&mut self.fields) {
            let text = key.text(saved);
            if field.saving == 0 && field.seen.as_ref() != Some(&text) {
                field.mistake = None;
                field.seen = Some(text.clone());
                field
                    .input
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
    }

    /// Names each box by its title, and by what is wrong in it: it has no description a screen
    /// reader would read.
    fn name_boxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (key, field) in Key::ALL.into_iter().zip(&mut self.fields) {
            let name = field.mistake.as_ref().map_or_else(
                || key.title().into(),
                |mistake| SharedString::from(format!("{}: {mistake}", key.title())),
            );
            if field.named != name {
                field.named = name.clone();
                // A number box hands on no name to the box inside it, which falls back to
                // its placeholder. That shows only while the box is empty.
                field
                    .input
                    .update(cx, |input, cx| input.set_placeholder(name, window, cx));
            }
        }
    }

    /// Puts `key` back to what a new file holds.
    fn reset(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let default = key.text(&Settings::default());
        let field = &mut self.fields[key as usize];
        field.mistake = None;
        field
            .input
            .update(cx, |input, cx| input.set_value(default, window, cx));
        self.save(key, Cause::Button, cx);
        cx.notify();
    }

    /// The setting `key`: its title, what it does, its box, and what is wrong in that. Drawn
    /// here, because the library gives a title and a description no role.
    fn item(&self, key: Key, state: &SettingsState, cx: &Context<Self>) -> SettingItem {
        let field = &self.fields[key as usize];
        let at_default = {
            let default = key.text(&Settings::default());
            key.text(&state.saved) == default && *field.input.read(cx).value() == default
        };
        let (input, mistake) = (field.input.clone(), field.mistake.clone());
        let named = field.named.clone();
        let disabled = state.problem.is_some();
        let view = cx.weak_entity();
        SettingItem::render(move |_, _, cx| {
            let reset = view.clone();
            let reset = Button::new(key.reset_id())
                .icon(IconName::Undo2)
                .accessibility_label(format!("Put back {} to the default", key.title()))
                .ghost()
                .small()
                .tooltip("Put back to the default")
                .disabled(disabled || at_default)
                .on_click(move |_, window, cx| {
                    // Gone only with the window that drew the button.
                    drop(reset.update(cx, |view, cx| view.reset(key, window, cx)));
                });
            let control = if key.longest().is_some() {
                div().w_32().child(
                    NumberInput::new(&input)
                        .accessibility_label(named.clone())
                        .disabled(disabled),
                )
            } else {
                div().flex_1().child(
                    Input::new(&input)
                        .aria_label(named.clone())
                        .disabled(disabled),
                )
            };
            let heading = div()
                .flex()
                .flex_col()
                .text_sm()
                .child(Label::new(key.title()))
                .child(Label::new(key.about()).text_color(cx.theme().muted_foreground));
            let boxed = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(control)
                        .child(widgets::control(reset)),
                )
                .when_some(mistake.clone(), |column, mistake| {
                    column.child(Label::new(mistake).text_color(cx.theme().danger))
                });
            let item = div().flex().w_full().gap_3();
            match key.longest() {
                // A number sits beside its title, so what is said under it has to wrap.
                Some(_) => item
                    .items_center()
                    .justify_between()
                    .child(heading.flex_1().max_w_3_5())
                    .child(boxed.w(NUMBER_WIDTH)),
                None => item.flex_col().child(heading).child(boxed.w_full()),
            }
        })
        .keywords([key.title(), key.about()])
    }

    /// What to say of a file that cannot be used.
    fn problem(problem: &SettingsError) -> SharedString {
        format!(
            "{}\n\nNothing can be changed until the file is fixed; aeri reads it again when this \
             window is brought forward. A deleted file is written anew only when aeri is next \
             started.",
            chain(problem)
        )
        .into()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.receiver.borrow().clone();
        self.follow(&state.saved, window, cx);
        self.follow_table(&state.saved.fallbacks, window, cx);
        self.name_boxes(window, cx);
        let [fade, crossfade, format] = Key::ALL.map(|key| self.item(key, &state, cx));
        let pages = Pages::new("settings").sidebar_width(px(180.0)).pages([
            SettingPage::new("Playback")
                .resettable(false)
                .group(SettingGroup::new().items([fade, crossfade])),
            SettingPage::new("Files")
                .resettable(false)
                .group(SettingGroup::new().item(format)),
            self.table_page(&state, cx),
            self.library_page(cx),
        ]);
        let problem = state.problem.as_deref().map(Self::problem);
        let banner = |id: &'static str, text: SharedString, cx: &App| {
            div()
                .id(id)
                .flex_none()
                .p(tokens::SPACE_3)
                .border_b_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().danger)
                .child(Label::new(text))
        };
        let focus = self.focus.clone();
        div()
            .id("settings-window")
            .size_full()
            .flex()
            .flex_col()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&focus, cx);
                }
            })
            .children(problem.map(|text| banner("settings-problem", text, cx)))
            .children(
                self.notice
                    .said()
                    .cloned()
                    .map(|text| banner("settings-notice", text, cx)),
            )
            // Around all of the pages, and not in `widgets::control`: the component library
            // draws their list, which takes Space and Enter itself.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .key_context(crate::keys::CONTROL_CONTEXT)
                    .child(pages),
            )
    }
}

#[cfg(test)]
mod tests;
