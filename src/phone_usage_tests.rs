use super::*;
use crate::phone::Page;
use rune::{ElementInfo, Runtime};

type Rt = Runtime<State>;

fn window(label: &str, used: f64) -> Value { json!({"label": label, "used_percent": used, "resets_at": crate::fmt::now() + 7200.0, "period_seconds": 18000, "kind": "five_hour"}) }

fn snapshot(age: f64) -> Value {
    json!({"fetched": crate::fmt::now() - age, "providers": [
        {"id": "claude", "base": "claude", "label": "Claude", "plan": "Pro", "windows": [window("5-hour", 36.0), window("Weekly", 62.0)],
         "dashboard_url": "https://claude.ai/settings/usage"},
        {"id": "claude-2", "base": "claude", "label": "Claude 2", "plan": "Max", "windows": [window("5-hour", 10.0)]},
        {"id": "openai", "label": "OpenAI", "windows": [], "notes": ["No plan limits."]},
        {"id": "quiet", "label": "Quiet", "windows": []},
        {"id": "bad", "label": "Broken", "windows": [], "error": "timed out"},
    ]})
}

fn runtime(usage: Option<Value>) -> Rt {
    // The address is process-wide, so share the phone tests' fake; replies are fed to `loaded` and `refreshed`.
    crate::phone_ui::phone_checks::use_fake_core();
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.phone_layout.set(true);
    state.phone.page = Page::Settings;
    state.usage = usage;
    state.now = crate::fmt::now();
    let mut rt = Runtime::new(state, |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    wait(&mut rt);
    rt
}

fn wait(rt: &mut Rt) { for _ in 0..90 { rt.frame(1.0 / 60.0); } }

fn find(rt: &Rt, key: &str) -> Option<ElementInfo> { rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)) }

fn words(rt: &Rt) -> String { format!("{:?}", rt.elements()) }

fn open_page(usage: Option<Value>) -> Rt {
    let mut rt = runtime(usage);
    rt.update(|s, _| s.phone.settings_page = Some(PAGE.into()));
    wait(&mut rt);
    rt
}

#[test]
fn the_settings_row_shows_the_lowest_limit_and_nothing_while_unknown() {
    assert_eq!(lowest(&snapshot(1.0), crate::fmt::now()), Some(("Claude".into(), "38% left".into())));
    assert_eq!(lowest(&json!({"fetched": null, "providers": []}), 1.0), None);
    let rt = runtime(Some(snapshot(1.0)));
    let row = find(&rt, "usage").expect("row");
    assert!(format!("{row:?}").contains("Usage, Claude 38% left"));
    assert!(row.rect[1] < find(&rt, "appearance").unwrap().rect[1], "first in the group");
    let rt = runtime(None);
    assert!(!words(&rt).contains("% left"));
}

#[test]
fn the_page_lists_every_account_window_note_and_error() {
    let rt = open_page(Some(snapshot(1.0)));
    let all = words(&rt);
    for part in ["Claude 2", "64% left", "38% left", "90% left", "Expires ", "No plan limits.", "No limit windows reported.",
        "Could not read the limits: timed out", "Updated ", "Open usage page"] {
        assert!(all.contains(part), "{part} missing");
    }
    for key in ["usage-provider-claude", "usage-provider-claude-2", "usage-provider-bad", "usage-refresh"] {
        assert!(find(&rt, key).is_some(), "{key}");
    }
}

#[test]
fn an_empty_snapshot_is_one_plain_line() {
    let rt = open_page(Some(json!({"fetched": crate::fmt::now(), "providers": []})));
    assert!(words(&rt).contains(usage_ui::EMPTY));
    let rt = open_page(Some(json!({"fetched": null, "providers": []})));
    assert!(words(&rt).contains(NO_SNAPSHOT));
}

#[test]
fn a_refresh_shows_it_is_working_and_keeps_the_numbers_when_it_fails() {
    let mut rt = open_page(Some(snapshot(1.0)));
    rt.update(|s, _| { s.phone.usage.error = Some("old".into()); refresh(s); });
    assert!(rt.state.phone.usage.refreshing && rt.state.phone.usage.error.is_none());
    wait(&mut rt);
    assert!(words(&rt).contains("Refreshing…"));
    rt.update(|s, _| refreshed(s, Err("no route".into())));
    wait(&mut rt);
    let all = words(&rt);
    assert!(all.contains("Could not refresh provider usage: no route") && all.contains("64% left"), "{all}");
    assert!(!rt.state.usage_open, "the desktop dialog stays shut");
    rt.update(|s, _| { refresh(s); refreshed(s, Ok(json!({"fetched": crate::fmt::now(), "providers": []}))); });
    wait(&mut rt);
    let all = words(&rt);
    assert!(all.contains(usage_ui::EMPTY) && !all.contains("Could not refresh"));
}

#[test]
fn only_an_opened_page_with_a_snapshot_older_than_five_minutes_refreshes() {
    for (age, opened, expected) in [(10.0, true, false), (290.0, true, false), (310.0, true, true), (310.0, false, false)] {
        let mut rt = open_page(None);
        rt.update(|s, _| { s.phone.usage = Default::default(); loaded(s, opened, Ok(snapshot(age))); });
        assert_eq!(rt.state.phone.usage.refreshing, expected, "age {age}, opened {opened}");
    }
}

#[test]
fn a_new_core_address_drops_the_old_cores_usage_from_the_row_and_the_page() {
    let mut rt = runtime(Some(snapshot(1.0)));
    rt.update(|s, _| { s.phone.usage.refreshing = true; forget(s); });
    wait(&mut rt);
    assert!(!words(&rt).contains("% left"), "row");
    assert!(!rt.state.phone.usage.refreshing);
    let mut rt = open_page(Some(snapshot(1.0)));
    rt.update(|s, _| forget(s));
    wait(&mut rt);
    let all = words(&rt);
    assert!(!all.contains("% left") && all.contains("Reading provider usage…"), "{all}");
}

#[test]
fn the_row_pushes_the_page_and_back_returns_to_settings() {
    let mut rt = runtime(Some(snapshot(1.0)));
    let row = find(&rt, "usage").unwrap().rect;
    let (x, y) = (row[0] + 30.0, row[1] + row[3] / 2.0);
    rt.touch(1, rune::TouchPhase::Started, x, y, rt.clock());
    rt.touch(1, rune::TouchPhase::Ended, x, y, rt.clock());
    wait(&mut rt);
    assert_eq!(rt.state.phone.settings_page.as_deref(), Some(PAGE));
    rt.update(|s, tx| crate::phone::pop(s, tx));
    wait(&mut rt);
    assert_eq!((rt.state.phone.page, rt.state.phone.settings_page.clone()), (Page::Settings, None));
}
