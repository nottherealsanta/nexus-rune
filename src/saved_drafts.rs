//! The phone web app's unsent text, kept in this browser so a reload, an update or iOS closing the page never
//! loses it. Text only: pictures, long pastes and half-chosen answers stay in memory (`alerts::unsent`).
use std::collections::BTreeMap;

use rune::TextEdit;
use serde_json::{Value, json};

use crate::app::State;

const VERSION: u64 = 1;
/// Past this the drafts stay in memory only, and hold an update's Reload as they did before.
const MAX_BYTES: usize = 256 * 1024;
/// The new-session draft's key; no session has it.
const NEW: &str = "";
#[cfg(target_arch = "wasm32")]
const KEY: &str = "nexus.rune.drafts";

#[derive(Default)]
pub struct SavedDrafts {
    /// The stored copy has been read, so writing cannot wipe what it held.
    loaded: bool,
    /// Core refused this client: nothing more is read or stored by this page.
    forgotten: bool,
    written: Option<Written>,
}

/// The last write tried. It is not tried again until the Core or the drafts differ.
struct Written {
    core: String,
    drafts: BTreeMap<String, String>,
    stored: bool,
}

/// Every unsent text and the key it is kept under.
fn current(s: &State) -> BTreeMap<&str, &str> {
    let mut out: BTreeMap<&str, &str> = s.drafts.iter().map(|(id, d)| (id.as_str(), d.text.as_str())).collect();
    // An edit of a waiting message is Core's text and an answer belongs to its question: neither is a draft.
    if s.editing.is_none() {
        let draft = s.asks.normal_draft.as_ref().map_or(&s.draft, |n| &n.draft);
        out.insert(s.model.selected().unwrap_or(NEW), draft.text.as_str());
    }
    out.retain(|_, text| !text.trim().is_empty());
    out
}

fn same(now: &BTreeMap<&str, &str>, written: &BTreeMap<String, String>) -> bool {
    now.len() == written.len() && now.iter().zip(written).all(|((a, b), (c, d))| a == c && b == d)
}

fn encode(drafts: &BTreeMap<&str, &str>, core: &str) -> Option<String> {
    let text = json!({"v": VERSION, "core": core, "drafts": drafts}).to_string();
    (text.len() <= MAX_BYTES).then_some(text)
}

/// Put stored drafts back where they were typed. Text already in place wins.
fn restore(s: &mut State, text: &str, core: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return };
    if v["v"].as_u64() != Some(VERSION) || v["core"].as_str() != Some(core) { return; }
    for (id, draft) in v["drafts"].as_object().into_iter().flatten() {
        let Some(draft) = draft.as_str() else { continue };
        let here = s.model.selected().unwrap_or(NEW) == id;
        if here {
            if s.draft.text.is_empty() { s.draft = TextEdit::new(draft); }
        } else if id != NEW {
            s.drafts.entry(id.clone()).or_insert_with(|| TextEdit::new(draft));
        }
    }
}

/// Whether every draft's text is stored, so a reload brings it back.
pub fn holds(s: &State) -> bool { holds_for(s, crate::net::current_core_url().as_deref()) }

fn holds_for(s: &State, core: Option<&str>) -> bool {
    if !s.saved_drafts.loaded || s.editing.is_some() { return false; }
    let now = current(s);
    match &s.saved_drafts.written {
        Some(w) => w.stored && core == Some(w.core.as_str()) && same(&now, &w.drafts),
        None => now.is_empty(),
    }
}

/// Store what changed. Called every frame: the page may be gone right after the last key.
pub fn poll(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    poll_with(
        s,
        crate::net::current_core_url().as_deref(),
        || crate::saved_list::storage("getItem", &[KEY.into()]).and_then(|v| v.as_string()),
        |text| match text {
            Some(text) => crate::saved_list::storage("setItem", &[KEY.into(), text.into()]).is_some(),
            None => crate::saved_list::storage("removeItem", &[KEY.into()]).is_some(),
        },
    );
    #[cfg(not(target_arch = "wasm32"))]
    let _ = s;
}

/// `read` gets the stored copy; `write` replaces it, or removes it when given nothing.
#[cfg_attr(not(any(test, target_arch = "wasm32")), allow(dead_code))]
fn poll_with(s: &mut State, core: Option<&str>, read: impl FnOnce() -> Option<String>, mut write: impl FnMut(Option<&str>) -> bool) {
    if s.saved_drafts.forgotten || !s.is_phone() { return; }
    // Not at start: a phone held sideways only becomes phone-sized once laid out or turned.
    if !s.saved_drafts.loaded {
        if let Some(text) = read()
            && let Some(core) = core
        {
            restore(s, &text, core);
        }
        s.saved_drafts.loaded = true;
    }
    let Some(core) = core else { return };
    let now = current(s);
    match &s.saved_drafts.written {
        Some(w) if w.core == core && same(&now, &w.drafts) => return,
        None if now.is_empty() => return,
        _ => {}
    }
    let stored = encode(&now, core).is_some_and(|text| write(Some(&text)));
    // An older, shorter copy must not come back on a reload.
    if !stored { write(None); }
    let drafts = now.into_iter().map(|(a, b)| (a.to_owned(), b.to_owned())).collect();
    s.saved_drafts.written = Some(Written { core: core.to_owned(), drafts, stored });
}

/// The session was deleted: its text goes, from storage too at the next poll. `shown` when it filled the composer.
pub fn drop_session(s: &mut State, id: &str, shown: bool) {
    s.drafts.remove(id);
    s.drafts.remove(&format!("held:{id}"));
    if !shown { return; }
    // Left in the composer it would now count as the new session's text.
    match s.asks.normal_draft.as_mut() {
        Some(n) => n.draft.clear(),
        None => s.draft.clear(),
    }
}

/// Core no longer accepts this client: nothing typed for it stays in the browser. The open page keeps its text.
pub fn forget(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    let _ = crate::saved_list::storage("removeItem", &[KEY.into()]);
    s.saved_drafts = SavedDrafts { forgotten: true, ..Default::default() };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.phone_layout.set(true);
        s.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1}, "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "a", "project_id": "p", "title": "A", "status": "idle"}, {"id": "b", "project_id": "p", "title": "B", "status": "idle"}],
            "running": [], "approvals": [], "questions": []
        }));
        s
    }

    #[test]
    fn unsent_text_comes_back_where_it_was_typed() {
        let mut s = state();
        s.model.select(Some("a".into()));
        s.draft = TextEdit::new("half a thought");
        s.drafts.insert("b".into(), TextEdit::new("another"));
        s.drafts.insert("empty".into(), TextEdit::new("  "));
        let text = encode(&current(&s), "http://core").unwrap();

        let mut back = state();
        restore(&mut back, &text, "http://another");
        assert!(back.drafts.is_empty(), "another Core's drafts");
        back.drafts.insert("b".into(), TextEdit::new("newer"));
        restore(&mut back, &text, "http://core");
        assert_eq!(back.drafts["a"].text, "half a thought");
        assert_eq!(back.drafts["b"].text, "newer", "text already there wins");
        assert!(!back.drafts.contains_key("empty") && back.draft.text.is_empty());
    }

    #[test]
    fn a_new_sessions_text_returns_to_the_composer() {
        let mut s = state();
        s.draft = TextEdit::new("start this");
        let text = encode(&current(&s), "http://core").unwrap();
        let mut back = state();
        restore(&mut back, &text, "http://core");
        assert_eq!(back.draft.text, "start this");
    }

    #[test]
    fn an_edit_of_a_waiting_message_is_not_stored_and_is_not_safe_to_reload() {
        let mut s = state();
        s.saved_drafts.loaded = true;
        s.model.select(Some("a".into()));
        assert!(holds(&s));
        s.draft = TextEdit::new("queued words");
        assert!(!holds(&s), "typed but not written yet");
        s.editing = Some(crate::compose::Editing { session: "a".into(), id: "inp".into() });
        assert!(current(&s).is_empty() && !holds(&s));
    }

    #[test]
    fn oversized_drafts_stay_in_memory() {
        let big = "x".repeat(MAX_BYTES);
        assert!(encode(&BTreeMap::from([("a", big.as_str())]), "http://core").is_none());
    }

    /// One poll against `stored`, with writes failing when `fail`; returns how many writes were tried.
    fn tick(s: &mut State, core: &str, stored: &mut Option<String>, fail: bool) -> usize {
        let mut tries = 0;
        let before = stored.clone();
        poll_with(s, Some(core), || before, |text| {
            if text.is_some() { tries += 1; }
            if text.is_some() && fail { return false; }
            *stored = text.map(str::to_owned);
            true
        });
        tries
    }

    #[test]
    fn a_core_switch_rewrites_every_draft_under_the_new_core() {
        let (mut s, mut stored) = (state(), None);
        s.drafts.insert("a".into(), TextEdit::new("for a"));
        tick(&mut s, "http://one", &mut stored, false);
        assert!(holds_for(&s, Some("http://one")));
        assert!(!holds_for(&s, Some("http://two")));
        assert_eq!(tick(&mut s, "http://two", &mut stored, false), 1);
        assert!(holds_for(&s, Some("http://two")));
        let mut back = state();
        restore(&mut back, stored.as_deref().unwrap(), "http://two");
        assert_eq!(back.drafts["a"].text, "for a");
    }

    #[test]
    fn oversized_text_clears_the_older_stored_copy() {
        let (mut s, mut stored) = (state(), None);
        s.draft = TextEdit::new("short");
        tick(&mut s, "http://core", &mut stored, false);
        assert!(stored.is_some());
        s.draft = TextEdit::new("x".repeat(MAX_BYTES));
        assert_eq!(tick(&mut s, "http://core", &mut stored, false), 0);
        assert!(stored.is_none() && !holds_for(&s, Some("http://core")));
    }

    #[test]
    fn a_failed_write_clears_the_copy_and_waits_for_a_change() {
        let (mut s, mut stored) = (state(), None);
        s.draft = TextEdit::new("short");
        tick(&mut s, "http://core", &mut stored, false);
        s.draft = TextEdit::new("short and longer");
        assert_eq!(tick(&mut s, "http://core", &mut stored, true), 1);
        assert!(stored.is_none() && !holds_for(&s, Some("http://core")));
        assert_eq!(tick(&mut s, "http://core", &mut stored, false), 0, "nothing changed");
        s.draft = TextEdit::new("changed");
        assert_eq!(tick(&mut s, "http://core", &mut stored, false), 1);
        assert!(holds_for(&s, Some("http://core")));
    }

    #[test]
    fn the_stored_copy_is_read_once_and_only_in_the_phone_layout() {
        let mut from = state();
        from.draft = TextEdit::new("kept");
        let text = encode(&current(&from), "http://core").unwrap();
        let mut s = state();
        let reads = std::cell::Cell::new(0);
        let mut run = |s: &mut State| poll_with(s, Some("http://core"), || { reads.set(reads.get() + 1); Some(text.clone()) }, |_| true);
        s.phone_layout.set(false);
        run(&mut s);
        assert!(reads.get() == 0 && s.draft.text.is_empty() && !holds_for(&s, Some("http://core")));
        s.phone_layout.set(true);
        run(&mut s);
        assert_eq!(s.draft.text, "kept");
        s.draft.clear();
        run(&mut s);
        assert!(reads.get() == 1 && s.draft.text.is_empty());
        forget(&mut s);
        run(&mut s);
        assert_eq!(reads.get(), 1, "a refused client is left alone");
    }

    #[test]
    fn a_deleted_sessions_text_goes_and_anothers_stays() {
        for shown in [false, true] {
            let (mut s, mut stored) = (state(), None);
            if shown {
                s.model.select(Some("a".into()));
                s.draft = TextEdit::new("for a");
            } else {
                s.drafts.insert("a".into(), TextEdit::new("for a"));
            }
            s.drafts.insert("b".into(), TextEdit::new("for b"));
            tick(&mut s, "http://core", &mut stored, false);
            let event = json!({"type": "session.deleted", "data": {"id": "a"}});
            crate::app::on_sync(&mut s, crate::net::SyncMsg::Event(event), &mut rune::Tx::default());
            tick(&mut s, "http://core", &mut stored, false);
            let v: Value = serde_json::from_str(stored.as_deref().unwrap()).unwrap();
            assert_eq!(v["drafts"], json!({"b": "for b"}), "shown: {shown}");
        }
    }
}
