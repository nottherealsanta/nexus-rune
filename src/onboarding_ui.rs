//! The first-run tour, full-window (NSH's `ui/onboarding.tsx` and the TUI's renderer): header with progress
//! dots, Skip and count; the manifest's title, lines and tip; provider/agents/search/browser controls;
//! Back, Next or Finish. The state and actions live in `onboarding.rs`.

use rune::{Curve, Easing, El, Key, KeyEvent, ScrollSpec, Transition, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::metrics as m;
use crate::onboarding::{self as ob, Onboarding};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const COLUMN: f32 = 560.0;

fn button(label: impl Into<String>, key: impl Into<String>, primary: bool, enabled: bool, t: &Tokens) -> El {
    let label = label.into();
    let mut b = el().key(key.into()).h(m::HEIGHT_COMPACT).px(m::SPACE_3).center().radius(m::RADIUS_CONTROL).role("button").label(label.clone())
        .fill(if primary { t.accent } else { t.raised }).opacity(if enabled { 1.0 } else { 0.45 });
    if primary { b = b.hover_fill(t.accent); } else { b = b.hover_fill(t.hover).border(1.0, t.border); }
    b
        .child(text(label).font(BASE_MED).color(if primary { t.canvas } else { t.text }))
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.onboarding.pick.is_some() || s.provider_detail.is_some() { return false; }
    let rows = ob::rows(s);
    match &ev.key {
        Key::Escape | Key::Left | Key::Backspace => { ob::back(s); true }
        Key::Right | Key::Tab => { ob::next(s); true }
        Key::Up if rows > 0 => { s.onboarding.row = s.onboarding.row.saturating_sub(1); true }
        Key::Down if rows > 0 => { s.onboarding.row = (s.onboarding.row + 1).min(rows - 1); true }
        Key::Enter => { ob::activate(s, tx); true }
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "e" => { ob::open_effort(s); true }
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "s" => { ob::finish(s, false, tx); true }
        _ => false,
    }
}

fn dots(s: &Onboarding, t: &Tokens) -> El {
    let all = ob::steps();
    let mut c = row().key("onboarding-dots").gap(6.0).center_y().role("group").label(format!("Step {} of {}", s.step + 1, all.len()));
    for (i, _) in all.iter().enumerate() {
        let (w, h, color) = if i == s.step {
            (24.0, 10.0, t.accent)
        } else if i < s.step {
            (10.0, 10.0, t.accent.alpha(0.65))
        } else {
            (10.0, 10.0, t.border_strong)
        };
        c = c.child(el().key(format!("dot-{i}")).w(w).h(h).radius(h * 0.5).fill(color));
    }
    c
}

fn header(s: &State, t: &Tokens) -> El {
    let mut h = row().w_full().px(24.0).pt(20.0).pb(12.0).gap(12.0).center_y()
        .child(text("nexus").font(BASE_MED).color(t.text))
        .child(el().grow(1.0))
        .child(dots(&s.onboarding, t))
        .child(el().grow(1.0))
        .child(text(format!("{} / {}", s.onboarding.step + 1, ob::steps().len())).font(META).color(t.muted).key("onboarding-count"));
    h = h.child(button("Skip", "onboarding-skip", false, true, t).on_press(|s: &mut State, tx: &mut Tx| ob::finish(s, false, tx)));
    h
}

fn provider_step(s: &State, t: &Tokens) -> El {
    let mut c = col().w_full().gap(8.0).key("onboarding-providers");
    let connected = ob::connected(s);
    c = c.child(text(if connected { format!("✓ {}", ob::tour()["quest_provider"].as_str().unwrap_or("Connect a provider")) }
        else { format!("○ {}", ob::tour()["quest_provider"].as_str().unwrap_or("Connect a provider")) })
        .font(BASE_MED).color(if connected { t.success } else { t.text }).key("onboarding-objective"));
    if s.settings_data.get("provider").is_none() { c = c.child(text("Loading providers…").font(META).color(t.muted)); }
    for p in ob::providers(s) {
        let id = p["id"].as_str().unwrap_or_default().to_owned();
        let label = p["label"].as_str().unwrap_or(&id).to_owned();
        let pending = s.provider_logins.get(&id).and_then(|v| v["status"].as_str()) == Some("pending");
        let status = if pending { "Sign-in pending · waiting for you".to_owned() } else { ob::provider_status(s, p) };
        let press_id = id.clone();
        c = c.child(row().key(format!("onboarding-provider-{id}")).w_full().px(m::SPACE_2).py(m::SPACE_2).gap(m::SPACE_3).center_y().radius(m::RADIUS_CONTROL).fill(t.raised).hover_fill(t.hover)
            .child(col().grow(1.0).gap(2.0)
                .child(text(label).font(BASE).color(t.text))
                .child(text(status).font(META).color(if pending { t.warning } else { t.muted })))
            .child(button(if p["connected"] == true { "Manage" } else { "Connect" }, format!("onboarding-connect-{id}"), p["connected"] != true, true, t)
                .on_press(move |s: &mut State| crate::settings::open_provider(s, press_id.clone()))));
    }
    c
}

fn agents_step(s: &State, t: &Tokens) -> El {
    let mut c = col().w_full().gap(8.0).key("onboarding-agents");
    if !ob::connected(s) { c = c.child(text(ob::tour()["no_provider"].as_str().unwrap_or("Connect a provider first, then choose models.")).font(BASE).color(t.warning).key("onboarding-no-provider").wrap()); }
    for (i, a) in ob::agents().iter().enumerate() {
        let name = a["name"].as_str().unwrap_or_default().to_owned();
        let kind = a["kind"].as_str().unwrap_or_default();
        let root = kind == "root";
        let label = if root { "Default agent".to_owned() } else if kind == "session" { "Session model".to_owned() } else { name.clone() };
        let mut info = col().grow(1.0).gap(2.0)
            .child(text(label).font(BASE_MED).color(t.text))
            .child(text(a["role"].as_str().unwrap_or_default()).font(META).color(t.muted));
        let mut controls = col().gap(2.0).items_end();
        if root {
            let options: Vec<String> = a["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            let label = ob::root_agent(s, &options);
            controls = controls.child(button(label, format!("onboarding-model-{name}"), false, true, t).key("onboarding-root-agent")
                .on_press(move |s: &mut State| { let next = ob::next_root_agent(s, &options); crate::app::set_config(s, "defaults.agent", serde_json::json!(next)); }));
        } else {
            let model = if kind == "session" {
                if s.draft_choice.model.is_empty() { None } else { Some(s.draft_choice.model.clone()) }
            } else { ob::agent_model_ref(s, &name) };
            let shown = if kind == "session" { s.draft_choice.model.clone() } else { ob::agent_model_line(s, &name) };
            let shown = if shown.is_empty() { "Select a model".to_owned() } else { shown };
            let pick_name = name.clone();
            let available = ob::connected(s);
            let mut mb = button(shown, format!("onboarding-model-{name}"), false, available, t);
            if available { mb = mb.on_press(move |s: &mut State| { s.onboarding.row = i; s.notice = None; crate::onboarding::open_model_pick(s, &pick_name); }); }
            controls = controls.child(mb);
            if let Some(model) = model {
                let effort = if kind == "session" { if s.draft_choice.effort.is_empty() { "default".into() } else { s.draft_choice.effort.clone() } } else { ob::effort_line(s, &name, &model) };
                let editable = !ob::model_efforts(s, &model).is_empty() || (kind != "session" && ob::agent_effort(s, &name, &model).is_some()) || (kind == "session" && !s.draft_choice.effort.is_empty());
                let listen = editable.then(|| button(effort.clone(), format!("onboarding-effort-{name}"), false, true, t).on_press(move |s: &mut State| { s.onboarding.row = i; crate::onboarding::open_effort(s); }));
                if let Some(b) = listen { controls = controls.child(b); }
                else { controls = controls.child(text(effort).font(META).color(t.muted).key(format!("onboarding-effort-{name}"))); }
            }
        }
        info = info.child(text(a["hint"].as_str().unwrap_or_default()).font(META).color(t.muted).wrap());
        let mut r = row().key(format!("onboarding-agent-{name}")).w_full().min_h(m::HEIGHT_ROW).px(m::SPACE_2).py(m::SPACE_2).gap(m::SPACE_2).items_start().radius(m::RADIUS_CONTROL)
            .fill(if i == s.onboarding.row { t.row_selected } else { t.raised })
            .child(info).child(controls);
        if i != s.onboarding.row { r = r.hover_fill(t.hover); }
        let at = i;
        r = r.on_press(move |s: &mut State| s.onboarding.row = at);
        c = c.child(r);
    }
    c
}

fn search_step(s: &State, t: &Tokens) -> El {
    let state = ob::search_state(s);
    let color = match state.as_str() { "running" => t.success, "starting" => t.warning, "unavailable" => t.error, _ => t.secondary };
    let mut c = col().w_full().gap(4.0).key("onboarding-search").child(col().w_full().gap(2.0).key("onboarding-search-status"));
    for (i, line) in ob::search_lines(s).iter().enumerate() {
        c = c.child(text(line.clone()).font(BASE).color(if i == 0 { color } else { t.secondary }).wrap().selectable(true));
    }
    let reason = if s.conn != crate::model::Conn::Live { Some("Core is not connected: the view is read-only.".to_owned()) }
        else if matches!(state.as_str(), "running" | "starting" | "unavailable") { Some(format!("The search service is {state}.")) } else { None };
    let mut b = button(ob::tour()["search_retry"].as_str().unwrap_or("Retry"), "onboarding-search-retry", false, reason.is_none(), t);
    if reason.is_none() { b = b.on_press(|s: &mut State| ob::retry_search(s)); }
    c = c.child(b);
    if let Some(reason) = reason { c = c.child(text(reason).font(META).color(t.muted).wrap()); }
    c
}

fn browser_step(s: &State, t: &Tokens) -> El {
    let status = s.settings_data.get("browser");
    let color = if status.is_some_and(|v| v["ok"] == true) { t.success } else if status.is_some() { t.error } else { t.secondary };
    let mut c = col().w_full().gap(4.0).key("onboarding-browser");
    for (i, line) in ob::browser_lines(s).iter().enumerate() {
        c = c.child(text(line.clone()).font(BASE).color(if i == 0 { color } else { t.secondary }).wrap().selectable(true));
    }
    let live = s.conn == crate::model::Conn::Live;
    let mut b = button(ob::tour()["browser_retry"].as_str().unwrap_or("Retry"), "onboarding-browser-retry", false, live, t);
    if live { b = b.on_press(|s: &mut State| ob::retry_browser(s)); }
    c = c.child(b);
    c
}

fn body(s: &State, t: &Tokens, reduced: bool) -> El {
    let step = ob::current(&s.onboarding);
    let id = step["id"].as_str().unwrap_or("info");
    let mut c = col().w(COLUMN).max_w(COLUMN).gap(14.0).py(24.0).key(format!("onboarding-step-{id}"));
    c = c.child(text(ob::title(&s.onboarding)).font(rune::TextStyle::new(26.0, 500.0).lh(32.0)).color(t.text).key("onboarding-title"));
    for line in ob::line_text(&s.onboarding) {
        c = c.child(text(line).font(BASE).color(t.secondary).wrap().selectable(true));
    }
    match ob::kind(&s.onboarding) {
        "provider" => c = c.child(provider_step(s, t)),
        "agents" => c = c.child(agents_step(s, t)),
        "search" => c = c.child(search_step(s, t)),
        "browser" => c = c.child(browser_step(s, t)),
        _ => {}
    }
    if ob::kind(&s.onboarding) == "done" && s.project.is_none() {
        c = c.child(text(ob::tour()["finish_no_project"].as_str().unwrap_or("Finish opens Add project.")).font(BASE).color(t.warning).wrap());
    }
    if let Some(tip) = ob::tip(&s.onboarding) {
        c = c.child(row().items_start().gap(6.0)
            .child(text("ⓘ").font(META).color(t.muted))
            .child(text(tip).font(META).color(t.muted).wrap().grow(1.0).shrink().min_w(0.0)));
    }
    if reduced {
        c.transition(Transition::opacity())
    } else {
        let ease = Easing::cubic(0.23, 1.0, 0.32, 1.0);
        c.transition(Transition::opacity().combined(Transition::offset(0.0, 8.0)))
            .transition_motion(Curve::tween(0.18, ease), Curve::tween(0.12, ease))
    }
}

fn footer(s: &State, t: &Tokens) -> El {
    let last = ob::is_last(&s.onboarding);
    let mut back = button("Back", "onboarding-back", false, s.onboarding.step > 0, t);
    if s.onboarding.step > 0 { back = back.on_press(|s: &mut State| ob::back(s)); }
    let mut next = button(if last { "Finish" } else { "Next" }, if last { "onboarding-finish" } else { "onboarding-next" }, true, true, t);
    next = if last {
        next.on_press(|s: &mut State, tx: &mut Tx| ob::finish(s, true, tx))
    } else {
        next.on_press(|s: &mut State| ob::next(s))
    };
    row().w_full().px(24.0).py(16.0).gap(12.0).center_y()
        .child(back)
        .child(el().grow(1.0))
        .child(text(ob::hints(&s.onboarding)).font(META).color(t.muted))
        .child(el().grow(1.0))
        .child(next)
}

fn pick_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(p) = s.onboarding.pick.as_ref() else { return };
    let items = ob::pick_items(s);
    let idx = p.idx.min(items.len().saturating_sub(1));
    let input = TextInput::new(&p.query).plain().placeholder("filter").label("Filter").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.onboarding.pick.as_mut().expect("pick open").query)
        .on_change(|s: &mut State, _| { if let Some(p) = s.onboarding.pick.as_mut() { p.idx = 0; } })
        .build(k).key("onboarding-pick-input").w_full();
    let mut list = col().w_full().gap(1.0);
    for (i, (id, label, hint)) in items.iter().enumerate() {
        let pick_id = id.clone();
        let mut r = row().key(format!("onboarding-pick-{id}")).w_full().min_h(30.0).px(10.0).gap(8.0).center_y().radius(3.0).role("button").label(label.clone())
            .child(text(label.clone()).font(BASE).color(t.text))
            .child(text(hint.clone()).font(META).color(t.muted))
            .on_press(move |s: &mut State| crate::onboarding::choose(s, &pick_id));
        r = if i == idx { r.fill(t.row_selected) } else { r.hover_fill(t.hover) };
        list = list.child(r);
    }
    if items.is_empty() { list = list.child(text("No models match.").font(BASE).color(t.muted).py(8.0)); }
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter choose · esc close"), vec![
        text(format!("{} models", items.len())).font(META).color(t.muted),
    ]);
    Dialog::new("onboarding-pick", ob::pick_title(&s.onboarding)).open(true).width(560.0).fit()
        .on_close(|s: &mut State| s.onboarding.pick = None)
        .child(col().w_full().px(16.0).gap(8.0)
            .child(col().w_full().h(38.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().max_h(360.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer)
        .build(k, layer);
}

/// The full-window tour.
pub fn view(s: &State, cx: &mut rune::Cx<State>, dark: bool) -> El {
    let k = crate::theme::kit(dark);
    let t = crate::theme::tokens(dark);
    let reduced = s.system_reduced_motion.get() || cx.system_reduced_motion()
        || s.config.as_ref().and_then(|c| c.pointer("/values/ui/reduced_motion")).and_then(Value::as_bool).unwrap_or(false);
    let base = col().w_full().h_full().fill(t.canvas)
        .child(header(s, &t))
        .child(col().w_full().grow(1.0).min_h(0.0).items_center().scroll(ScrollSpec::default())
            .child(col().w_full().h_full().items_center().justify_center().child(body(s, &t, reduced))))
        .child(footer(s, &t))
        .key("onboarding").focusable(true).autofocus().on_key(on_key);
    let mut layer = Vec::new();
    pick_dialog(s, &k, &t, &mut layer);
    crate::settings::provider_dialog(s, &k, &t, &mut layer);
    rune_kit::root(base, layer)
}
