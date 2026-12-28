//! Enter and Escape on a dialog, once for each press.
//!
//! A held key repeats, and GPUI runs a key binding for a repeat as it does for the first press,
//! telling the action nothing. What is here sees every press, so it can tell them apart. The
//! component library decides which Enter confirms a dialog, and a listener around the whole window
//! stops the `Confirm` of a repeat before the dialog sees it. Escape has no binding on a dialog:
//! the listener asks the dialog to cancel, only for the first press.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::{Cancel, Confirm};
use gpui_kit::{
    AnyElement, App, Context, Empty, InteractiveElement as _, IntoElement, KeyBinding, Keystroke,
    NoAction, ParentElement as _, Render, Styled as _, Subscription, Window, div,
};

/// The context the dialog of the component library has.
const CONTEXT: &str = "Dialog";

/// Has a dialog act once for each press, in every window opened from now on.
pub(super) fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(Key::Escape.name(), NoAction, Some(CONTEXT))]);
    Root::register_plugin::<DialogKeys>(cx, DialogKeys::new);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Enter,
    Escape,
}

impl Key {
    const fn name(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Escape => "escape",
        }
    }

    fn of(keystroke: &Keystroke) -> Option<Self> {
        [Self::Enter, Self::Escape]
            .into_iter()
            .find(|key| keystroke.key == key.name())
    }
}

/// Which of the two keys are down in one window.
#[derive(Default)]
struct Held {
    /// Kept from press to release, because a repeat flag is not enough: X11 does not set it,
    /// and sends no release between repeats.
    down: HashSet<Key>,
    /// The key whose press is being dispatched, if it was up before.
    fresh: Option<Key>,
}

impl Held {
    /// Whether what is being dispatched comes from a repeat of `key`.
    fn repeats(&self, key: Key) -> bool {
        self.down.contains(&key) && self.fresh != Some(key)
    }
}

struct DialogKeys {
    held: Rc<RefCell<Held>>,
    _presses: Subscription,
}

impl DialogKeys {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let held: Rc<RefCell<Held>> = Rc::default();
        let presses = Rc::clone(&held);
        let own = window.window_handle();
        // Before any binding, so that a press something else takes is still known to be down.
        let subscription = cx.intercept_keystrokes(move |event, window, _| {
            if window.window_handle() != own {
                return;
            }
            let held = &mut *presses.borrow_mut();
            // macOS sends no release while cmd is down, so a modified press is not kept.
            held.fresh = Key::of(&event.keystroke)
                .filter(|_| !event.keystroke.modifiers.modified())
                .filter(|key| held.down.insert(*key));
        });
        Self {
            held,
            _presses: subscription,
        }
    }
}

impl RootPlugin for DialogKeys {
    fn decorate(
        &self,
        surface: AnyElement,
        _: &Root,
        _: &mut Window,
        _: &mut App,
    ) -> impl IntoElement {
        let [marked, confirmed, pressed, released] = std::array::from_fn(|_| Rc::clone(&self.held));
        div()
            .size_full()
            // A key that was down before the window had it is a repeat from the start.
            .capture_key_down(move |event, _, _| {
                if event.is_held {
                    marked.borrow_mut().fresh = None;
                }
            })
            .capture_action(move |_: &Confirm, window, cx| {
                if confirmed.borrow().repeats(Key::Enter) && window.has_active_dialog(cx) {
                    cx.stop_propagation();
                }
            })
            // Last of all, so that a key something else takes never reaches the dialog.
            .on_key_down(move |event, window, cx| {
                let first = pressed.borrow().fresh == Some(Key::Escape);
                if first && !event.prefer_character_input && window.has_active_dialog(cx) {
                    window.dispatch_action(Box::new(Cancel), cx);
                }
            })
            // First of all, so that no release is missed.
            .capture_key_up(move |event, _, _| {
                if let Some(key) = Key::of(&event.keystroke) {
                    released.borrow_mut().down.remove(&key);
                }
            })
            .child(surface)
    }
}

impl Render for DialogKeys {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
