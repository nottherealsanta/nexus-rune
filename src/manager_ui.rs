//! The Manager's desktop surface (NSH's `ui/manager/stage.tsx` and `cards.tsx`): the header dropdown with
//! its caption, one card and typed field, plus the privacy notice. No timeline and no voice.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::manager;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

fn action(label: impl Into<String>, key: impl Into<String>, t: &Tokens) -> El {
    let label = label.into();
    el().key(key).h(28.0).px(10.0).center().radius(3.0).border(1.0, t.border).hover_fill(t.hover)
        .role("button").label(label.clone()).child(text(label).font(BASE).color(t.text))
}

fn session_row(s: &State, rowv: &Value, t: &Tokens) -> El {
    let n = rowv["n"].as_i64().unwrap_or_default();
    let handle = rowv["handle"].as_str().unwrap_or_default();
    let id = rowv["session_id"].as_str().unwrap_or_default();
    let (title, state) = s.model.sessions.get(id).map(|x| {
        let st = if s.model.attention(id) { "needs_you" } else if s.model.busy(id) { "running" } else { x.status.as_str() };
        (if x.title.trim().is_empty() { x.id.clone() } else { x.title.clone() }, st.to_owned())
    }).unwrap_or_else(|| (rowv["title"].as_str().unwrap_or(handle).to_owned(), rowv["state"].as_str().unwrap_or("idle").to_owned()));
    let glyph = match manager::column_of(&state) { "needs_you" => ("◆", t.warning), "running" => ("●", t.info), _ => ("·", t.muted) };
    el().key(format!("manager-row-{n}")).w_full().min_h(30.0).px(6.0).py(2.0).gap(8.0).items_start().radius(3.0).hover_fill(t.hover)
        .role("button").label(format!("{n} {handle}, {}", manager::state_word(&state)))
        .child(text(glyph.0).font(BASE).color(glyph.1))
        .child(col().grow(1.0).gap(1.0)
            .child(text(format!("{n} {handle}")).font(BASE_MED).color(t.text).truncate())
            .child(text(format!("{title} · {}", manager::state_word(&state))).font(META).color(t.muted).truncate()))
        .on_press(move |s: &mut State| manager::pick_row(s, n))
}

fn board(s: &State, card: &Value, t: &Tokens) -> El {
    let mut c = row().key("manager-board").w_full().gap(12.0).items_start();
    for (key, label) in [("needs_you", "Needs you"), ("running", "Running"), ("finished", "Finished")] {
        let mut colv = col().grow(1.0).min_w(0.0).gap(2.0).child(text(label).font(META).color(t.secondary));
        let rows = card["columns"][key].as_array().cloned().unwrap_or_default();
        if rows.is_empty() { colv = colv.child(text("—").font(META).color(t.muted)); }
        for r in &rows { colv = colv.child(session_row(s, r, t)); }
        if let Some(more) = card["more"][key].as_u64().filter(|n| *n > 0) { colv = colv.child(text(format!("and {more} more")).font(META).color(t.muted)); }
        c = c.child(colv);
    }
    c
}

fn approval(card: &Value, t: &Tokens) -> El {
    let detail = card["detail"].as_str().unwrap_or("");
    let lines = detail.lines().take(24).map(|line| {
        let color = if line.starts_with('+') && !line.starts_with("+++") { t.success }
            else if line.starts_with('-') && !line.starts_with("---") { t.error } else { t.text };
        text(if line.is_empty() { " ".into() } else { line.to_owned() }).font(MONO).color(color)
    });
    let mut c = col().w_full().gap(6.0).key("manager-approval")
        .child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text));
    let summary = card["summary"].as_str().unwrap_or("");
    if !summary.is_empty() && !detail.contains(summary) { c = c.child(text(summary.to_owned()).font(BASE).color(t.secondary).wrap()); }
    let mut body = col().key("manager-detail").w_full().gap(0.0).radius(3.0).fill(t.panel).px(10.0).py(6.0);
    for line in lines { body = body.child(line); }
    c = c.child(body);
    if card["clipped"] == true { c = c.child(text("… cut").font(META).color(t.muted)); }
    c
}

fn question(card: &Value, t: &Tokens) -> El {
    let mut c = col().w_full().gap(6.0).key("manager-question")
        .child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text))
        .child(text(card["question"].as_str().unwrap_or("")).font(BASE).color(t.text).wrap());
    for option in card["options"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c = c.child(row().w_full().gap(6.0).radius(3.0).fill(t.panel).px(10.0).py(4.0)
            .child(text("·").font(BASE).color(t.muted))
            .child(text(option.to_owned()).font(BASE).color(t.text).wrap()));
    }
    c
}

fn markdown(s: &State, md: String, k: &Kit) -> El {
    Markdown::new(md).style(crate::theme::prose(s.dark.unwrap_or(true)).clone()).selectable(true).wrap_code(true).build(k).w_full()
}

fn card_body(s: &State, card: &Value, k: &Kit, t: &Tokens) -> El {
    let ty = card["type"].as_str().unwrap_or("");
    let mut c = col().key("manager-card").w_full().gap(6.0)
        .child(text(manager::card_title(card)).font(BASE_MED).color(t.secondary));
    c = c.child(match ty {
        "board" => board(s, card, t),
        "sessions" => {
            let mut list = col().key("manager-sessions").w_full().gap(1.0);
            for r in card["rows"].as_array().into_iter().flatten() { list = list.child(session_row(s, r, t)); }
            if let Some(more) = card["more"].as_u64().filter(|n| *n > 0) { list = list.child(text(format!("and {more} more")).font(META).color(t.muted)); }
            list
        }
        "approval" => approval(card, t),
        "question" => question(card, t),
        "diagram" => {
            let src = card["source"].as_str().unwrap_or("");
            let mut body = col().key("manager-diagram").w_full().gap(4.0).child(markdown(s, format!("```mermaid\n{src}\n```"), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        "excerpt" => {
            let mut body = col().key("manager-excerpt").w_full().gap(4.0)
                .child(text(format!("From {}", card["handle"].as_str().unwrap_or(""))).font(META).color(t.muted))
                .child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        "note" => {
            let mut body = col().key("manager-note").w_full().gap(4.0).child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        _ => text("Unsupported card.").font(BASE).color(t.muted),
    });
    c
}

fn caption(s: &State) -> (String, bool) {
    if let Some(e) = &s.manager_ui.error { return (e.clone(), false); }
    if let Some(n) = &s.manager_ui.notice { return (n.clone(), false); }
    if !s.manager_ui.caption.is_empty() { return (s.manager_ui.caption.clone(), s.manager_ui.caption_user); }
    if s.manager_ui.busy { return ("Connecting…".into(), false); }
    match s.manager_ui.phase.as_str() { "thinking" => ("Thinking".into(), false), "replying" => ("Speaking".into(), false), _ => ("Ready".into(), false) }
}

pub fn stage(s: &State, k: &Kit, t: &Tokens, win: (f32, f32), layer: &mut Vec<El>) {
    if let Some(consent) = &s.manager_ui.consent {
        let buttons = row().w_full().px(16.0).py(10.0).gap(8.0).justify_end()
            .child(action("Cancel", "manager-consent-cancel", t).on_press(|s: &mut State| manager::consent_answer(s, false)))
            .child(action("Accept", "manager-consent-accept", t).fill(t.accent).on_press(|s: &mut State| manager::consent_answer(s, true)));
        Dialog::new("manager-consent", "Privacy").open(true).width(560.0).fit()
            .on_close(|s: &mut State| manager::consent_answer(s, false))
            .child(col().w_full().px(16.0).gap(10.0)
                .child(text(consent["notice"].as_str().unwrap_or("").to_owned()).font(BASE).color(t.secondary).wrap().selectable(true))
                .child(text("enter accept · esc cancel").font(META).color(t.muted)))
            .footer(buttons)
            .build(k, layer);
    }
    if !s.manager_ui.open { return; }
    let width = 560.0_f32.min(win.0 - 24.0);
    let top = 52.0_f32;
    let max_h = (win.1 - top - 16.0).max(200.0);
    let scrim = el().key("manager-backdrop").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(rune::Color::BLACK.alpha(0.4)).on_press(|s: &mut State| manager::close(s));
    layer.push(scrim);
    let (cap, dim) = caption(s);
    let mut body = col().w_full().gap(8.0)
        .child(text("Manager").font(BASE_MED).color(t.text).key("manager-title"))
        .child(text(cap).font(BASE).color(if dim { t.secondary } else { t.text }).wrap().selectable(true).key("manager-caption"));
    if let Some(card) = &s.manager_ui.card {
        body = body.child(card_body(s, card, k, t));
    }
    body = body.child(text(if s.manager_ui.call.is_some() { "enter send · esc close" } else { "enter starts the call · esc close" })
        .font(META).color(t.muted).key("manager-hints"));
    let field = TextInput::new(&s.manager_ui.field).plain().placeholder("Tell the Manager…").label("Tell the Manager").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.manager_ui.field)
        .on_submit(|s: &mut State, _| manager::say(s))
        .build(k).key("manager-field").autofocus().w_full();
    let mut buttons = row().w_full().gap(6.0).center_y();
    if s.manager_ui.card.is_some() {
        buttons = buttons.child(action("Dismiss card", "manager-card-dismiss", t).on_press(|s: &mut State| manager::dismiss_card(s)));
    }
    buttons = buttons.child(el().grow(1.0))
        .child(action("Open Manager session", "manager-open-session", t).on_press_tx(|s: &mut State, tx: &mut Tx| { crate::manager::command(s, "manager.open_session", tx); }));
    let panel = col().key("manager-dropdown").w(width).absolute(win.0 - width - 12.0, top).max_h(max_h)
        .padding(14.0).gap(8.0).radius(6.0).fill(t.raised).border(1.0, t.border_strong)
        .child(col().w_full().max_h((max_h - 150.0).max(80.0)).scroll(ScrollSpec::default()).child(body))
        .child(field)
        .child(buttons);
    layer.push(panel);
}
