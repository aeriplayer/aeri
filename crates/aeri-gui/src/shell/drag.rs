//! Moving a pane in edit mode: dragged by its frame to an edge of another pane, or onto the tabs
//! of a stack, with where it would land shown on the way. Letting it go anywhere else does
//! nothing.

use aeri_layout::{Onto, Side, move_widget};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Div, DragMoveEvent, InteractiveElement, ParentElement as _,
    Pixels, Point, Stateful, StatefulInteractiveElement as _, Styled as _, div, relative,
};

use super::{Shell, element_id};
use crate::widgets::DragPreview;

/// The frame of the pane at `place` being dragged, whose widget is called `name`.
struct DraggedPane {
    place: Vec<usize>,
    name: &'static str,
}

/// Where the dragged pane would go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Landing {
    /// The place of the pane or tab stack it is over.
    place: Vec<usize>,
    at: At,
}

/// Which part of what is at a [`Landing`]'s place it would go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum At {
    /// An edge of a pane.
    Edge(Side),
    /// The tabs of a stack.
    Tabs,
}

/// The edge of `bounds` that `point` is closest to, by the share of the way across.
fn nearest_side(bounds: Bounds<Pixels>, point: Point<Pixels>) -> Side {
    let across = (point.x - bounds.left()) / bounds.size.width;
    let down = (point.y - bounds.top()) / bounds.size.height;
    let mut nearest = (across, Side::Left);
    for other in [
        (1.0 - across, Side::Right),
        (down, Side::Above),
        (1.0 - down, Side::Below),
    ] {
        if other.0 < nearest.0 {
            nearest = other;
        }
    }
    nearest.1
}

/// What an element that takes a dragged pane draws.
#[derive(Debug, Clone, Copy)]
pub(super) enum Target {
    /// A pane's frame.
    Pane,
    /// The tabs of a stack.
    Tabs,
}

impl Target {
    /// Where `dragged` would go with the pointer at `point` of this, drawn in `bounds` for what
    /// is at `place`: nowhere on the pane it is, or on the tabs of the stack whose page it is.
    fn takes(
        self,
        place: &[usize],
        dragged: &DraggedPane,
        bounds: Bounds<Pixels>,
        point: Point<Pixels>,
    ) -> Option<At> {
        self.accepts(&dragged.place, place).then(|| match self {
            Self::Pane => At::Edge(nearest_side(bounds, point)),
            Self::Tabs => At::Tabs,
        })
    }

    /// Whether the pane at `from` can go to this, drawn for what is at `place`: not onto itself,
    /// nor onto the tabs of the stack whose page it is.
    pub(super) fn accepts(self, from: &[usize], place: &[usize]) -> bool {
        match self {
            Self::Pane => from != place,
            Self::Tabs => from.split_last().map(|(_, holder)| holder) != Some(place),
        }
    }

    /// Where on it a pane can go, as a menu offers it.
    pub(super) const fn places(self) -> &'static [(&'static str, At)] {
        match self {
            Self::Pane => &[
                ("Left", At::Edge(Side::Left)),
                ("Right", At::Edge(Side::Right)),
                ("Above", At::Edge(Side::Above)),
                ("Below", At::Edge(Side::Below)),
            ],
            Self::Tabs => &[("As a tab", At::Tabs)],
        }
    }
}

impl Shell {
    /// Lets `frame`, of the widget called `name` at `place`, be dragged away and have other panes
    /// dropped on its edges.
    pub(super) fn draggable(
        &self,
        frame: Stateful<Div>,
        place: &[usize],
        name: &'static str,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let dragged = DraggedPane {
            place: place.to_vec(),
            name,
        };
        let selector = format!("frame {}", element_id(place));
        let frame = InteractiveElement::debug_selector(frame, || selector);
        let frame = frame.on_drag(dragged, |dragged, _, _, cx| {
            let name = dragged.name;
            cx.new(|_| DragPreview(name.into()))
        });
        self.target(frame, Target::Pane, place, cx)
    }

    /// Lets the tabs `bar` of the stack at `place` have panes dropped on them.
    pub(super) fn page_target(
        &self,
        bar: Stateful<Div>,
        place: &[usize],
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("bar {}", element_id(place));
        let bar = InteractiveElement::debug_selector(bar, || selector);
        self.target(bar, Target::Tabs, place, cx)
    }

    /// Makes `element`, the `target` of what is at `place`, say where a dragged pane over it
    /// would go, and show it.
    fn target(
        &self,
        element: Stateful<Div>,
        target: Target,
        place: &[usize],
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let here = place.to_vec();
        let moved = cx.listener(move |this, event: &DragMoveEvent<DraggedPane>, _, cx| {
            let point = event.event.position;
            let at = event
                .bounds
                .contains(&point)
                .then(|| target.takes(&here, event.drag(cx), event.bounds, point))
                .flatten();
            let landing = match at {
                Some(at) => Some(Landing {
                    place: here.clone(),
                    at,
                }),
                // Only what is here is taken back: another element may have spoken already.
                None if this.landing.as_ref().is_some_and(|held| held.place == here) => None,
                None => return,
            };
            if this.landing != landing {
                this.landing = landing;
                cx.notify();
            }
        });
        let shown = self
            .landing
            .as_ref()
            .filter(|landing| landing.place == place && cx.has_active_drag())
            .map(|landing| {
                let mark = InteractiveElement::debug_selector(div(), || "landing".to_owned())
                    .absolute()
                    .bg(cx.theme().drop_target)
                    .border_1()
                    .border_color(cx.theme().drag_border);
                match landing.at {
                    At::Edge(Side::Left) => mark.top_0().bottom_0().left_0().w(relative(0.5)),
                    At::Edge(Side::Right) => mark.top_0().bottom_0().right_0().w(relative(0.5)),
                    At::Edge(Side::Above) => mark.left_0().right_0().top_0().h(relative(0.5)),
                    At::Edge(Side::Below) => mark.left_0().right_0().bottom_0().h(relative(0.5)),
                    At::Tabs => mark.inset_0(),
                }
            });
        element.on_drag_move(moved).children(shown)
    }

    /// Moves `dragged` to where it was last shown to go, if anywhere.
    fn land(&mut self, dragged: &DraggedPane) {
        let Some(landing) = self.landing.take() else {
            return;
        };
        self.move_pane(
            dragged.place.clone(),
            landing.place,
            landing.at,
            dragged.name,
        );
    }

    /// Moves the pane at `from`, whose widget is called `name`, to `at` of what is at `to`.
    pub(super) fn move_pane(&self, from: Vec<usize>, to: Vec<usize>, at: At, name: &'static str) {
        let onto = match at {
            At::Edge(side) => Onto::Beside(side),
            At::Tabs => Onto::Stack { name },
        };
        self.change(Box::new(move |file| move_widget(file, &from, &to, onto)));
    }

    /// What lets a dragged pane go, to be drawn over the whole layout: wherever a landing is
    /// shown, that is where it moves. A divider hides what is under it from the pointer, so the
    /// frames and tabs themselves would not hear of a pane let go over one.
    pub(super) fn drop_zone(cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .on_drop(cx.listener(|this, dragged: &DraggedPane, _, cx| {
                this.land(dragged);
                cx.notify();
            }))
    }
}

#[cfg(test)]
pub(super) mod tests;
