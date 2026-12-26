//! The dialog that starts a scan: what will be measured, and the two choices.

use std::path::PathBuf;
use std::sync::Arc;

use aeri_player::{ReplayGainOptions, ReplayGainPlan, Snapshot, UnplannableError};
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    Window, div, px,
};

use super::Scan;
use crate::models::Models;
use crate::presentation::to_be_measured;
use crate::tokens;

const WIDTH: Pixels = px(480.0);

/// Opens the dialog over the files at `paths`, or says in the models' error why it cannot.
pub(crate) fn open(paths: Vec<PathBuf>, models: &Models, window: &mut Window, cx: &mut App) {
    let library = Arc::clone(models.library.read(cx));
    let planned = plan(&library, &paths, ReplayGainOptions::default());
    models.error.update(cx, |error, cx| {
        *error = planned
            .as_ref()
            .err()
            .map(|unplannable| unplannable.to_string().into());
        cx.notify();
    });
    let Ok(planned) = planned else {
        return;
    };
    let scan = models.replay_gain.clone();
    let setup = cx.new(|cx| Setup::new(library, paths, planned, scan, cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        let start = {
            let setup = setup.clone();
            Button::new("start-replay-gain")
                .label("Scan")
                .disabled(setup.read(cx).scan.read(cx).blocked().is_some())
                .on_click(move |_, window, cx| {
                    setup.update(cx, |setup, cx| setup.start(cx));
                    window.close_dialog(cx);
                })
        };
        dialog
            .w(WIDTH)
            .title(Label::new("Scan ReplayGain"))
            .child(setup.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-replay-gain")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(start),
            )
            .on_ok(|_, _, _| false)
    });
}

fn plan(
    library: &Snapshot,
    paths: &[PathBuf],
    options: ReplayGainOptions,
) -> Result<ReplayGainPlan, UnplannableError> {
    ReplayGainPlan::new(library, paths.iter().cloned(), options)
}

/// The choices, and the plan they give.
struct Setup {
    /// The library as it was when the dialog opened: the counts and the scan are of it.
    library: Arc<Snapshot>,
    paths: Vec<PathBuf>,
    options: ReplayGainOptions,
    planned: ReplayGainPlan,
    scan: gpui_kit::Entity<Scan>,
}

impl Setup {
    fn new(
        library: Arc<Snapshot>,
        paths: Vec<PathBuf>,
        planned: ReplayGainPlan,
        scan: gpui_kit::Entity<Scan>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&scan, |_, _, cx| cx.notify()).detach();
        Self {
            library,
            paths,
            options: ReplayGainOptions::default(),
            planned,
            scan,
        }
    }

    fn choose(&mut self, options: ReplayGainOptions, cx: &mut Context<Self>) {
        self.planned = plan(&self.library, &self.paths, options)
            .expect("the same snapshot had every path when the dialog opened");
        self.options = options;
        cx.notify();
    }

    fn start(&self, cx: &mut App) {
        let planned = self.planned.clone();
        self.scan.update(cx, |scan, cx| scan.start(planned, cx));
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = self.options;
        let track_only = Checkbox::new("track-only")
            .label("Track gain only")
            .checked(options.track_only)
            .on_click(cx.listener(move |setup, &track_only, _, cx| {
                let options = ReplayGainOptions {
                    track_only,
                    ..options
                };
                setup.choose(options, cx);
            }));
        let again = Checkbox::new("again")
            .label("Measure again what has values")
            .checked(options.again)
            .on_click(cx.listener(move |setup, &again, _, cx| {
                setup.choose(ReplayGainOptions { again, ..options }, cx);
            }));
        let blocked = self
            .scan
            .read(cx)
            .blocked()
            .map(|why| Label::new(why).text_color(cx.theme().warning));
        div()
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .child(Label::new(to_be_measured(
                self.planned.len(),
                self.planned.albums(),
            )))
            .child(track_only)
            .child(again)
            .children(blocked)
    }
}
