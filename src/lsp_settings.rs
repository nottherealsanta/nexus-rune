//! Settings > Tools > Language servers (desktop and web): Core's `/api/lsp` rows, their switches
//! and actions, and the refresh while the page shows them.

use std::collections::HashSet;

use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};
use serde_json::Map;

use crate::app::{self, Centre, State};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const REFRESH_SECS: f64 = 5.0;
/// The busy key of the global switch; a language id is never empty.
const GLOBAL: &str = "";

#[derive(Default)]
pub struct Lsp {
    data: Option<Value>,
    /// This Core has no `/api/lsp`.
    missing: bool,
    loading: bool,
    /// A read was asked for while one was in flight.
    again: bool,
    /// Moves when an action starts or ends, so a read that crossed it is dropped.
    generation: u64,
    busy: HashSet<String>,
    /// Language switches in flight: Core rewrites config.toml for each, so the revision read is stale.
    patching: HashSet<String>,
    /// The read after the latest of them, until it answers.
    reread: Option<u64>,
    rereads: u64,
    /// Config writes waiting for that revision.
    held: Map<String, Value>,
    fetched: f64,
    error: Option<String>,
}

/// What one language's row shows and offers.
#[derive(Debug, PartialEq)]
struct Server {
    /// `None` is Core's row for a config error.
    language: Option<String>,
    name: String,
    state: String,
    text: String,
    enabled: bool,
    copy: Option<String>,
    stop: bool,
}

fn server(v: &Value) -> Server {
    let language = v["language"].as_str().map(str::to_owned);
    let state = v["state"].as_str().unwrap_or("unknown").to_owned();
    let reason = v["reason"].as_str().filter(|r| !r.is_empty());
    let Some(id) = language.clone() else {
        return Server { language, name: "Configuration".into(), state: "failed".into(),
            text: format!("Failed: {}", reason.unwrap_or("the language server settings could not be read")),
            enabled: false, copy: None, stop: false };
    };
    let mut line = match state.as_str() {
        "disabled" => "Off".to_owned(),
        "not_installed" => "Not installed".into(),
        "ready" => "Ready to start".into(),
        "indexing" => "Indexing".into(),
        "running" => match v["memory_mb"].as_f64() {
            Some(mb) if mb >= 1024.0 => format!("Running · {:.1} GB", mb / 1024.0),
            Some(mb) => format!("Running · {:.0} MB", mb),
            None => "Running".into(),
        },
        "failed" => reason.map_or_else(|| "Failed".into(), |r| format!("Failed: {r}")),
        other => crate::rows::capitalise(other),
    };
    let roots = v["roots"].as_array().map_or(0, Vec::len);
    if roots > 1 { line.push_str(&format!(" · {roots} projects")); }
    let copy = (state == "not_installed").then(|| v["install_command"].as_str().filter(|c| !c.is_empty()).map(str::to_owned)).flatten();
    let stop = matches!(state.as_str(), "running" | "indexing");
    Server { name: crate::rows::capitalise(&id), language, text: line, enabled: v["enabled"] != false, copy, stop, state }
}

fn enabled(s: &State) -> bool {
    crate::settings::config_value(s, "lsp.enabled").and_then(Value::as_bool).unwrap_or(false)
}

/// Whether the rows under the global switch show: it is on, or this Core cannot list them.
pub fn rows_shown(s: &State) -> bool { s.lsp.missing || enabled(s) }

/// This Core has no language servers to switch.
pub fn missing(s: &State) -> bool { s.lsp.missing }

/// The global switch cannot be pressed.
pub fn switch_blocked(s: &State) -> bool { s.lsp.busy.contains(GLOBAL) }

/// Settings opened: forget an older Core's answer and read again.
pub fn open(s: &mut State) {
    s.lsp.missing = false;
    load(s);
}

/// Read the rows, never two reads at once.
pub fn load(s: &mut State) {
    if s.lsp.missing { return; }
    if s.lsp.loading { s.lsp.again = true; return; }
    s.lsp.loading = true;
    s.lsp.again = false;
    s.lsp.fetched = crate::fmt::now();
    let generation = s.lsp.generation;
    net::send_detailed(&s.handle, "GET", "/api/lsp", None, move |s: &mut State, r, _| loaded(s, generation, r));
}

fn loaded(s: &mut State, generation: u64, r: Result<Value, net::ApiError>) {
    s.lsp.loading = false;
    match r {
        Err(e) if e.status == Some(404) => { s.lsp.missing = true; s.lsp.data = None; s.lsp.error = None; }
        _ if generation != s.lsp.generation => {}
        Ok(v) => { s.lsp.data = Some(v); s.lsp.error = None; }
        Err(e) => s.lsp.error = Some(e.message),
    }
    if s.lsp.again { load(s); }
}

/// Whether the five second refresh is due: only while the Tools page shows and the switch is on.
fn due(s: &State, now: f64) -> bool {
    let visible = s.centre == Centre::Settings && !s.is_phone() && s.settings_section == "tools"
        && s.settings_search.text.trim().is_empty() && s.provider_detail.is_none();
    visible && enabled(s) && !s.lsp.missing && !s.lsp.loading && s.lsp.busy.is_empty() && now - s.lsp.fetched >= REFRESH_SECS
}

pub fn poll(s: &mut State) {
    if due(s, crate::fmt::now()) { load(s); }
}

/// Claim a control for a request; `false` while it already has one in flight.
fn start(s: &mut State, key: &str) -> bool {
    if !s.lsp.busy.insert(key.to_owned()) { return false; }
    s.lsp.generation += 1;
    true
}

/// An action answered: show its payload, or say why it failed and read the actual state back.
/// Returns a held config write that can now go.
fn finished(s: &mut State, key: &str, r: Result<Value, String>) -> Option<Value> {
    s.lsp.busy.remove(key);
    s.lsp.generation += 1;
    let switched = s.lsp.patching.remove(key);
    match r {
        Ok(v) => {
            s.lsp.data = Some(v);
            s.lsp.error = None;
            if switched { reread(s); }
        }
        Err(e) => { s.notice = Some(format!("Language servers: {e}")); load(s); }
    }
    release(s)
}

fn reread(s: &mut State) {
    s.lsp.rereads += 1;
    let id = s.lsp.rereads;
    s.lsp.reread = Some(id);
    app::load_config_then(s, move |s| {
        let body = config_read(s, id);
        send_config(s, body);
    });
}

fn config_read(s: &mut State, id: u64) -> Option<Value> {
    if s.lsp.reread == Some(id) { s.lsp.reread = None; }
    release(s)
}

fn config_body(s: &State, set: Map<String, Value>) -> Value {
    let revision = s.config.as_ref().and_then(|c| c.get("revision").cloned()).unwrap_or(Value::Null);
    json!({"expected_revision": revision, "set": set, "unset": []})
}

fn stale(s: &State) -> bool { !s.lsp.patching.is_empty() || s.lsp.reread.is_some() }

/// The `PATCH /api/config` body to send now, or `None` while the write has to wait for the revision.
pub fn write_config(s: &mut State, path: &str, value: Value) -> Option<Value> {
    s.lsp.held.insert(path.to_owned(), value);
    release(s)
}

/// Held writes go as one request, so they cannot conflict with each other.
fn release(s: &mut State) -> Option<Value> {
    if stale(s) || s.lsp.held.is_empty() { return None; }
    let set = std::mem::take(&mut s.lsp.held);
    Some(config_body(s, set))
}

pub fn send_config(s: &mut State, body: Option<Value>) {
    let Some(body) = body else { return };
    let global = body["set"].get("lsp.enabled").is_some();
    net::send(&s.handle, "PATCH", "/api/config", Some(body), move |s: &mut State, r, _| {
        if global { switched(s, r) } else { app::config_written(s, r) }
    });
}

fn request(s: &mut State, language: &str, method: &'static str, path: String, body: Value) {
    if !start(s, language) { return; }
    if method == "PATCH" { s.lsp.patching.insert(language.to_owned()); }
    let language = language.to_owned();
    net::send(&s.handle, method, path, Some(body), move |s: &mut State, r, _| {
        let body = finished(s, &language, r);
        send_config(s, body);
    });
}

fn switch_server(s: &mut State, language: &str, on: bool) {
    request(s, language, "PATCH", format!("/api/lsp/{language}"), json!({"enabled": on}));
}

fn stop_server(s: &mut State, language: &str) {
    request(s, language, "POST", format!("/api/lsp/{language}/stop"), json!({}));
}

/// The global switch: `lsp.enabled`, then the rows again.
pub fn set_enabled(s: &mut State, on: bool) {
    if !start(s, GLOBAL) { return; }
    let body = write_config(s, "lsp.enabled", json!(on));
    send_config(s, body);
}

fn switched(s: &mut State, r: Result<Value, String>) {
    s.lsp.busy.remove(GLOBAL);
    s.lsp.generation += 1;
    match r {
        Ok(v) => { s.config = Some(v); s.model.bump(); }
        Err(e) => { s.notice = Some(format!("Language servers: {e}")); app::load_config(s); }
    }
    load(s);
}

fn button(label: &str, name: String, key: String, t: &Tokens) -> El {
    el().key(key).h(30.0).px(12.0).w_fit().center().radius(crate::metrics::RADIUS_CONTROL)
        .fill(t.panel).border(1.0, t.border).hover_fill(t.raised).role("button").label(name)
        .child(text(label.to_owned()).font(BASE).color(t.text))
}

fn divider(t: &Tokens) -> El {
    row().w_full().px(16.0).child(el().h(1.0).grow(1.0).fill(t.border))
}

fn message(key: &str, value: String, t: &Tokens) -> El {
    row().key(key.to_owned()).w_full().min_h(52.0).px(16.0).py(14.0)
        .child(text(value).font(META).color(t.muted).wrap().grow(1.0).shrink().min_w(0.0))
}

fn server_row(s: &State, v: Server, k: &Kit, t: &Tokens) -> El {
    let id = v.language.clone().unwrap_or_default();
    let tone = match v.state.as_str() {
        "running" => t.success,
        "indexing" => t.warning,
        "failed" => t.error,
        _ => t.muted,
    };
    let line = row().w_full().gap(8.0).items_start()
        .child(el().pt(5.0).child(el().size(7.0, 7.0).radius(3.5).fill(tone)))
        .child(text(v.text.clone()).font(META).color(if v.state == "failed" { t.error } else { t.muted }).wrap().grow(1.0).shrink().min_w(0.0));
    let words = col().gap(3.0).grow(1.0).shrink().min_w(0.0)
        .child(text(v.name.clone()).font(BASE_MED).color(t.text))
        .child(line);
    let mut right = row().gap(12.0).center_y();
    let busy = s.lsp.busy.contains(&id);
    if let Some(command) = v.copy {
        right = right.child(button("Copy install command", format!("Copy {} install command", v.name), format!("lsp-copy-{id}"), t)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.copy(command.clone());
                s.notice = Some("Install command copied".into());
            }));
    }
    if v.stop {
        let language = id.clone();
        let b = button("Stop", format!("Stop {} language server", v.name), format!("lsp-stop-{id}"), t);
        right = right.child(if busy { b.disabled(true).opacity(0.45) } else { b.on_press(move |s: &mut State| stop_server(s, &language)) });
    }
    if v.language.is_some() {
        let mut neutral = k.clone();
        neutral.c.bg_accent = t.text;
        neutral.c.knob_on = t.canvas;
        if !s.resolved_dark.get() { neutral.c.layer_04 = t.border_strong; }
        neutral.metrics.switch_look = crate::theme::settings_kit(s.resolved_dark.get()).metrics.switch_look;
        let (language, on) = (id.clone(), v.enabled);
        let mut switch = rune_kit::Switch::new(on).flat().label(format!("{} language server", v.name)).hide_label();
        switch = if busy { switch.state(rune_kit::State::Disabled) } else { switch.on_toggle(move |s: &mut State| switch_server(s, &language, !on)) };
        right = right.child(switch.build(&neutral).key(format!("lsp-switch-{id}")));
    }
    row().key(format!("lsp-row-{id}")).w_full().min_h(52.0).px(16.0).py(14.0).gap(24.0).center_y()
        .child(words)
        .child(right)
}

/// The language rows, appended to the group card under the global switch.
pub fn rows(s: &State, mut card: El, first: &mut bool, k: &Kit, t: &Tokens) -> El {
    let mut list = Vec::new();
    if s.lsp.missing {
        list.push(message("lsp-missing", "Restart Core to see language servers".into(), t));
    } else if let Some(data) = &s.lsp.data {
        list.extend(data["servers"].as_array().into_iter().flatten().map(|v| server_row(s, server(v), k, t)));
    } else {
        let value = s.lsp.error.as_ref().map_or_else(|| "Loading…".to_owned(), |e| format!("Could not read language servers: {e}"));
        list.push(message("lsp-loading", value, t));
    }
    for item in list {
        if !*first { card = card.child(divider(t)); }
        *first = false;
        card = card.child(item);
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::rune_a11y::Role;

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.config = Some(json!({"revision": 1, "values": {"lsp": {"enabled": true}}}));
        s.centre = Centre::Settings;
        s.settings_section = "tools".into();
        s
    }

    fn row_of(language: &str, state: &str) -> Value {
        json!({"language": language, "enabled": state != "disabled", "state": state, "memory_mb": null,
            "roots": [], "reason": null, "install_command": "rustup component add rust-analyzer"})
    }

    fn view(mut s: State) -> rune::Runtime<State> {
        s.centre = Centre::Settings;
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let (k, t) = (crate::theme::settings_kit(false), crate::theme::tokens(false));
            rows(s, col().w_full(), &mut true, k, t)
        };
        let mut rt = rune::Runtime::new(s, render, (700.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    /// Every labelled node: role, label, disabled.
    fn nodes(rt: &mut rune::Runtime<State>) -> Vec<(Role, String, bool)> {
        rt.accessibility_tree().nodes.iter()
            .filter_map(|(_, n)| n.label().map(|l| (n.role(), l.to_string(), n.is_disabled()))).collect()
    }

    fn has(rt: &mut rune::Runtime<State>, label: &str) -> bool { nodes(rt).iter().any(|n| n.1 == label) }

    #[test]
    fn each_state_has_its_text_and_actions() {
        let cases = [
            ("disabled", "Off", false, false),
            ("not_installed", "Not installed", true, false),
            ("ready", "Ready to start", false, false),
            ("indexing", "Indexing", false, true),
            ("running", "Running", false, true),
            ("failed", "Failed", false, false),
        ];
        for (state, expected, copy, stop) in cases {
            let v = server(&row_of("rust", state));
            assert_eq!((v.text.as_str(), v.copy.is_some(), v.stop), (expected, copy, stop), "{state}");
            assert_eq!(v.name, "Rust");
        }
        let mut failed = row_of("python", "failed");
        failed["reason"] = json!("exited with code 1");
        assert_eq!(server(&failed).text, "Failed: exited with code 1");
        let mut running = row_of("python", "running");
        for (mb, expected) in [(640, "Running · 640 MB"), (1023, "Running · 1023 MB"), (1024, "Running · 1.0 GB"), (2560, "Running · 2.5 GB")] {
            running["memory_mb"] = json!(mb);
            assert_eq!(server(&running).text, expected);
        }
    }

    #[test]
    fn several_roots_are_counted_and_a_user_language_is_named_by_its_id() {
        let mut v = row_of("zig", "running");
        v["memory_mb"] = json!(640);
        v["roots"] = json!(["/a"]);
        assert_eq!(server(&v).text, "Running · 640 MB");
        v["roots"] = json!(["/a", "/b"]);
        assert_eq!(server(&v).text, "Running · 640 MB · 2 projects");
        assert_eq!(server(&v).name, "Zig");
    }

    #[test]
    fn a_disabled_server_still_running_shows_its_live_state_and_stop() {
        let mut v = row_of("rust", "running");
        v["enabled"] = json!(false);
        let shown = server(&v);
        assert!(!shown.enabled && shown.stop);
        assert_eq!(shown.text, "Running");
    }

    #[test]
    fn a_config_error_row_has_the_reason_and_no_controls() {
        let mut s = state();
        s.lsp.data = Some(json!({"enabled": true, "servers": [{"language": null, "enabled": false, "state": "failed", "reason": "lsp.x has no command"}]}));
        assert_eq!(server(&s.lsp.data.as_ref().unwrap()["servers"][0]).text, "Failed: lsp.x has no command");
        let mut rt = view(s);
        assert!(!nodes(&mut rt).iter().any(|n| matches!(n.0, Role::Button | Role::Switch)));
    }

    #[test]
    fn global_off_shows_only_the_switch() {
        let mut s = state();
        assert!(rows_shown(&s));
        s.config = Some(json!({"values": {"lsp": {"enabled": false}}}));
        assert!(!rows_shown(&s));
    }

    #[test]
    fn rows_offer_labelled_switches_and_buttons() {
        let mut s = state();
        s.lsp.data = Some(json!({"servers": [row_of("python", "running"), row_of("rust", "not_installed")]}));
        let mut rt = view(s);
        for label in ["Python language server", "Rust language server", "Stop Python language server", "Copy Rust install command"] {
            assert!(has(&mut rt, label), "{label}: {:?}", nodes(&mut rt));
        }
        assert!(!has(&mut rt, "Stop Rust language server") && !has(&mut rt, "Copy Python install command"));
    }

    #[test]
    fn copy_takes_the_exact_command() {
        let mut s = state();
        let v = row_of("rust", "not_installed");
        assert_eq!(server(&v).copy.as_deref(), Some("rustup component add rust-analyzer"));
        s.lsp.data = Some(json!({"servers": [v]}));
        let mut rt = view(s);
        rt.click("lsp-copy-rust");
        rt.update(|s, _| assert_eq!(s.notice.as_deref(), Some("Install command copied")));
    }

    #[test]
    fn a_request_in_flight_disables_only_its_row() {
        let mut s = state();
        s.lsp.data = Some(json!({"servers": [row_of("python", "running"), row_of("rust", "running")]}));
        assert!(start(&mut s, "python"));
        assert!(!start(&mut s, "python"), "no second request");
        let mut rt = view(s);
        let disabled: Vec<String> = nodes(&mut rt).into_iter().filter(|n| n.2).map(|n| n.1).collect();
        assert!(disabled.contains(&"Python language server".to_owned()), "{disabled:?}");
        assert!(disabled.contains(&"Stop Python language server".to_owned()), "{disabled:?}");
        assert!(!disabled.iter().any(|l| l.contains("Rust")), "{disabled:?}");
    }

    #[test]
    fn a_failed_action_shows_the_error_and_reads_the_actual_state() {
        let mut s = state();
        let actual = json!({"servers": [row_of("python", "running")]});
        s.lsp.data = Some(actual.clone());
        start(&mut s, "python");
        finished(&mut s, "python", Err("no".into()));
        assert_eq!(s.notice.as_deref(), Some("Language servers: no"));
        assert_eq!(s.lsp.data, Some(actual));
        assert!(s.lsp.busy.is_empty() && s.lsp.loading);
    }

    #[test]
    fn an_action_shows_its_payload_and_drops_an_older_read() {
        let mut s = state();
        load(&mut s);
        let generation = s.lsp.generation;
        start(&mut s, "python");
        finished(&mut s, "python", Ok(json!({"servers": [], "new": true})));
        loaded(&mut s, generation, Ok(json!({"servers": [], "new": false})));
        assert_eq!(s.lsp.data.as_ref().unwrap()["new"], true);
    }

    #[test]
    fn the_global_switch_is_blocked_in_flight_and_reads_again_afterwards() {
        let mut s = state();
        set_enabled(&mut s, false);
        assert!(switch_blocked(&s));
        switched(&mut s, Ok(json!({"revision": 2, "values": {"lsp": {"enabled": false}}})));
        assert!(!switch_blocked(&s) && s.lsp.loading && !rows_shown(&s));
        s.lsp.loading = false;
        set_enabled(&mut s, true);
        switched(&mut s, Err("conflict".into()));
        assert_eq!(s.notice.as_deref(), Some("Language servers: conflict"));
        assert!(!rows_shown(&s));
    }

    #[test]
    fn refreshes_every_five_seconds_only_on_the_visible_page_with_the_switch_on() {
        let mut s = state();
        s.lsp.fetched = 100.0;
        assert!(!due(&s, 104.9));
        assert!(due(&s, 105.0));
        s.settings_section = "mcp".into();
        assert!(!due(&s, 105.0));
        s.settings_section = "tools".into();
        s.centre = Centre::Session;
        assert!(!due(&s, 105.0));
        s.centre = Centre::Settings;
        s.settings_search = rune::TextEdit::new("theme");
        assert!(!due(&s, 105.0));
        s.settings_search = rune::TextEdit::new("");
        s.config = Some(json!({"values": {"lsp": {"enabled": false}}}));
        assert!(!due(&s, 105.0));
    }

    #[test]
    fn requests_do_not_overlap() {
        let mut s = state();
        load(&mut s);
        assert!(!due(&s, f64::MAX));
        load(&mut s);
        assert!(s.lsp.again, "asked again once the first answers");
        loaded(&mut s, 0, Ok(json!({"servers": []})));
        assert!(s.lsp.loading && !s.lsp.again);
        loaded(&mut s, 0, Ok(json!({"servers": []})));
        start(&mut s, "rust");
        assert!(!due(&s, f64::MAX));
    }

    #[test]
    fn an_older_core_asks_for_a_restart_and_is_not_asked_again() {
        let mut s = state();
        load(&mut s);
        loaded(&mut s, 0, Err(net::ApiError { status: Some(404), code: None, message: "Not Found".into(), body: None }));
        assert!(rows_shown(&s));
        assert!(!due(&s, f64::MAX));
        load(&mut s);
        assert!(!s.lsp.loading);
        assert_eq!(s.notice, None);
        let row = |id: &str| crate::settings::row_visible(&s, &json!({"id": id}));
        assert!(!row("lsp.enabled") && row("tools.lsp_servers"));
        let mut rt = view(s);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("lsp-missing")));
        let shown = format!("{:?}", rt.accessibility_tree());
        assert!(shown.contains("Restart Core to see language servers"), "{shown}");
        assert!(!nodes(&mut rt).iter().any(|n| matches!(n.0, Role::Switch | Role::Button)));
    }

    /// A language switch in flight, as `request` leaves it.
    fn switching(s: &mut State) {
        start(s, "python");
        s.lsp.patching.insert("python".into());
    }

    fn config(revision: u64) -> Value { json!({"revision": revision, "values": {"lsp": {"enabled": true}}}) }

    #[test]
    fn the_global_switch_after_a_language_switch_sends_the_new_revision() {
        let mut s = state();
        switching(&mut s);
        assert_eq!(finished(&mut s, "python", Ok(json!({"servers": []}))), None);
        assert!(!s.lsp.loading, "the config read starts no rows read");
        set_enabled(&mut s, false);
        assert!(switch_blocked(&s) && !s.lsp.held.is_empty(), "held until the revision arrives");
        s.config = Some(config(2));
        let body = config_read(&mut s, 1).expect("the held write goes");
        assert_eq!(body, json!({"expected_revision": 2, "set": {"lsp.enabled": false}, "unset": []}));
        switched(&mut s, Ok(json!({"revision": 3, "values": {"lsp": {"enabled": false}}})));
        assert!(!switch_blocked(&s) && !rows_shown(&s));
        assert_eq!(s.notice, None);
    }

    #[test]
    fn another_setting_waits_for_the_new_revision_too() {
        let mut s = state();
        switching(&mut s);
        assert_eq!(write_config(&mut s, "ui.detail", json!("high")), None, "during the switch");
        finished(&mut s, "python", Ok(json!({"servers": []})));
        assert_eq!(write_config(&mut s, "ui.reduced_motion", json!(true)), None, "during the read");
        s.config = Some(config(2));
        let body = config_read(&mut s, 1).expect("both go as one write");
        assert_eq!(body["expected_revision"], 2);
        assert_eq!(body["set"], json!({"ui.detail": "high", "ui.reduced_motion": true}));
        app::config_written(&mut s, Ok(config(3)));
        assert_eq!(write_config(&mut s, "ui.detail", json!("low")).expect("nothing to wait for")["expected_revision"], 3);
    }

    #[test]
    fn only_the_read_after_the_latest_language_switch_releases_writes() {
        let mut s = state();
        for _ in 0..2 {
            switching(&mut s);
            finished(&mut s, "python", Ok(json!({"servers": []})));
        }
        write_config(&mut s, "ui.detail", json!("high"));
        assert_eq!(config_read(&mut s, 1), None);
        assert!(config_read(&mut s, 2).is_some());
    }

    #[test]
    fn a_failed_language_switch_holds_nothing() {
        let mut s = state();
        switching(&mut s);
        write_config(&mut s, "ui.detail", json!("high"));
        let body = finished(&mut s, "python", Err("no".into())).expect("the held write goes");
        assert_eq!(body["expected_revision"], 1);
        assert!(s.lsp.reread.is_none() && s.lsp.busy.is_empty());
        assert!(write_config(&mut s, "ui.detail", json!("low")).is_some());
    }
}
