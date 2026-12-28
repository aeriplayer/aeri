//! The window that says why aeri could not start, and nothing else.

use crate::tokens;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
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

pub(crate) struct FailureView(pub(crate) Failure);

impl Render for FailureView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            // What could not be opened may be a long list.
            .id("failure")
            .overflow_y_scroll()
            .size_full()
            .p(tokens::SPACE_4)
            .flex()
            .flex_col()
            .gap(tokens::SPACE_3)
            .child(SharedString::from(self.0.headline.clone()))
            .child(SharedString::from(self.0.detail.clone()))
    }
}
