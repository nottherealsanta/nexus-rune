//! The question card (`ask`): one question per page with its options and key hints. The desktop
//! dock and the phone share it; the composer is the single answer input and submit control.
//! State and keys live in `ask`; the TUI's card is the model for both.

use rune::{El, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{self, State};
use crate::ask;
use crate::model::{Question, QuestionItem};
use crate::phone_style as style;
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
    let tint = if on { if item.multiple { t.violet } else { t.text } } else { t.faint };
    let ink = if on || cursor { t.text } else { t.secondary };
    let mut label = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(text(o.label.clone()).font(if cursor { look.med } else { look.body }).color(ink).wrap());
    if let Some(preview) = &o.preview {
        label = label.child(text(preview.clone()).font(look.note).color(t.muted).wrap());
    }
    let qid = q.id.clone();
    let number = if i < 10 { ((i + 1) % 10).to_string() } else { String::new() };
    let marker = if item.multiple {
        let boxed = el().size(16.0, 16.0).radius(3.0).border(1.5, tint).center();
        if on { boxed.fill(t.violet).child(el().size(6.0, 6.0).radius(1.0).fill(t.canvas)) } else { boxed }
    } else {
        let ring = el().size(16.0, 16.0).radius(8.0).border(1.5, tint).center();
        if on { ring.child(el().size(8.0, 8.0).radius(4.0).fill(tint)) } else { ring }
    };
    let r = row().key(format!("opt-{}-{}-{}", q.id, item.id, o.id)).w_full().min_h(look.row_h).gap(8.0).items_start()
        .px(10.0).py(4.0).radius(3.0)
        .fill(if cursor { t.selection } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .role(if item.multiple { "checkbox" } else { "radio" }).checked(on).disabled(sent)
        .child(el().h(20.0).center().child(marker))
        .child(text(number).font(look.mono).color(t.muted).w(10.0));
    r.child(label)
        .on_press(move |s: &mut State, tx: &mut Tx| ask::choose(s, &qid, i, tx))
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

/// The phone's option: a 56 pt row with the radio or check in the leading column; the choice is marked by the
/// accent mark and the medium label.
fn phone_option(s: &State, q: &Question, item: &QuestionItem, at: usize, i: usize, t: &Tokens) -> El {
    let o = &item.options[i];
    let on = ask::pick_of(s, q, at).chosen.contains(&i);
    let round = if item.multiple { 6.0 } else { 11.0 };
    let marker = el().size(22.0, 22.0).radius(round).center();
    let marker = if on {
        marker.border(2.0, t.accent).child(el().size(10.0, 10.0).radius(if item.multiple { 2.0 } else { 5.0 }).fill(t.accent))
    } else { marker.border(1.5, t.faint) };
    let mut label = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(text(o.label.clone()).font(style::list(if on { 500.0 } else { 400.0 })).color(t.text).wrap());
    if let Some(preview) = &o.preview {
        label = label.child(text(preview.clone()).font(style::meta(400.0)).color(t.muted).wrap());
    }
    let qid = q.id.clone();
    row().key(format!("opt-{}-{}-{}", q.id, item.id, o.id)).w_full().min_h(56.0).pl(style::EDGE).pr(style::RIGHT).py(8.0).center_y()
        .press_fill(style::pressed(t, t.panel))
        .role(if item.multiple { "checkbox" } else { "radio" }).checked(on).disabled(s.answering.contains(&q.id))
        .child(label)
        .child(el().absolute(style::LEAD - 11.0, 17.0).child(marker))
        .on_press(move |s: &mut State, tx: &mut Tx| ask::choose(s, &qid, i, tx))
}

/// The phone's question sheet: the approval sheet's surface and diamond, the question as its title.
fn phone_card(s: &State, q: &Question, viewed: &str, t: &Tokens) -> El {
    let total = q.items.len();
    let at = ask::page_of(s, q);
    let review = ask::is_review(s, q);
    let sent = s.answering.contains(&q.id);
    let item = q.items.get(at).filter(|_| !review);
    let head = style::heading();
    let said = item.map_or_else(|| "Review your answers".to_owned(), |i| i.question.clone());
    let inset = |e: El| e.pl(style::EDGE).pr(style::RIGHT);
    let mut card = col().key(format!("question-{}", q.id)).w_full().pt(16.0).pb(16.0).corners([style::SHEET, style::SHEET, 0.0, 0.0])
        .fill(t.panel).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(inset(col().w_full()).child(text(said).font(head).color(t.text).wrap().selectable(true)))
        .child(el().absolute(style::LEAD - 6.0, 16.0 + (head.line_height - 12.0) / 2.0).child(crate::phone_parts::diamond(t, 12.0)));

    let mut notes: Vec<String> = Vec::new();
    if total > 1 { notes.push(if review { format!("{total} questions") } else { format!("Question {} of {total}", at + 1) }); }
    if let Some(item) = item.filter(|i| i.multiple && !i.options.is_empty()) {
        let ticked = ask::pick_of(s, q, at).chosen.iter().filter(|i| **i < item.options.len()).count();
        notes.push(if ticked == 0 { "Select all that apply".to_owned() } else { format!("{ticked} selected") });
    }
    if sent { notes.push("Sending…".to_owned()); }
    if !notes.is_empty() { card = card.child(inset(col().w_full().pt(8.0)).child(text(notes.join(" · ")).font(style::meta(400.0)).color(t.muted))); }
    if q.session_id != viewed {
        let title = s.model.sessions.get(&q.session_id).map(|x| x.title.as_str()).filter(|x| !x.is_empty()).unwrap_or("child");
        let child_id = q.session_id.clone();
        card = card.child(inset(row().key(format!("question-child-{child_id}")).w_full().min_h(44.0).center_y())
            .role("button").label(format!("Open child {title}")).press_fill(style::pressed(t, t.panel))
            .child(text(format!("In child: {title}")).font(style::meta(400.0)).color(t.secondary).truncate().shrink().min_w(0.0))
            .on_press(move |s: &mut State| app::open_session(s, child_id.clone())));
    }

    let mut body = col().w_full();
    if review {
        let mut answers = inset(col().w_full()).gap(8.0);
        for (i, item) in q.items.iter().enumerate() {
            let answer = ask::pick_text(item, &ask::pick_of(s, q, i));
            answers = answers.child(col().w_full().gap(2.0)
                .child(text(format!("{}. {}", i + 1, item.question)).font(style::meta(400.0)).color(t.secondary).wrap())
                .child(text(answer.clone().unwrap_or_else(|| "not answered".into())).font(style::list(500.0))
                    .color(if answer.is_some() { t.text } else { t.muted }).wrap()));
        }
        body = body.child(answers);
    } else if let Some(item) = item {
        for i in 0..item.options.len() {
            if i > 0 { body = body.child(crate::phone_parts::hairline(t.border)); }
            body = body.child(phone_option(s, q, item, at, i, t));
        }
    }
    card = card.child(col().key(ask::options_key(&q.id)).w_full().pt(8.0).max_h(320.0).scroll(ScrollSpec::default())
        .focusable(true).no_focus_ring().child(body));

    let mut actions = inset(row().w_full()).pt(16.0).gap(8.0);
    if total > 1 && at > 0 && !sent {
        let qid = q.id.clone();
        actions = actions.child(style::button(&format!("prev-{}", q.id), "Back", style::Kind::Outlined, t, t.panel)
            .grow(1.0).flex_basis(0.0).on_press(move |s: &mut State, tx: &mut Tx| ask::page(s, &qid, false, tx)));
    }
    if crate::commands::question_locked(s) {
        let can = crate::compose::can_send(s);
        actions = actions.child(style::button("send", ask::composer_action(s), style::Kind::Filled, t, t.panel)
            .grow(1.0).flex_basis(0.0).disabled(!can).opacity(if can { 1.0 } else { 0.4 }).on_press(app::send_prompt));
    }
    card.child(actions)
}

pub fn card(s: &State, q: &Question, viewed: &str, _k: &Kit, t: &Tokens, look: &Look) -> El {
    if look.phone { return phone_card(s, q, viewed, t); }
    let total = q.items.len();
    let at = ask::page_of(s, q);
    let review = ask::is_review(s, q);
    let sent = s.answering.contains(&q.id);
    let item = q.items.get(at).filter(|_| !review);
    let multi = item.is_some_and(|i| i.multiple && !i.options.is_empty());
    let rail = if multi { t.violet } else if total > 1 { t.text } else { t.accent };

    let mut card = col().key(format!("question-{}", q.id)).w_full().gap(10.0).padding(14.0).fill(t.raised)
        .radius(4.0).border_sides([0.0, 0.0, 0.0, 3.0], rail);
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

    let field_on = s.draft.focused;
    let mut actions = row().gap(8.0).center_y();
    if total > 1 && at > 0 && !sent {
        let qid = q.id.clone();
        actions = actions.child(button(format!("prev-{}", q.id), "Back", false, false, look, t)
            .on_press(move |s: &mut State, tx: &mut Tx| ask::page(s, &qid, false, tx)));
    }
    let mut foot = row().w_full().gap(12.0).center_y();
    let mut keys = row().grow(1.0).shrink().min_w(0.0).gap(12.0).flex_wrap().center_y();
    for (key, label) in hints(s, q, field_on) {
        let mut h = row().gap(6.0).center_y();
        if !key.is_empty() {
            h = h.child(el().px(5.0).radius(3.0).fill(t.panel).child(text(key).font(look.mono).color(t.text)));
        }
        keys = keys.child(h.child(text(label).font(look.note).color(t.muted)));
    }
    foot = foot.child(keys);
    card.child(foot.child(actions))
}
