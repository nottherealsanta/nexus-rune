//! The terminal tab's view: a toolbar (name and status, rename, control, copy) over the screen, drawn as
//! one monospace text row per terminal row with colour spans (`terminal::lines`).

use rune::{El, TextStyle, Tx, col, el, row, text};
use rune_kit::{FindBar, Kit, TextInput};

use crate::app::State;
use crate::icons as ic;
use crate::terminal::{self, key_of};
use crate::theme::Tokens;
use crate::ui::{BASE, META};

pub const TERMINAL_FONT: TextStyle = TextStyle::new(14.0, 400.0).lh(18.0).mono();
/// One cell: the line is 18 pt; the width is measured from the drawn font (`Terms::cell_w`).
pub const CELL_H: f32 = 18.0;
const PROBE: usize = 100;
const PAD: f32 = 8.0;

/// The cell width from the laid-out probe row, or `None` before text is measured.
pub fn cell_from_probe(width: f32) -> Option<f32> {
    let cell = width / PROBE as f32;
    (cell > 1.0).then_some(cell)
}

/// Columns that fit the pane at `cell_w`, matching the terminal's minimum of two.
pub fn cols_for(width: f32, cell_w: f32) -> u16 {
    ((width - 2.0 * PAD) / cell_w).floor().max(2.0) as u16
}

/// Rows that fit the pane, matching the terminal's minimum of two.
pub fn rows_for(height: f32) -> u16 {
    ((height - PAD) / CELL_H).floor().max(2.0) as u16
}

fn button(label: &'static str, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .child(text(label).font(META).color(t.secondary))
}

fn icon_button(i: &'static rune::Icon, label: &'static str, t: &Tokens) -> El {
    el().size(24.0, 24.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .child(rune::icon(i, 14.0).color(t.muted))
}

/// The toolbar's status texts: a notice and an error together (NSH's terminal banners), then the
/// read-only hint.
pub fn banners(term: &crate::terminal::Term, t: &Tokens) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(notice) = &term.notice { out.push(text(notice.clone()).font(META).color(t.warning).truncate().shrink().min_w(0.0).max_w(260.0).key("terminal-notice")); }
    if let Some(error) = &term.error { out.push(text(error.clone()).font(META).color(t.error).truncate().shrink().min_w(0.0).max_w(260.0).key("terminal-error")); }
    if term.running() && term.live && !term.controlled {
        out.push(text("Read-only. Take control to type.").font(META).color(t.warning).truncate().shrink().min_w(0.0).max_w(260.0).key("note"));
    }
    out
}

/// The terminal's find bar: Nexus's shared FindBar chrome, with its match count and the same
/// Enter / Shift+Enter / Esc keys as the file find bar.
fn find_bar(s: &State, id: &str, k: &Kit, t: &Tokens) -> Option<El> {
    let term = s.terms.items.get(id)?;
    let field = term.find.as_ref()?;
    let view = term.screen.snapshot().find.as_ref();
    let total = view.map_or(0, |v| v.total);
    let current = view.and_then(|v| v.selected);
    let status = if field.text.is_empty() {
        String::new()
    } else if total == 0 {
        "No matches".to_owned()
    } else {
        match current {
            Some(i) => format!("{} of {total}", i + 1),
            None => format!("{total} {}", if total == 1 { "match" } else { "matches" }),
        }
    };
    let (eid, cid, sid, xid) = (id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned());
    let bar = FindBar::new(field)
        .input_key(format!("term-find-{id}-input"))
        .autofocus()
        .matches(current, total)
        .status_text(status)
        .next_shortcut("enter")
        .previous_shortcut("shift+enter")
        .close_shortcut("esc")
        .on_edit(move |s: &mut State| s.terms.items.get_mut(&eid).and_then(|t| t.find.as_mut()).expect("terminal find open"))
        .on_change(move |s: &mut State, _| terminal::find_changed(s, &cid))
        .on_step(move |s: &mut State, forward, _| terminal::find_step(s, &sid, forward))
        .on_close(move |s: &mut State, tx: &mut Tx| terminal::close_find(s, &xid, tx))
        .build(k);
    Some(
        col().key("terminal-find").w_full().px(12.0).py(6.0).gap(4.0)
            .fill(t.sidebar)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
            .child(bar),
    )
}

pub fn view(s: &State, id: &str, k: &Kit, t: &Tokens, dark: bool) -> El {
    let Some(term) = s.terms.items.get(id) else {
        return col().grow(1.0).w_full().items_center().justify_center().child(text("Opening terminal...").font(BASE).color(t.muted));
    };
    let key = key_of(id);
    let focused = term.focused;

    let status = if term.running() { String::new() } else { format!("  {}", term.status) };
    let mut bar = row().key("bar").w_full().min_h(36.0).px(12.0).gap(4.0).center_y().fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    match &term.rename {
        Some(edit) => {
            let (sid, sid2, sid3, cid) = (id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned());
            bar = bar.child(TextInput::new(edit).label("Terminal name").text_style(BASE)
                .on_edit(move |s: &mut State| s.terms.items.get_mut(&sid).and_then(|t| t.rename.as_mut()).expect("rename open"))
                .on_submit(move |s: &mut State, _| terminal::commit_rename(s, &sid2))
                .build(k).key(format!("{key}-rename")).grow(1.0).min_w(0.0));
            bar = bar.child(button("[Rename]", t).key("rename-ok").on_press(move |s: &mut State| terminal::commit_rename(s, &sid3)));
            bar = bar.child(button("[Cancel]", t).key("rename-cancel").on_press(move |s: &mut State| terminal::cancel_rename(s, &cid)));
        }
        None => {
            bar = bar.child(el().grow(1.0).min_w(0.0));
            if !status.trim().is_empty() {
                bar = bar.child(text(status.trim().to_owned()).font(META).color(t.secondary).truncate().shrink().min_w(0.0).key("status"));
            }
        }
    }
    // NSH shows a notice and an error together; both stay on the toolbar line so the PTY's size is unchanged.
    for banner in banners(term, t) { bar = bar.child(banner); }
    let (rid, cid, yid) = (id.to_owned(), id.to_owned(), id.to_owned());
    bar = bar.child(icon_button(&ic::EDIT, "Rename terminal", t).key("rename").on_press_tx(move |s: &mut State, tx: &mut Tx| terminal::begin_rename(s, &rid, tx)));
    if term.running() {
        // NSH's lock icon: locked while this client controls the terminal, unlocked while read-only.
        let (icon, label) = if term.controlled { (&ic::LOCK, "Release control") } else { (&ic::UNLOCK, "Take control") };
        let acquire = !term.controlled;
        bar = bar.child(icon_button(icon, label, t).key("control").on_press(move |s: &mut State| terminal::control(s, &cid, acquire)));
    }
    let aid = id.to_owned();
    bar = bar.child(button("Attach", t).key("attach").on_press(move |s: &mut State| terminal::attach_selection(s, &aid)));
    bar = bar
        .child(icon_button(&ic::COPY, "Copy output", t).key("copy").on_press_tx(move |s: &mut State, tx: &mut Tx| {
            if let Some(x) = s.terms.items.get(&yid) { tx.copy(terminal::plain(&x.screen)); }
        }))
        .child(icon_button(&ic::PLUS, "New terminal", t).key("new").on_press_tx(|s: &mut State, tx: &mut Tx| terminal::new_tab(s, tx)));

    let screen = col().key("screen").w_full().grow(1.0).min_h(0.0).px(PAD).py(PAD / 2.0)
        .child(crate::terminal_grid::screen(s, id, t, focused, dark, CELL_H));
    let (kid, lid, did, wid, pid, fid, hid) = (id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned());
    let pad = (PAD, PAD / 2.0);
    let pane = el().key(key).grow(1.0).w_full().min_h(0.0).fill(t.canvas).focusable(true).clip_rounded(0.0).role("textbox").label("Terminal screen")
        .cursor(if term.hover_link.is_some() { rune::Cursor::Pointer } else { rune::Cursor::Default })
        .pointer_buttons([rune::PointerButton::Secondary, rune::PointerButton::Middle, rune::PointerButton::Back, rune::PointerButton::Forward])
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| terminal::on_key(s, &kid, ev, tx))
        .on_pointer_move_local(move |s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
            terminal::on_hover(s, &hid, p.x, p.y, pad, (s.terms.cell_w, CELL_H), tx);
        })
        .on_focus_change(move |s: &mut State, focused: bool, _: &mut Tx| {
            if let Some(t) = s.terms.items.get_mut(&fid) { t.focused = focused; }
        })
        .on_layout(move |s: &mut State, [_, _, w, h]: [f32; 4]| {
            s.terms.pane = Some((w, h));
            terminal::set_fit(s, &lid, rows_for(h), cols_for(w, s.terms.cell_w));
        })
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| terminal::on_drag(s, &did, d, tx, pad, (s.terms.cell_w, CELL_H)))
        .on_wheel(move |s: &mut State, e: rune::WheelEvent, _: &mut Tx| terminal::on_wheel(s, &wid, &e, (s.terms.cell_w, CELL_H), pad))
        .child(screen);
    // An invisible row of PROBE glyphs: its laid-out width is the font's real advance, on every target
    // (the web measures through the browser's text engine). A changed width refits the pane at once,
    // because its own layout callback does not run again when only the font's advance changed.
    let probe = el().key("probe").h(0.0).w_full().clip_rounded(0.0)
        .child(text("M".repeat(PROBE)).font(TERMINAL_FONT).color(t.text).opacity(0.0)
            .on_layout(move |s: &mut State, [_, _, w, _]: [f32; 4]| {
                let Some(cell) = cell_from_probe(w) else { return };
                if (cell - s.terms.cell_w).abs() > 0.005 {
                    s.terms.cell_w = cell;
                    if let Some((w, h)) = s.terms.pane { terminal::set_fit(s, &pid, rows_for(h), cols_for(w, cell)); }
                }
            }));

    let mut out = col().grow(1.0).min_h(0.0).w_full().child(bar);
    if let Some(find) = find_bar(s, id, k, t) {
        out = out.child(find);
    }
    out.child(probe).child(pane)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_and_an_error_are_shown_together_with_the_read_only_hint() {
        let mut term = crate::terminal::Term::new("Terminal");
        term.notice = Some("Copied selection".into());
        term.error = Some("rename failed".into());
        term.live = true;
        let t = crate::theme::tokens(true);
        let rows = banners(&term, t);
        let keys: Vec<&str> = rows.iter().filter_map(|e| e.key_ref()).collect();
        assert_eq!(keys, ["terminal-notice", "terminal-error", "note"]);
    }

    #[test]
    fn the_probe_turns_a_laid_out_row_into_a_cell_width() {
        // Representative measured widths for 100 glyphs; the calculation is independent of font metrics.
        assert!((cell_from_probe(741.8).unwrap() - 7.418).abs() < 1e-5);
        assert!((cell_from_probe(720.0).unwrap() - 7.2).abs() < 1e-5);
        assert_eq!(cell_from_probe(0.0), None, "nothing measured yet");
        assert_eq!(cell_from_probe(50.0), None, "a clipped or empty probe is not a cell");
    }

    #[test]
    fn a_measured_cell_width_fits_columns_and_rows_the_same_way() {
        assert_eq!(cols_for(888.0, 7.418), 117);
        assert_eq!(cols_for(888.0, 8.88), 98, "a wider face fits fewer columns");
        assert_eq!(cols_for(4.0, 7.418), 2, "never fewer than two columns");
        assert_eq!(rows_for(450.0), 24);
        assert_eq!(rows_for(10.0), 2, "never fewer than two rows");
    }
}

