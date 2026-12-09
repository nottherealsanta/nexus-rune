//! The shared footer row for Rune's dialogs: a key hint on the left and the action buttons on
//! the right, in the kit dialog's own 16 point band (which supplies the inset and divider).
//!
//! Every dialog with a footer uses this so the hint and buttons share one baseline and one
//! horizontal inset with the body, instead of each dialog inventing its own padding.

use rune::{El, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::theme::Tokens;
use crate::ui::META;

/// A dialog footer: `hint` (the keyboard summary) on the left, `actions` right-aligned.
///
/// The kit's footer band already pads 16 points horizontally, so this row adds none; the small
/// negative vertical margin tightens the band without changing the body inset.
pub fn bar(t: &Tokens, hint: Option<&str>, actions: Vec<El>) -> El {
    let left = match hint {
        Some(hint) => text(hint.to_owned())
            .font(META)
            .color(t.muted)
            .truncate()
            .shrink()
            .min_w(0.0),
        None => el().grow(1.0),
    };
    with_left(left, actions)
}

/// A footer with a custom left element (a ticket, a timestamp, a count) and right-aligned
/// actions.
pub fn with_left(left: El, actions: Vec<El>) -> El {
    let mut right = row()
        .gap(8.0)
        .items_center()
        .justify_end()
        .flex_wrap()
        .shrink();
    for action in actions {
        right = right.child(action.tab_always(true));
    }
    row()
        .w_full()
        .gap(12.0)
        .items_center()
        .justify_between()
        .my(-4.0)
        .child(left)
        .child(right)
}

/// A footer action button: the compact size every dialog footer uses.
pub fn button(label: impl Into<String>, variant: ButtonVariant) -> Button {
    Button::new(label).variant(variant).control_size(ControlSize::Small)
}

/// A footer with actions only (confirmations and forms): no hint, buttons on the right.
pub fn actions(t: &Tokens, actions: Vec<El>) -> El {
    bar(t, None, actions)
}

/// A footer with a hint only (read-only or navigable lists).
pub fn hint(t: &Tokens, hint: &str) -> El {
    bar(t, Some(hint), Vec::new())
}
