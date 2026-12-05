//! The terminal tab's view: a toolbar (name and status, rename, control, copy) over the screen, drawn as
//! one monospace text row per terminal row with colour spans (`terminal::lines`).

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::State;
use crate::icons as ic;
use crate::terminal::{self, key_of};
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

/// One cell in points: the 12 pt monospace face and its 18 pt line.
pub const CELL_W: f32 = 7.42;
pub const CELL_H: f32 = 18.0;
const PAD: f32 = 8.0;

fn button(label: &'static str, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .child(text(label).font(META).color(t.secondary))
}

fn icon_button(i: &'static rune::Icon, label: &'static str, t: &Tokens) -> El {
    el().size(24.0, 24.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .child(rune::icon(i, 14.0).color(t.muted))
}

pub fn view(s: &State, id: &str, k: &Kit, t: &Tokens, dark: bool) -> El {
    let Some(term) = s.terms.items.get(id) else {
        return col().grow(1.0).w_full().items_center().justify_center().child(text("Opening terminal...").font(BASE).color(t.muted));
    };
    let key = key_of(id);
    let focused = s.layout.focused().active_tab().is_some_and(|x| *x == crate::layout::Tab::Terminal(id.to_owned()));

    let status = if term.running() { String::new() } else { format!("  {}", term.status) };
    let mut bar = row().key("bar").w_full().min_h(36.0).px(12.0).gap(4.0).center_y().fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    match &term.rename {
        Some(edit) => {
            let (sid, sid2) = (id.to_owned(), id.to_owned());
            bar = bar.child(TextInput::new(edit).label("Terminal name").text_style(BASE)
                .on_edit(move |s: &mut State| s.terms.items.get_mut(&sid).and_then(|t| t.rename.as_mut()).expect("rename open"))
                .on_submit(move |s: &mut State, _| terminal::commit_rename(s, &sid2))
                .build(k).key(format!("{key}-rename")).grow(1.0).min_w(0.0));
        }
        None => bar = bar.child(text(format!("{}{status}", term.name)).font(META).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0).key("title")),
    }
    let (rid, cid, yid) = (id.to_owned(), id.to_owned(), id.to_owned());
    bar = bar.child(icon_button(&ic::EDIT, "Rename terminal", t).key("rename").on_press_tx(move |s: &mut State, tx: &mut Tx| terminal::begin_rename(s, &rid, tx)));
    if term.running() {
        let label = if term.controlled { "Release control" } else { "Take control" };
        let acquire = !term.controlled;
        bar = bar.child(button(label, t).key("control").on_press(move |s: &mut State| terminal::control(s, &cid, acquire)));
    }
    bar = bar
        .child(icon_button(&ic::COPY, "Copy output", t).key("copy").on_press_tx(move |s: &mut State, tx: &mut Tx| {
            if let Some(x) = s.terms.items.get(&yid) { tx.copy(terminal::plain(x.screen.vt())); }
        }))
        .child(icon_button(&ic::PLUS, "New terminal", t).key("new").on_press_tx(|s: &mut State, tx: &mut Tx| terminal::new_tab(s, tx)));

    let mut notes = col().w_full().px(12.0).gap(2.0);
    let mut any = false;
    if let Some(n) = &term.notice { notes = notes.child(text(n.clone()).font(META).color(t.warning).wrap().key("notice")); any = true; }
    if let Some(e) = &term.error { notes = notes.child(text(e.clone()).font(META).color(t.error).wrap().key("error")); any = true; }
    if term.running() && term.live && !term.controlled && term.notice.is_none() {
        notes = notes.child(text("Read-only. Take control to type.").font(META).color(t.warning).key("readonly"));
        any = true;
    }

    let rows = terminal::lines(term.screen.vt(), dark, t.text, t.canvas, focused);
    let mut screen = col().key("screen").w_full().px(PAD).py(PAD / 2.0);
    for (i, l) in rows.into_iter().enumerate() {
        screen = screen.child(text(l.text).font(MONO).color(t.text).spans(l.spans).h(CELL_H).w_full().key(format!("r{i}")));
    }
    let (kid, lid) = (id.to_owned(), id.to_owned());
    let pane = el().key(key).grow(1.0).w_full().min_h(0.0).fill(t.canvas).focusable(true).clip_rounded(0.0).role("textbox").label("Terminal screen")
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| terminal::on_key(s, &kid, ev, tx))
        .on_layout(move |s: &mut State, [_, _, w, h]: [f32; 4]| {
            let cols = ((w - 2.0 * PAD) / CELL_W).floor().max(2.0) as u16;
            let rows = ((h - PAD) / CELL_H).floor().max(2.0) as u16;
            terminal::set_fit(s, &lid, rows, cols);
        })
        .child(screen);

    let mut out = col().grow(1.0).min_h(0.0).w_full().child(bar);
    if any { out = out.child(notes.py(4.0).fill(t.canvas)); }
    out.child(pane)
}
