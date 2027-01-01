//! The window that says why aeri could not start, and nothing else.

use crate::tokens;
use crate::widgets::reading::Reading;
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
};

/// Why aeri could not start: a headline, and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) headline: String,
    pub(crate) detail: String,
}

impl Failure {
    pub(crate) fn new(headline: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            headline: headline.into(),
            detail: detail.into(),
        }
    }
}

pub(crate) struct FailureView {
    failure: Failure,
    reading: Reading,
}

impl FailureView {
    /// The view of `failure`, with the focus, so that its keys scroll it from the start.
    pub(crate) fn new(failure: Failure, window: &mut Window, cx: &mut App) -> Self {
        let reading = Reading::new(cx);
        reading.focus(window, cx);
        Self { failure, reading }
    }
}

impl Render for FailureView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = div()
            // What could not be opened may be a long list.
            .id("failure")
            .role(Role::Alert)
            .aria_label(self.failure.headline.clone())
            .size_full()
            .p(tokens::SPACE_4)
            .flex()
            .flex_col()
            .gap(tokens::SPACE_3)
            .child(Label::new(self.failure.headline.clone()).id("failure-headline"))
            .child(Label::new(self.failure.detail.clone()).id("failure-detail"));
        self.reading.keyed(text).test_support()
    }
}
