//! The desktop Manager (docs/manager.md): a notification-style dropdown with the current caption, the
//! Manager's card, a typed field and the debug-session link. No timeline of its own: Core keeps the hidden
//! episode, and the dropdown only shows what the call says. Voice is part 2; this is the typed call.

use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::net;

#[derive(Default)]
pub struct ManagerUi {
    pub open: bool,
    pub field: TextEdit,
    pub busy: bool,
    pub call: Option<String>,
    pub phase: String,
    pub caption: String,
    pub caption_user: bool,
    pub error: Option<String>,
    pub card: Option<Value>,
    pub consent: Option<Value>,
    pub waiting_text: Option<String>,
    pub notice: Option<String>,
    pub client: String,
}

pub fn enabled(s: &State) -> bool { s.manager.as_ref().and_then(|m| m["enabled"].as_bool()).unwrap_or(false) }

pub fn blocker(s: &State) -> Option<&'static str> {
    let st = s.manager.as_ref()?;
    if st["enabled"].as_bool() == Some(false) { Some("Manager is off. Turn it on in Settings › Manager.") } else { None }
}

fn client_id(s: &mut State) -> String {
    if s.manager_ui.client.is_empty() { s.manager_ui.client = format!("rune-desktop-{:x}", (crate::fmt::now() * 1000.0) as u64); }
    s.manager_ui.client.clone()
}

/// Fold `GET /api/manager` into the dropdown: the call, its phase, card, caption and consent notice.
pub fn sync_status(s: &mut State) {
    let Some(status) = s.manager.as_ref().cloned() else { return };
    if status["consent"]["required"].as_bool() == Some(true) {
        s.manager_ui.consent = Some(status["consent"].clone());
    }
    let Some(call) = status.get("call").filter(|c| !c.is_null()) else { s.manager_ui.call = None; return };
    let ours = !s.manager_ui.client.is_empty() && call["holder"].as_str() == Some(s.manager_ui.client.as_str());
    s.manager_ui.call = ours.then(|| call["call_id"].as_str().map(str::to_owned)).flatten();
    if let Some(phase) = call["phase"].as_str() { s.manager_ui.phase = phase.to_owned(); }
    if let Some(err) = call.get("error").filter(|e| !e.is_null()) {
        s.manager_ui.error = Some(err["message"].as_str().or_else(|| err.as_str()).unwrap_or("Manager error").to_owned());
    }
    if let Some(card) = call.get("card").filter(|c| !c.is_null()) { s.manager_ui.card = Some(card.clone()); }
    if let Some(caption) = call["caption"].as_str().filter(|c| !c.is_empty()) { s.manager_ui.caption = caption.to_owned(); }
}

pub fn toggle(s: &mut State) {
    if s.manager_ui.open { close(s); return; }
    if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
    s.manager_ui.open = true;
    app::load_manager(s);
    sync_status(s);
}

pub fn close(s: &mut State) { s.manager_ui.open = false; }

/// Send the typed line: the first one starts a control call with `audio: false`, after consent if Core asks.
pub fn say(s: &mut State) {
    let text = s.manager_ui.field.text.trim().to_owned();
    if text.is_empty() || s.manager_ui.busy { return; }
    if let Some(why) = blocker(s) { s.manager_ui.error = Some(why.into()); return; }
    let Some(stream) = s.stream_id.clone() else { s.manager_ui.error = Some("Core is not connected: the Manager is unavailable.".into()); return; };
    if s.manager_ui.consent.is_none() {
        if let Some(c) = s.manager.as_ref().and_then(|m| m.get("consent")).filter(|c| c["required"].as_bool() == Some(true)) {
            s.manager_ui.consent = Some(c.clone());
        }
    }
    if s.manager_ui.consent.is_some() {
        s.manager_ui.waiting_text = Some(text);
        s.manager_ui.field.clear();
        return;
    }
    s.manager_ui.field.clear();
    s.manager_ui.error = None;
    s.manager_ui.caption = text.clone();
    s.manager_ui.caption_user = true;
    if s.manager_ui.call.is_some() { post_say(s, stream, text); return; }
    s.manager_ui.busy = true;
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": false});
    net::send(&s.handle, "POST", "/api/manager/start", Some(body), move |s: &mut State, r, _| {
        s.manager_ui.busy = false;
        match r {
            Ok(v) => {
                s.manager_ui.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
                post_say(s, stream, text);
            }
            Err(e) => { s.manager_ui.error = Some(e); s.manager_ui.field = TextEdit::new(text); }
        }
    });
}

fn post_say(s: &mut State, stream: String, text: String) {
    net::send(&s.handle, "POST", "/api/manager/say", Some(json!({"stream_id": stream, "text": text, "source": "typed"})), |s: &mut State, r, _| {
        if let Err(e) = r { s.manager_ui.error = Some(e); }
    });
}

/// Accept or refuse the privacy notice; accepting sends the line that was waiting for it.
pub fn consent_answer(s: &mut State, accept: bool) {
    let Some(c) = s.manager_ui.consent.take() else { return };
    let text = s.manager_ui.waiting_text.take();
    if !accept { return; }
    let mut body = json!({"accept": true, "version": c["version"].clone()});
    if c["provider"].as_str() == Some("codex") { body["provider"] = json!("codex"); }
    net::send(&s.handle, "POST", "/api/manager/consent", Some(body), move |s: &mut State, r, _| match r {
        Ok(_) => {
            app::load_manager(s);
            if let Some(t) = text { s.manager_ui.field = TextEdit::new(t); say(s); }
        }
        Err(e) => s.manager_ui.error = Some(e),
    });
}

/// `manager.*` events for the held call.
pub fn event(s: &mut State, ev: &Value) {
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !ty.starts_with("manager.") { return; }
    let d = ev.get("data").cloned().unwrap_or(Value::Null);
    let mine = s.manager_ui.call.clone();
    let call = d.get("call_id").and_then(Value::as_str);
    if ty == "manager.state" && d.get("active").and_then(Value::as_bool) != Some(false) && mine.as_deref() != call && mine.is_some() {
        s.manager_ui.call = None;
        s.manager_ui.caption = "Moved to another client".into();
        s.manager_ui.caption_user = false;
        s.model.bump();
        return;
    }
    if mine.is_none() || call != mine.as_deref() { return; }
    match ty {
        "manager.state" => {
            if d.get("active").and_then(Value::as_bool) == Some(false) { s.manager_ui.call = None; s.manager_ui.phase = "idle".into(); return; }
            s.manager_ui.phase = d.get("phase").and_then(Value::as_str).unwrap_or("idle").to_owned();
            s.manager_ui.error = d.get("error").filter(|e| !e.is_null()).map(|e| e["message"].as_str().or_else(|| e.as_str()).unwrap_or("Manager error").to_owned());
        }
        "manager.caption" => {
            let text = d.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            if !text.is_empty() {
                s.manager_ui.caption = text.to_owned();
                s.manager_ui.caption_user = d.get("role").and_then(Value::as_str) == Some("user");
            }
        }
        "manager.speech" => {
            let text = d.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            if !text.is_empty() {
                if !s.manager_ui.caption.is_empty() && !s.manager_ui.caption_user { s.manager_ui.caption.push(' '); }
                s.manager_ui.caption.push_str(text);
                s.manager_ui.caption_user = false;
            }
        }
        "manager.card" => {
            s.manager_ui.card = d.get("card").filter(|c| !c.is_null()).cloned();
            if s.manager_ui.card.is_some() { s.manager_ui.open = true; }
        }
        _ => {}
    }
    s.model.bump();
}

pub fn dismiss_card(s: &mut State) {
    let Some(card) = s.manager_ui.card.take() else { return };
    let Some(stream) = s.stream_id.clone() else { return };
    let id = card["id"].as_str().unwrap_or_default().to_owned();
    net::send(&s.handle, "POST", "/api/manager/card/dismiss", Some(json!({"stream_id": stream, "card_id": id})), |_: &mut State, _, _| {});
}

/// A numbered card row: open that session and dismiss the card.
pub fn pick_row(s: &mut State, n: i64) {
    let Some(card) = s.manager_ui.card.clone() else { return };
    let rows: Vec<Value> = if card["type"] == "sessions" {
        card["rows"].as_array().cloned().unwrap_or_default()
    } else {
        ["needs_you", "running", "finished"].iter().flat_map(|k| card["columns"][*k].as_array().cloned().unwrap_or_default()).collect()
    };
    let Some(row) = rows.into_iter().find(|r| r["n"].as_i64() == Some(n)) else { return };
    let Some(id) = row["session_id"].as_str().map(str::to_owned) else { return };
    if !s.model.sessions.contains_key(&id) {
        s.manager_ui.notice = Some("That session no longer exists.".into());
        return;
    }
    dismiss_card(s);
    s.manager_ui.open = false;
    app::open_session(s, id);
}

pub fn card_title(card: &Value) -> String {
    if let Some(t) = card["title"].as_str().filter(|t| !t.trim().is_empty()) { return t.to_owned(); }
    match card["type"].as_str().unwrap_or("") {
        "board" => card["project"].as_str().map_or("Sessions".into(), |p| format!("Sessions in {p}")),
        "sessions" => "Matching sessions".into(),
        "approval" => "Approval".into(),
        "question" => "Question".into(),
        "diagram" => "Diagram".into(),
        "excerpt" => "Excerpt".into(),
        "note" => "Note".into(),
        _ => "Card".into(),
    }
}

pub fn column_of(state: &str) -> &'static str {
    match state { "needs_approval" | "needs_answer" | "blocked" | "failed" | "waiting" => "needs_you", "working" | "running" => "running", _ => "finished" }
}

pub fn state_word(state: &str) -> String {
    match state {
        "needs_approval" => "needs approval", "needs_answer" => "needs an answer", "working" => "running", "finished_unread" => "finished",
        other => return other.replace('_', " "),
    }.to_owned()
}

pub fn command(s: &mut State, id: &str, _tx: &mut Tx) -> bool {
    match id {
        "manager.header" => { toggle(s); true }
        "manager.card_dismiss" => { dismiss_card(s); true }
        "manager.open_session" => {
            let mid = s.manager.as_ref().and_then(|m| m.get("session_id").or_else(|| m.pointer("/call/session_id")).and_then(Value::as_str).map(str::to_owned));
            match mid { Some(m) => app::open_session(s, m), None => s.notice = Some("The Manager has no session yet.".into()) }
            true
        }
        _ => false,
    }
}

/// `via Manager` for a timeline message's origin (the rows render it for every non-user origin).
pub fn via_label(origin: Option<&str>) -> Option<&'static str> {
    matches!(origin, Some("manager")).then_some("via Manager")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cards_have_nsh_titles_and_states() {
        assert_eq!(card_title(&json!({"type":"board","project":"repo"})), "Sessions in repo");
        assert_eq!(card_title(&json!({"type":"approval","title":"Run?"})), "Run?");
        assert_eq!(column_of("needs_approval"), "needs_you");
        assert_eq!(column_of("working"), "running");
        assert_eq!(state_word("needs_answer"), "needs an answer");
        assert_eq!(via_label(Some("manager")), Some("via Manager"));
        assert_eq!(via_label(Some("user")), None);
    }
}
