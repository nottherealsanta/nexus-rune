//! OS notifications (`nexus-nsh/src/os-notify.ts`): permission on first use, only when the app is
//! not in front (or the session is not the one on screen), and a click opens the session.
//!
//! Native (macOS/Windows/Linux) uses Rune's own `rune-notify`; the browser uses the Notification
//! API and reopens the app at `?session=`. A phone or PWA gets Core's push instead (plans/63).

use serde_json::Value;

use crate::app::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Finished, Input }

impl Kind {
    fn word(self) -> &'static str { match self { Kind::Finished => "Finished", Kind::Input => "Needs your input" } }
    fn id(self) -> &'static str { match self { Kind::Finished => "finished", Kind::Input => "input" } }
}

/// Install the click handler, called once at launch (native).
#[cfg(not(target_arch = "wasm32"))]
pub fn install(handle: &rune::AppHandle<State>) {
    let h = handle.clone();
    rune_notify::on_click(move |click| {
        let session = click.get("session").map(str::to_owned)
            .or_else(|| click.id.split_once(':').map(|(_, id)| id.to_owned()));
        let Some(id) = session.filter(|id| !id.is_empty()) else { return };
        rune_notify::bring_to_front();
        h.update(move |s, _| crate::app::open_session(s, id.clone()));
    });
}

#[cfg(target_arch = "wasm32")]
pub fn install(_: &rune::AppHandle<State>) {}

/// Whether this app is in front with a window focused right now.
pub fn focused() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    { rune_notify::app_focused() }
    #[cfg(target_arch = "wasm32")]
    { web_focused() }
}

#[cfg(target_arch = "wasm32")]
fn web_focused() -> bool {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(w) = web_sys::window() else { return false };
    let Ok(doc) = js_sys::Reflect::get(&w, &JsValue::from_str("document")) else { return false };
    let visible = js_sys::Reflect::get(&doc, &JsValue::from_str("visibilityState")).ok()
        .and_then(|v| v.as_string()).as_deref() == Some("visible");
    let focused = js_sys::Reflect::get(&doc, &JsValue::from_str("hasFocus")).ok()
        .and_then(|f| f.dyn_ref::<js_sys::Function>().map(|f| f.call0(&doc).ok()))
        .flatten().and_then(|v| v.as_bool()).unwrap_or(false);
    visible && focused
}

/// Whether a session's events may notify: never for General sessions, nor on the phone or PWA (Core pushes there).
fn notifies(s: &State, session: &str) -> bool {
    !s.is_phone() && !pwa() && !s.model.is_general(session)
}

/// A session finished or needs input: notify unless it is the session on screen while in front.
pub fn notify_session(s: &State, kind: Kind, session: &str) {
    if session.is_empty() || !notifies(s, session) { return; }
    let viewed = s.model.selected() == Some(session);
    if viewed && focused() { return; }
    let title = session_title(s, session);
    show(&title, kind.word(), &format!("{}:{session}", kind.id()), session);
}

fn session_title(s: &State, session: &str) -> String {
    s.model.sessions.get(session).map(|x| if x.title.is_empty() { "Nexus".to_owned() } else { x.title.clone() })
        .unwrap_or_else(|| "Nexus".into())
}

/// The body of a failed turn's notification: it says failed and why, like the TUI's "failed" notice.
pub fn failure_body(error: &str) -> String {
    let error = error.trim();
    if error.is_empty() { "Failed".into() } else { format!("Failed: {error}") }
}

/// A session's turn failed: notify unless it is the session on screen while in front.
pub fn notify_failed(s: &State, session: &str, error: &str) {
    if session.is_empty() || !notifies(s, session) { return; }
    let viewed = s.model.selected() == Some(session);
    if viewed && focused() { return; }
    let title = session_title(s, session);
    show(&title, &failure_body(error), "failed", session);
}

/// The body of a scheduled send's failure: its project, then Core's reason.
pub fn scheduled_failure_body(project: &str, error: &str) -> String {
    let project = project.trim();
    let error = error.trim();
    match (project.is_empty(), error.is_empty()) {
        (false, false) => format!("{project}: {error}"),
        (false, true) => project.to_owned(),
        (true, false) => error.to_owned(),
        (true, true) => "No reason was reported".into(),
    }
}

/// A scheduled send could not start its session; there is no session to open, so it never takes focus.
pub fn notify_scheduled_failed(s: &State, project: &str, error: &str) {
    if s.is_phone() || pwa() { return; }
    let id = format!("scheduled-failed-{}", crate::fmt::now() as i64);
    show("Scheduled message not sent", &scheduled_failure_body(project, error), &id, "");
}

/// An automation's notification (docs/automations.md): skipped while its run is in front.
pub fn notify_automation(s: &State, data: &Value) {
    if s.is_phone() || pwa() { return; }
    let title = data.get("title").and_then(Value::as_str).unwrap_or("Nexus");
    let message = data.get("message").and_then(Value::as_str).unwrap_or_default();
    let session = data.get("session_id").or_else(|| data.get("session")).and_then(Value::as_str).unwrap_or_default();
    if !notifies(s, session) { return; }
    if !session.is_empty() && s.model.selected() == Some(session) && focused() { return; }
    let id = format!("automation-{}", crate::fmt::now() as i64);
    show(title, message, &id, session);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_sessions_do_not_notify() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        for (id, kind) in [("m", "manager"), ("c", "chat"), ("u", "user")] {
            s.model.apply(&serde_json::json!({"type":"session.created", "data":{"id":id, "kind":kind, "revision":1}}));
        }
        assert!(!notifies(&s, "m") && !notifies(&s, "c"));
        assert!(notifies(&s, "u") && notifies(&s, ""));
    }

    #[test]
    fn failure_bodies_say_failed_with_the_reason() {
        assert_eq!(failure_body("ReadError"), "Failed: ReadError");
        assert_eq!(failure_body("  "), "Failed");
        assert_eq!(scheduled_failure_body("smoke", "provider signed out"), "smoke: provider signed out");
        assert_eq!(scheduled_failure_body("smoke", ""), "smoke");
    }
}

#[cfg(target_arch = "wasm32")]
fn pwa() -> bool { crate::phone_push::is_pwa() }
#[cfg(not(target_arch = "wasm32"))]
fn pwa() -> bool { false }

#[cfg(not(target_arch = "wasm32"))]
fn show(title: &str, body: &str, id: &str, session: &str) {
    let n = rune_notify::Notification::new(id.to_owned(), title.to_owned()).body(body.to_owned())
        .info("session", session.to_owned());
    rune_notify::permission(move |permission| {
        if permission.is_allowed() { rune_notify::post(&n); }
        else if permission == rune_notify::Permission::NotDetermined {
            rune_notify::request_permission(move |asked| { if asked.is_allowed() { rune_notify::post(&n); } });
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn show(title: &str, body: &str, id: &str, session: &str) {
    let js = |v: &str| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into());
    let script = format!(r#"(async () => {{
        if (!("Notification" in window)) return;
        if (Notification.permission === "default") {{ try {{ await Notification.requestPermission(); }} catch (e) {{}} }}
        if (Notification.permission !== "granted") return;
        const n = new Notification({title}, {{ body: {body}, tag: {id} }});
        n.onclick = () => {{ window.focus(); const u = new URL(location.href); u.searchParams.set("session", {session}); location.href = u.toString(); }};
    }})();"#, title = js(title), body = js(body), id = js(id), session = js(session));
    let _ = js_sys::eval(&script);
}
