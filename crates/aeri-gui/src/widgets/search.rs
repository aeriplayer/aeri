//! `search`: a query typed as a search, and saved as an autoplaylist. A query that does not
//! parse changes nothing and shows where it goes wrong.

use std::ops::Range;

use aeri_script::{Fallbacks, ParseError, Query};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::browse::{Browse, Part, saved_query};
use crate::commands::{Command, Commands, NEW_AUTOPLAYLIST};
use crate::models::{Models, Request};
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};
use crate::widgets::control;

/// Why what was typed is not a query, and which part of it.
struct Failure {
    bad: SharedString,
    message: SharedString,
}

impl Failure {
    /// What a screen reader calls it; a sighted user reads the part underlined, in red.
    fn spoken(&self) -> String {
        if self.bad.is_empty() {
            format!("Search error: {}", self.message)
        } else {
            format!("Search error at `{}`: {}", self.bad, self.message)
        }
    }

    fn of(text: &str, error: &ParseError) -> Self {
        let Range { start, end } = error.span.clone();
        Self {
            bad: text.get(start..end).unwrap_or_default().to_owned().into(),
            message: error.kind.to_string().into(),
        }
    }
}

pub(crate) struct Search {
    pub(crate) input: Entity<InputState>,
    browse: Entity<Browse>,
    commands: Commands,
    fallbacks: Fallbacks,
    failure: Option<Failure>,
}

impl Widget for Search {
    const ID: &'static str = "search";
    const NAME: &'static str = "Search";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search the library"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.typed(&text, cx);
            }
        })
        .detach();
        cx.observe_in(&models.requests, window, |this, requests, window, cx| {
            if requests.read(cx).0 == Some(Request::FocusSearch) {
                this.input.update(cx, |input, cx| input.focus(window, cx));
            }
        })
        .detach();
        Self {
            input,
            browse: models.browse.clone(),
            commands: models.commands.clone(),
            fallbacks: models.fallbacks.clone(),
            failure: None,
        }
    }
}

impl Search {
    /// Makes `text` the search, when it is a query; nothing typed is no search.
    fn typed(&mut self, text: &str, cx: &mut Context<Self>) {
        let part = Part::Search(cx.entity_id());
        if text.trim().is_empty() {
            self.failure = None;
            self.browse
                .update(cx, |browse, cx| browse.set(part, None, cx));
        } else {
            match Query::parse(text, &self.fallbacks) {
                Ok(query) => {
                    self.failure = None;
                    self.browse
                        .update(cx, |browse, cx| browse.set(part, Some(query), cx));
                }
                Err(error) => self.failure = Some(Failure::of(text, &error)),
            }
        }
        cx.notify();
    }

    /// Makes an autoplaylist of what is typed, or says why it cannot be one.
    fn save(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        match saved_query(&text, &self.fallbacks) {
            Ok(query) => self.commands.send(
                Command::CreateAutoplaylist {
                    name: NEW_AUTOPLAYLIST.to_owned(),
                    query,
                },
                cx,
            ),
            Err(error) => {
                self.failure = Some(Failure::of(&text, &error));
                cx.notify();
            }
        }
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let empty = self.input.read(cx).value().trim().is_empty();
        let save = div().flex_none();
        #[cfg(test)]
        let save =
            gpui_kit::InteractiveElement::debug_selector(save, || "save-autoplaylist".to_owned());
        let save = save.child(control(
            Button::new("save-autoplaylist")
                .label("Save")
                .tooltip("Save as autoplaylist")
                .disabled(empty)
                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
        ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .p(tokens::SPACE_2)
            .child(
                div()
                    .flex()
                    .gap(tokens::SPACE_2)
                    .child(div().flex_1().child(Input::new(&self.input)))
                    .child(save),
            )
            .when_some(self.failure.as_ref(), |column, failure| {
                column.child(
                    div()
                        .id("search-error")
                        .role(Role::Alert)
                        .aria_label(failure.spoken())
                        .flex()
                        .gap(tokens::SPACE_2)
                        .text_size(tokens::TEXT_SMALL)
                        .text_color(danger)
                        .child(div().underline().child(failure.bad.clone()))
                        .child(failure.message.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests;
