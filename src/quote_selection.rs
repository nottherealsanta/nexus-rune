//! Quote selected timeline text into the composer (`timeline.quote_selection`, Rune desktop/web).
//!
//! The timeline scroller hears the finished selection with `El::on_selection_change`; only a
//! small piece of state is kept (that there is one, and which session/group it came from). The
//! button is placed over the selection's line boxes from `Cx::selection_rects`, reading them only
//! once a finished selection is shown so a drag never rebuilds the timeline.

use rune::{El, SelectionChange, Tx, el, text};

use crate::app::State;
use crate::theme::Tokens;

/// The quote button's size in window points.
pub const BUTTON: [f32; 2] = [26.0, 26.0];
/// Gap between the button and the selected line.
pub const GAP: f32 = 6.0;
/// Inset from the timeline viewport edges.
pub const INSET: f32 = 4.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub session: String,
    pub group: u32,
    /// The timeline scroller's key (`timeline` or `timeline-<group>`), for its viewport rect.
    pub view: String,
}

#[derive(Default)]
pub struct QuoteSelection {
    /// A finished selection inside a timeline whose session has a usable composer.
    pub target: Option<Target>,
    /// A press is still making the selection: no button.
    pub dragging: bool,
}

/// Where the button sits over the selection's line boxes `rects` (window points, reading order)
/// inside timeline viewport `viewport` (`[x, y, w, h]`), or `None` when none is visible or there is
/// no room that leaves the selected text uncovered.
pub fn place(rects: &[[f32; 4]], viewport: [f32; 4], button: [f32; 2]) -> Option<[f32; 4]> {
    let [vx, vy, vw, vh] = viewport;
    let [bw, bh] = button;
    if vw < bw || vh <= 0.0 || bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    let bottom = vy + vh;
    let visible = |r: &&[f32; 4]| r[2] > 0.0 && r[3] > 0.0 && r[1] + r[3] > vy + 0.5 && r[1] < bottom - 0.5;
    let first = rects.iter().filter(visible).next()?;
    let last = rects.iter().filter(visible).next_back()?;
    let min_x = vx;
    let max_x = (vx + vw - INSET - bw).max(vx);
    let x = (first[0] + first[2] - bw).clamp(min_x, max_x);
    let min_y = vy + INSET;
    let max_y = bottom - INSET - bh;
    if max_y < min_y {
        return None;
    }
    let above = first[1] - GAP - bh;
    let y = if above >= min_y {
        above
    } else {
        let below = last[1] + last[3] + GAP;
        if below > max_y {
            return None;
        }
        below
    };
    Some([x, y, bw, bh])
}

/// Whether the session has a composer that can receive the quote.
pub fn composer_usable(s: &State, session: &str) -> bool {
    !s.is_phone()
        && s.model.sessions.contains_key(session)
        && !s.model.is_archived_manager(session)
}

fn target_usable(s: &State, target: &Target) -> bool {
    if !composer_usable(s, &target.session) {
        return false;
    }
    match s.layout.group(target.group).and_then(|g| g.active_tab()) {
        Some(crate::layout::Tab::Session(root)) => crate::app::tab_session(s, target.group, root) == target.session,
        _ => false,
    }
}

/// Whether a finished timeline selection is available to quote.
pub fn has_selection(s: &State) -> bool {
    !s.quote.dragging && s.quote.target.as_ref().is_some_and(|t| target_usable(s, t))
}

/// The timeline scroller heard a selection change inside `view` for `session`/`group`.
pub fn timeline_changed(s: &mut State, change: &SelectionChange, session: Option<&str>, group: u32, view: &str, tx: &mut Tx) {
    let dragging = change.dragging();
    let next = if dragging {
        None
    } else if change.selection().is_some() {
        session
            .filter(|id| composer_usable(s, id))
            .map(|id| Target { session: id.to_owned(), group, view: view.to_owned() })
    } else {
        None
    };
    let target_changed = s.quote.target != next;
    let dragging_changed = s.quote.dragging != dragging;
    s.quote.target = next;
    s.quote.dragging = dragging;
    if !target_changed && !dragging_changed {
        tx.live_only();
    }
}

pub fn clear(s: &mut State) {
    s.quote.target = None;
    s.quote.dragging = false;
}

/// Whether the palette should open without moving focus to its search field, so the selection
/// stays; the palette edits its query from `app::on_key` while unfocused.
pub fn keep_selection_for_palette(s: &State, tx: &Tx) -> bool {
    has_selection(s) && tx.text_selection().is_some()
}

/// Activate the selection's group and session. Returns false when the target is gone.
fn activate_target(s: &mut State, target: &Target) -> bool {
    let Some(group) = s.layout.group(target.group) else { return false };
    let tab = group.tabs.iter().position(|tab| match tab {
        crate::layout::Tab::Session(root) => crate::app::tab_session(s, target.group, root) == target.session,
        _ => false,
    });
    let Some(tab) = tab else { return false };
    if s.layout.focus_id() != target.group || s.layout.group(target.group).and_then(|g| g.active).map_or(true, |a| a != tab) {
        crate::layout::activate(s, target.group, tab);
    }
    if s.model.selected() != Some(target.session.as_str()) {
        crate::layout::focus_group(s, target.group);
    }
    s.layout.focus_id() == target.group && s.model.selected() == Some(target.session.as_str())
}

/// Quote the selected timeline text into its session's composer (button, shortcut and palette).
pub fn quote(s: &mut State, tx: &mut Tx) {
    let Some(target) = s.quote.target.clone().filter(|t| target_usable(s, t)) else { return };
    let Some(selection) = tx.text_selection().cloned() else {
        clear(s);
        return;
    };
    if selection.truncated() {
        s.notice = Some("Selection is too long to quote. Select a smaller part.".into());
        return;
    }
    if crate::compose::quote_block(selection.text()).is_none() {
        clear(s);
        return;
    }
    if !activate_target(s, &target) {
        clear(s);
        return;
    }
    if !crate::compose::append_quote(s, selection.text()) {
        clear(s);
        return;
    }
    clear(s);
    tx.clear_text_selection();
    tx.focus("composer", true);
}

/// Whether a dialog, palette, menu or other overlay hides the button.
pub fn blocked(s: &State) -> bool {
    s.palette.is_some() || s.quick_open.is_some() || s.switcher.is_some() || s.turn_picker.is_some()
        || s.picker.is_some() || s.inspector.is_some() || s.projects_overview.is_some() || s.resources.open
        || s.row_menu.is_some() || s.timeline_menu.is_some() || s.link_menu.is_some() || s.usage_open
        || s.onboarding.open || s.image_edit.is_some() || s.btw.is_some() || s.automations.open
        || s.scheduled.open || s.scheduled_sidebar.menu.is_some() || s.scheduled_sidebar.confirm.is_some()
        || s.recorder.open || s.worktree_info.is_some() || s.context_detail.is_some()
        || s.text_detail.is_some() || s.subagent_done.is_some() || s.manager_ui.context.is_some()
        || s.manager_ui.card.is_some() || s.manager_ui.menu_open || s.alerts.detail.is_some()
        || s.retry_detail.is_some() || s.confirm.is_some() || s.rename.is_some()
        || s.provider_detail.is_some() || s.history_search.is_some() || s.editor.goto.is_some() || s.editor.find.is_some()
}

/// The floating quote button, pushed to the root overlay layer.
pub fn overlay(s: &State, cx: &mut rune::Cx<State>, t: &Tokens, layer: &mut Vec<El>) {
    if s.quote.dragging || blocked(s) || !has_selection(s) {
        return;
    }
    let Some(target) = s.quote.target.as_ref() else { return };
    let Some(view) = cx.layout(&target.view) else { return };
    let rects = cx.selection_rects();
    let Some(rect) = place(&rects, view, BUTTON) else { return };
    let label = format!("Quote in composer ({})", crate::commands::key_label("cmd+shift+."));
    let button = el().key("quote-selection-button").absolute(rect[0], rect[1]).size(rect[2], rect[3]).center()
        .radius(4.0).fill(t.raised).border(1.0, t.border).hover_fill(t.hover)
        .role("button").label(label.clone()).help(label).keeps_text_selection()
        .child(text("\u{201C}").font(rune::TextStyle::new(18.0, 600.0).lh(18.0)).color(t.text).a11y_hidden())
        .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "timeline.quote_selection", tx));
    layer.push(button);
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: [f32; 4] = [0.0, 0.0, 600.0, 400.0];
    const B: [f32; 2] = [26.0, 26.0];

    #[test]
    fn place_above_aligns_with_the_first_visible_line_right_end() {
        let rects = [[100.0, 100.0, 200.0, 20.0], [100.0, 130.0, 300.0, 20.0]];
        let got = place(&rects, VIEW, B).unwrap();
        assert_eq!(got, [274.0, 68.0, 26.0, 26.0]);
        assert_eq!(got[0] + got[2], 300.0, "right edge matches the first line");
    }

    #[test]
    fn no_room_above_places_below_the_last_visible_line() {
        let rects = [[100.0, 10.0, 200.0, 20.0], [100.0, 40.0, 300.0, 20.0]];
        let got = place(&rects, VIEW, B).unwrap();
        assert_eq!(got, [274.0, 66.0, 26.0, 26.0]);
    }

    #[test]
    fn partly_scrolled_uses_only_visible_lines() {
        let view = [0.0, 100.0, 600.0, 300.0];
        let rects = [
            [100.0, 50.0, 200.0, 20.0],
            [100.0, 130.0, 300.0, 20.0],
            [100.0, 160.0, 250.0, 20.0],
        ];
        let got = place(&rects, view, B).unwrap();
        assert_eq!(got, [374.0, 186.0, 26.0, 26.0], "first visible line ends at 400, goes below since 130-32 is in the inset");
    }

    #[test]
    fn fully_out_of_view_has_no_button() {
        let view = [0.0, 100.0, 600.0, 300.0];
        assert_eq!(place(&[[100.0, 20.0, 200.0, 20.0]], view, B), None);
        assert_eq!(place(&[[100.0, 430.0, 200.0, 20.0]], view, B), None);
        assert_eq!(place(&[], view, B), None);
    }

    #[test]
    fn narrow_window_keeps_the_button_inside_the_timeline() {
        let view = [10.0, 0.0, 50.0, 200.0];
        let got = place(&[[10.0, 60.0, 200.0, 20.0]], view, B).unwrap();
        assert_eq!(got[0], 10.0 + 50.0 - INSET - 26.0);
        assert!(got[0] >= view[0] && got[0] + got[2] <= view[0] + view[2]);
        assert_eq!(place(&[[10.0, 60.0, 200.0, 20.0]], [10.0, 0.0, 20.0, 200.0], B), None);
    }

    #[test]
    fn no_room_above_or_below_hides_rather_than_covering_text() {
        let view = [0.0, 0.0, 600.0, 40.0];
        let rects = [[100.0, 0.0, 300.0, 20.0], [100.0, 20.0, 300.0, 20.0]];
        assert_eq!(place(&rects, view, B), None);
    }
}
