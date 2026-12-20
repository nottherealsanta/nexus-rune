//! The question card (`ask`): one question per page with its options, the "Add context…" line, the
//! key hints and one action. The desktop dock and the phone share it; `Look` carries the difference.
//! State and keys live in `ask`; the TUI's card is the model for both.

use rune::{El, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};

use crate::app::{self, State};
use crate::ask;
use crate::model::{Question, QuestionItem};
use crate::theme::Tokens;

/// What differs between the desktop card and the phone's compact one.
pub struct Look {
    pub body: TextStyle,
    pub med: TextStyle,
    pub note: TextStyle,
    pub mono: TextStyle,
    pub row_h: f32,
    pub phone: bool,
}

/// The `key label` pairs under the card, as the TUI prints them.
pub fn hints(s: &State, q: &Question, field: bool) -> Vec<(String, String)> {
    let pair = |k: &str, l: &str| (k.to_owned(), l.to_owned());
    if s.answering.contains(&q.id) { return vec![pair("", "sending the answers…")]; }
    let total = q.items.len();
    let at = ask::page_of(s, q);
    if ask::is_review(s, q) {
        return vec![pair("alt+←→", "pages"), pair("enter", "submit"), pair("esc", "stop")];
    }
    let Some(item) = q.items.get(at) else { return Vec::new() };
    let p = ask::pick_of(s, q, at);
    let options = !item.options.is_empty();
    let ticked = p.chosen.iter().filter(|i| **i < item.options.len()).count();
    let typed = !p.input.text.trim().is_empty();
    let mut out = Vec::new();
    if options && !field {
        out.push(pair("↑↓", "move"));
        if item.multiple { out.push(pair("space", "tick")); }
    }
    if options && field { out.push(pair("esc", "options")); }
    if total > 1 { out.push(pair("alt+←→", "pages")); }
    let go_on = if options && !field && !item.multiple { "space/enter" } else { "enter" };
    let label = if item.multiple && options && ticked == 0 && !typed { "tick" }
        else if total == 1 { "send" } else if at + 1 < total { "next" } else { "review" };
    out.push(pair(go_on, label));
    if !(options && field) { out.push(pair("esc", "stop")); }
    out
}

fn button(key: String, label: &str, primary: bool, disabled: bool, look: &Look, t: &Tokens) -> El {
    let (fill, fg) = if primary { (t.text, t.canvas) } else { (rune::Color::TRANSPARENT, t.secondary) };
    let b = el().key(key).min_h(if look.phone { 44.0 } else { 28.0 }).px(12.0).radius(6.0).center().fill(fill)
        .role("button").label(label.to_owned()).disabled(disabled)
        .child(text(label.to_owned()).font(look.med).color(fg).truncate());
    if primary { b } else { b.border(1.0, t.border).hover_fill(t.hover) }
}

fn option_row(s: &State, q: &Question, item: &QuestionItem, at: usize, i: usize, look: &Look, t: &Tokens) -> El {
    let o = &item.options[i];
    let p = ask::pick_of(s, q, at);
    let on = p.chosen.contains(&i);
    let cursor = i == p.cursor && !look.phone;
    let sent = s.answering.contains(&q.id);
    let mark = match (item.multiple, on) { (true, true) => "[x]", (false, true) => "[•]", _ => "[ ]" };
    let tint = if on { if item.multiple { t.violet } else { t.text } } else { t.faint };
    let ink = if on || cursor { t.text } else { t.secondary };
    let mut label = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(text(o.label.clone()).font(if cursor { look.med } else { look.body }).color(ink).wrap());
    if let Some(preview) = &o.preview {
        label = label.child(text(preview.clone()).font(look.note).color(t.muted).wrap());
    }
    let qid = q.id.clone();
    let number = if i < 10 && !look.phone { ((i + 1) % 10).to_string() } else { String::new() };
    let mut r = row().key(format!("opt-{}-{}-{}", q.id, item.id, o.id)).w_full().min_h(look.row_h).gap(8.0).items_start()
        .px(10.0).py(4.0).radius(3.0)
        .fill(if cursor { t.selection } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .role(if item.multiple { "checkbox" } else { "radio" }).checked(on).disabled(sent)
        .child(text(mark).font(look.mono).color(tint).h(20.0));
    if !look.phone { r = r.child(text(number).font(look.mono).color(t.muted).w(10.0)); }
    r.child(label)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| ask::choose(s, &qid, i, tx))
}

fn review_page(s: &State, q: &Question, look: &Look, t: &Tokens) -> El {
    let mut c = col().w_full().gap(8.0);
    for (i, item) in q.items.iter().enumerate() {
        let answer = ask::pick_text(item, &ask::pick_of(s, q, i));
        c = c.child(text(format!("{}. {}", i + 1, item.question)).font(look.med).color(t.text).wrap())
            .child(el().w_full().pl(16.0).child(
                text(answer.clone().unwrap_or_else(|| "not answered".into())).font(look.body)
                    .color(if answer.is_some() { t.secondary } else { t.muted }).wrap()));
    }
    c
}

pub fn card(s: &State, q: &Question, viewed: &str, k: &Kit, t: &Tokens, look: &Look) -> El {
    let total = q.items.len();
    let at = ask::page_of(s, q);
    let review = ask::is_review(s, q);
    let sent = s.answering.contains(&q.id);
    let item = q.items.get(at).filter(|_| !review);
    let multi = item.is_some_and(|i| i.multiple && !i.options.is_empty());
    let rail = if multi { t.violet } else if total > 1 { t.text } else { t.accent };

    let mut card = col().key(format!("question-{}", q.id)).w_full().gap(10.0).padding(if look.phone { 12.0 } else { 14.0 })
        .fill(if look.phone { t.panel } else { t.raised });
    card = if look.phone { card.radius(12.0).border(1.0, t.border) } else { card.radius(4.0).border_sides([0.0, 0.0, 0.0, 3.0], rail) };
    card = card.child(row().gap(8.0).center_y()
        .child(text("◆").font(look.body).color(rail))
        .child(text("Nexus asks").font(look.med).color(t.text)));

    let mut sub = String::from("waiting on you");
    if review { sub.push_str(&format!(" · review · {total} questions")); }
    else if total > 1 { sub.push_str(&format!(" · question {} of {total}", at + 1)); }
    let mut line = row().w_full().gap(8.0).center_y().flex_wrap().child(text(sub).font(look.note).color(t.muted));
    if q.session_id != viewed {
        let title = s.model.sessions.get(&q.session_id).map(|x| x.title.as_str()).filter(|x| !x.is_empty()).unwrap_or("child");
        let child_id = q.session_id.clone();
        line = line.child(el().key(format!("question-child-{child_id}")).radius(3.0).px(4.0).py(2.0).hover_fill(t.hover)
            .role("button").label(format!("Open child {title}"))
            .child(text(format!("in child: {title}")).font(look.note).color(t.secondary))
            .on_press(move |s: &mut State| app::open_session(s, child_id.clone())));
    }
    card = card.child(line);

    let mut body = col().w_full().gap(6.0);
    if review {
        body = review_page(s, q, look, t);
    } else if let Some(item) = item {
        body = body.child(text(item.question.clone()).font(look.med).color(t.text).wrap().selectable(true));
        if multi {
            let ticked = ask::pick_of(s, q, at).chosen.len();
            let note = if ticked == 0 { "Select all that apply".to_owned() } else { format!("Select all that apply · {ticked} ticked") };
            body = body.child(text(note).font(look.note).color(t.muted));
        }
        let mut opts = col().w_full().gap(2.0);
        for i in 0..item.options.len() { opts = opts.child(option_row(s, q, item, at, i, look, t)); }
        body = body.child(opts);
    }
    card = card.child(col().key(ask::options_key(&q.id)).w_full().max_h(320.0).scroll(ScrollSpec::default())
        .focusable(true).no_focus_ring().child(body));

    let mut field_on = false;
    if look.phone {
      if let Some(item) = item {
        field_on = s.answer_focused;
        let empty = TextEdit::new("");
        let pick = s.asks.drafts.get(&q.id).and_then(|d| d.picks.get(at));
        let draft = pick.map_or(&empty, |p| &p.input);
        let qid = q.id.clone();
        let placeholder = if item.options.is_empty() { "Type your answer…" } else { "Add context…" };
        let area = TextArea::new(draft).label(format!("{} Free-text answer", item.question)).placeholder(placeholder)
            .auto_grow(1, 4).read_only(sent).reveal_caret_on_focus(true)
            .on_edit(move |s: &mut State| ask::input_mut(s, &qid, at))
            .build(k).key(ask::field_key(&q.id, item)).grow(1.0).min_w(0.0)
            .on_focus_within_change(|s: &mut State, on, _| s.answer_focused = on);
        card = card.child(row().w_full().gap(8.0).items_start()
            .child(text("▸").font(look.body).color(if field_on { rail } else { t.faint }).h(24.0))
            .child(area));
      }
    }

    let label = if sent { "Sending…" } else if review { "Submit" } else if total == 1 { "Send" }
        else if at + 1 < total { "Next" } else { "Review" };
    let mut actions = row().gap(8.0).center_y();
    if total > 1 && at > 0 && !sent {
        let qid = q.id.clone();
        actions = actions.child(button(format!("prev-{}", q.id), "Back", false, false, look, t)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| ask::page(s, &qid, false, tx)));
    }
    let qid = q.id.clone();
    actions = actions.child(button(format!("submit-{}", q.id), label, true, sent, look, t)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| ask::confirm(s, &qid, false, tx)));
    let mut foot = row().w_full().gap(12.0).center_y();
    if look.phone {
        foot = foot.justify_end();
    } else {
        let mut keys = row().grow(1.0).shrink().min_w(0.0).gap(12.0).flex_wrap().center_y();
        for (key, label) in hints(s, q, field_on) {
            let mut h = row().gap(6.0).center_y();
            if !key.is_empty() {
                h = h.child(el().px(5.0).radius(3.0).fill(t.panel).child(text(key).font(look.mono).color(t.text)));
            }
            keys = keys.child(h.child(text(label).font(look.note).color(t.muted)));
        }
        foot = foot.child(keys);
    }
    card.child(foot.child(actions))
}
