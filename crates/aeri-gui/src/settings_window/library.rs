//! The page of library folders: each with its tracks, its scans, and the buttons that rescan
//! and remove it.

use std::sync::Arc;

use aeri_player::{Job, JobKind, Stopper};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::setting::{SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Div, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, div,
};

use super::SettingsView;
use crate::folders::{self, Folder, Folders};
use crate::presentation::{JobText, counted, job_text};
use crate::preview::one_line;
use crate::tokens;
use crate::widgets::control;

/// A scan of a folder, or of a directory in it.
#[derive(Clone)]
struct Scan {
    id: u64,
    text: JobText,
    stopper: Option<Stopper>,
}

fn scans(jobs: &[Job], folder: &Folder) -> Vec<Scan> {
    jobs.iter()
        .filter(|job| matches!(&job.kind, JobKind::Scan { root } if root.starts_with(&folder.path)))
        .map(|job| Scan {
            id: job.id.number(),
            text: job_text(job),
            stopper: job.stopper.clone(),
        })
        .collect()
}

impl SettingsView {
    pub(super) fn library_page(&self, cx: &Context<Self>) -> SettingPage {
        let jobs = Arc::clone(self.jobs.read(cx));
        let rows: Vec<(Folder, Vec<Scan>)> = self
            .folders
            .read(cx)
            .rows()
            .iter()
            .map(|folder| (folder.clone(), scans(&jobs, folder)))
            .collect();
        let keywords: Vec<SharedString> = std::iter::once("library folders".into())
            .chain(
                rows.iter()
                    .map(|(folder, _)| folder.path.display().to_string().into()),
            )
            .collect();
        let said = self.folders.read(cx).said();
        let folders = self.folders.clone();
        let item = SettingItem::render(move |_, _, cx| {
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap_3()
                .when_some(said.clone(), |page, said| {
                    page.child(
                        div()
                            .id("folders-notice")
                            .role(Role::Alert)
                            .aria_label("Error")
                            .child(Label::new(said).text_color(cx.theme().danger)),
                    )
                })
                .children(
                    rows.iter()
                        .enumerate()
                        .map(|(at, (folder, scans))| draw(at, folder, scans, &folders, cx)),
                )
                .child(add_button(&folders))
        })
        .keywords(keywords);
        SettingPage::new("Library")
            .resettable(false)
            .description("The folders whose music is in the library.")
            .group(SettingGroup::new().item(item))
    }
}

fn add_button(folders: &Entity<Folders>) -> Div {
    let folders = folders.clone();
    let button = Button::new("add-folder")
        .label("Add folder…")
        .small()
        .on_click(move |_, _, cx| folders::add(&folders, cx));
    div().flex().child(control(button))
}

fn draw(
    at: usize,
    folder: &Folder,
    scans: &[Scan],
    folders: &Entity<Folders>,
    cx: &App,
) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let path = one_line(&folder.path.display().to_string());
    let (rescanning, removing) = (folders.clone(), folders.clone());
    let (rescanned, removed) = (folder.path.clone(), folder.path.clone());
    let rescan = Button::new(("rescan-folder", at))
        .label("Rescan")
        .small()
        .on_click(move |_, _, cx| {
            rescanning.update(cx, |folders, cx| folders.rescan(rescanned.clone(), cx));
        });
    let remove = Button::new(("remove-folder", at))
        .label("Remove")
        .ghost()
        .small()
        .on_click(move |_, _, cx| {
            removing.update(cx, |folders, cx| folders.remove(removed.clone(), cx));
        });
    let line = || div().flex().items_center().gap_2();
    div()
        .id(("library-folder", at))
        .role(Role::Group)
        .aria_label(path.clone())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            line()
                .child(
                    // Cut at the start, so that the folder's own name stays.
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(path).truncate().text_ellipsis_start()),
                )
                .child(slot(format!("rescan-folder-{at}"), rescan))
                .child(slot(format!("remove-folder-{at}"), remove)),
        )
        .child(
            line()
                .text_size(tokens::TEXT_SMALL)
                .text_color(muted)
                .child(Label::new(counted(folder.tracks, "track")))
                .when(folder.absent, |line| {
                    line.child(Label::new("not available").text_color(cx.theme().danger))
                }),
        )
        .children(
            scans
                .iter()
                .enumerate()
                .map(|(at, scan)| draw_scan(at, scan).text_color(muted)),
        )
}

fn draw_scan(at: usize, scan: &Scan) -> Stateful<Div> {
    let JobText {
        what,
        folder,
        count,
    } = scan.text.clone();
    let stop = scan.stopper.clone().map(|stopper| {
        let button = Button::new(("stop-scan", scan.id))
            .label("Stop")
            // A folder may have more than one scan.
            .accessibility_label(format!("Stop scan {}", at + 1))
            .xsmall()
            .on_click(move |_, _, _| stopper.stop());
        slot(format!("stop-scan-{}", scan.id), button)
    });
    let mut said = what.to_string();
    if let Some(folder) = folder {
        said.push_str(&one_line(&folder));
    }
    if let Some(count) = count {
        said.push_str(&count);
    }
    div()
        // Two scans can say the same.
        .id(("scan", scan.id))
        .flex()
        .items_center()
        .gap_2()
        .text_size(tokens::TEXT_SMALL)
        .child(div().flex_1().min_w_0().child(Label::new(said).truncate()))
        .children(stop)
}

/// `button` as a control, which a test finds by `name`.
fn slot(name: String, button: Button) -> Div {
    let slot = control(button);
    #[cfg(test)]
    let slot = gpui_kit::InteractiveElement::debug_selector(slot, || name);
    #[cfg(not(test))]
    drop(name);
    slot
}
