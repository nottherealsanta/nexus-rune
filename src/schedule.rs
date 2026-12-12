//! The Schedule modal (`schedule.open`, `/schedule`): schedule a message to a NEW agent session at a time,
//! and list, send now or cancel the pending ones. Core owns the sends (`/api/scheduled-sends`,
//! `scheduled_send.updated`); the TUI has the same modal. The modal keeps its own project, agent, model and
//! effort choices: they never touch the open session's or the new-session draft's.

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, ScrollBar, TextArea, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const PRESETS: [&str; 4] = ["In 1 hour", "In 2 hours", "Tomorrow 09:00", "Custom…"];
const CUSTOM: usize = 3;
const CUSTOM_HELP: &str = "Use YYYY-MM-DD HH:MM or HH:MM.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field { Project, Agent, Model, Effort }

/// The modal's data and view state.
pub struct Schedule {
    pub open: bool,
    /// The form is shown (hidden after a send is scheduled, `n` brings it back).
    pub form: bool,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Primary agents of `project`, `None` until Core answers.
    pub agents: Option<Vec<String>>,
    pub text: TextEdit,
    pub custom: TextEdit,
    pub preset: usize,
    pub error: Option<String>,
    pub busy: bool,
    /// A chooser has focus (the footer then lists ←/→).
    pub chooser_focus: bool,
    /// Pending sends, `None` until the first answer.
    pub pending: Option<Vec<Value>>,
    pub list_error: Option<String>,
    pub selected: usize,
    /// The send awaiting a cancel confirmation: id and one-line summary.
    pub confirm: Option<(String, String)>,
    seq: u64,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            open: false, form: true, project: None, agent: None, model: None, effort: None, agents: None,
            text: TextEdit::new(""), custom: TextEdit::new(""), preset: 0, error: None, busy: false, chooser_focus: false,
            pending: None, list_error: None, selected: 0, confirm: None, seq: 0,
        }
    }
}

impl Schedule {
    fn entries(&self) -> &[Value] { self.pending.as_deref().unwrap_or(&[]) }
    fn clamp(&mut self) { self.selected = self.selected.min(self.entries().len().saturating_sub(1)); }
}

// ---- time ---------------------------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Seconds east of UTC of the local zone at a Unix time.
pub fn utc_offset(epoch: i64) -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(epoch as f64 * 1000.0));
        -(d.get_timezone_offset() as i64) * 60
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = epoch as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { return 0; }
        tm.tm_gmtoff as i64
    }
}

/// (year, month, day, hour, minute) of a Unix time in a zone `off` seconds east of UTC.
fn parts(epoch: i64, off: i64) -> (i64, i64, i64, i64, i64) {
    let local = epoch + off;
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    let sod = local.rem_euclid(86_400);
    (y, m, d, sod / 3600, sod % 3600 / 60)
}

/// The Unix time of a local wall-clock time, with the zone's offset at that moment (DST aware).
fn from_local(y: i64, m: i64, d: i64, h: i64, mi: i64, off: &dyn Fn(i64) -> i64) -> i64 {
    let base = days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60;
    let guess = base - off(base);
    base - off(guess)
}

/// `2026-12-14T09:00:00Z`.
pub fn rfc3339(epoch: i64) -> String {
    let (y, m, d, h, mi) = parts(epoch, 0);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{:02}Z", epoch.rem_euclid(60))
}

/// Unix time of an RFC 3339 stamp (`Z` or `±HH:MM`, optional fraction).
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let (y, m, day) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let at = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(at);
    let mut c = clock.split(':');
    let h: i64 = c.next()?.parse().ok()?;
    let mi: i64 = c.next()?.parse().ok()?;
    let sec: i64 = c.next().map_or(Some(0), |x| x.split('.').next()?.parse().ok())?;
    let off = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let (zh, zm) = zone[1..].split_once(':').unwrap_or((&zone[1..], "0"));
            let secs = zh.parse::<i64>().ok()? * 3600 + zm.parse::<i64>().ok()? * 60;
            if sign == '+' { secs } else { -secs }
        }
        _ => 0,
    };
    Some(days_from_civil(y, m, day) * 86_400 + h * 3600 + mi * 60 + sec - off)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Local time of a send for display: `16:40` today, `Dec 14 09:00` this year, `2030-01-15 14:30` otherwise.
pub fn label(epoch: i64, now: i64, off: &dyn Fn(i64) -> i64, format: &str) -> String {
    let (y, m, d, h, mi) = parts(epoch, off(epoch));
    let clock = crate::fmt::format_hm(h as u32, mi as u32, format, format == "system" && crate::fmt::system_uses_24h());
    let (ny, nm, nd, ..) = parts(now, off(now));
    if (y, m, d) == (ny, nm, nd) { clock }
    else if y == ny { format!("{} {d} {clock}", MONTHS[(m - 1) as usize]) }
    else { format!("{y:04}-{m:02}-{d:02} {clock}") }
}

/// Parse the Custom field: `YYYY-MM-DD HH:MM`, or `HH:MM` for its next occurrence.
pub fn parse_custom(input: &str, now: i64, off: &dyn Fn(i64) -> i64) -> Result<i64, String> {
    let input = input.trim();
    let bad = || CUSTOM_HELP.to_owned();
    let clock = |c: &str| -> Result<(i64, i64), String> {
        let (h, m) = c.split_once(':').ok_or_else(bad)?;
        let (h, m): (i64, i64) = (h.trim().parse().map_err(|_| bad())?, m.trim().parse().map_err(|_| bad())?);
        if (0..24).contains(&h) && (0..60).contains(&m) { Ok((h, m)) } else { Err(bad()) }
    };
    match input.split_once(' ') {
        Some((date, c)) => {
            let mut d = date.split('-');
            let (y, m, day): (i64, i64, i64) = match (d.next(), d.next(), d.next(), d.next()) {
                (Some(y), Some(m), Some(day), None) => (
                    y.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?, day.parse().map_err(|_| bad())?),
                _ => return Err(bad()),
            };
            let (h, mi) = clock(c.trim())?;
            if !(1..=12).contains(&m) || !(1..=31).contains(&day) { return Err(bad()); }
            let at = from_local(y, m, day, h, mi, off);
            if parts(at, off(at)) != (y, m, day, h, mi) { return Err(bad()); }
            if at <= now { return Err("That time has already passed.".into()); }
            Ok(at)
        }
        None => {
            let (h, mi) = clock(input)?;
            let (y, m, d, ..) = parts(now, off(now));
            let today = from_local(y, m, d, h, mi, off);
            if today > now { return Ok(today); }
            let (y, m, d) = civil_from_days(days_from_civil(y, m, d) + 1);
            Ok(from_local(y, m, d, h, mi, off))
        }
    }
}

/// When the chosen preset fires, as Unix time.
pub fn resolve(preset: usize, custom: &str, now: i64, off: &dyn Fn(i64) -> i64) -> Result<i64, String> {
    match preset {
        0 => Ok(now + 3600),
        1 => Ok(now + 7200),
        2 => {
            let (y, m, d, ..) = parts(now, off(now));
            let (y, m, d) = civil_from_days(days_from_civil(y, m, d) + 1);
            Ok(from_local(y, m, d, 9, 0, off))
        }
        _ => parse_custom(custom, now, off),
    }
}

/// The POST body for the form, and the time it asks for.
pub fn request_body(sc: &Schedule, now: i64, off: &dyn Fn(i64) -> i64) -> Result<(Value, i64), String> {
    let project = sc.project.clone().ok_or("Choose a project first.")?;
    let message = sc.text.text.trim();
    if message.is_empty() { return Err("Write a message first.".into()); }
    let at = resolve(sc.preset, &sc.custom.text, now, off)?;
    let mut body = json!({"project": project, "text": message, "deliver_at": rfc3339(at)});
    for (key, v) in [("agent", &sc.agent), ("model", &sc.model), ("effort", &sc.effort)] {
        if let Some(v) = v { body[key] = json!(v); }
    }
    Ok((body, at))
}

fn now_secs() -> i64 { crate::fmt::now() as i64 }

// ---- choices ------------------------------------------------------------------------------------------

/// A field's options: (value, label). Unset (`None`, "Default") is Core's own choice.
fn options(s: &State, f: Field) -> Vec<(Option<String>, String)> {
    let default = || (None, "Default".to_owned());
    match f {
        Field::Project => s.model.projects.values().map(|p| (Some(p.id.clone()), p.name.clone())).collect(),
        Field::Agent => std::iter::once(default())
            .chain(s.schedule.agents.iter().flatten().map(|a| (Some(a.clone()), a.clone()))).collect(),
        Field::Model => std::iter::once(default()).chain(s.catalog_order.iter()
            .filter_map(|r| s.catalog.get(r).filter(|c| !c.zmx).map(|c| (Some(r.clone()), c.name.clone())))).collect(),
        Field::Effort => {
            let efforts = s.schedule.model.as_ref().and_then(|m| s.catalog.get(m)).map(|c| c.efforts.clone())
                .filter(|e| !e.is_empty()).unwrap_or_else(|| vec!["low".into(), "medium".into(), "high".into()]);
            std::iter::once(default()).chain(efforts.into_iter().map(|e| (Some(e.clone()), e))).collect()
        }
    }
}

fn value(sc: &Schedule, f: Field) -> &Option<String> {
    match f { Field::Project => &sc.project, Field::Agent => &sc.agent, Field::Model => &sc.model, Field::Effort => &sc.effort }
}

fn shown(s: &State, f: Field) -> String {
    let v = value(&s.schedule, f).clone();
    options(s, f).into_iter().find(|(o, _)| *o == v).map_or_else(|| v.unwrap_or_else(|| "Default".into()), |(_, l)| l)
}

/// Move a field to the next (`1`) or previous (`-1`) option.
pub fn step(s: &mut State, f: Field, dir: isize) {
    let opts = options(s, f);
    if opts.is_empty() { return; }
    let at = opts.iter().position(|(o, _)| o == value(&s.schedule, f)).unwrap_or(0) as isize;
    let next = opts[(at + dir).rem_euclid(opts.len() as isize) as usize].0.clone();
    let sc = &mut s.schedule;
    match f {
        Field::Project => {
            if sc.project == next { return; }
            sc.project = next;
            sc.agent = None;
            sc.agents = None;
        }
        Field::Agent => sc.agent = next,
        Field::Model => { if sc.model != next { sc.model = next; sc.effort = None; } }
        Field::Effort => sc.effort = next,
    }
    sc.error = None;
    s.model.bump();
    if f == Field::Project { load_agents(s); }
}

fn load_agents(s: &mut State) {
    let Some(project) = s.schedule.project.clone() else { return };
    let want = project.clone();
    net::send(&s.handle, "GET", format!("/api/agent?project={}", crate::panes::encode(&project)), None, move |s: &mut State, r, _| {
        if !s.schedule.open || s.schedule.project.as_deref() != Some(want.as_str()) { return; }
        let names = r.ok().map(|v| crate::pickers::eligible(&v, false).iter()
            .filter_map(|a| a.get("name").and_then(Value::as_str).map(str::to_owned)).collect::<Vec<_>>());
        s.schedule.agents = Some(names.unwrap_or_default());
        s.model.bump();
    });
}

// ---- actions ------------------------------------------------------------------------------------------

/// `schedule.open`: a fresh form on this project, and the pending list from Core.
pub fn open(s: &mut State) {
    s.schedule = Schedule { open: true, project: s.project.clone(), ..Default::default() };
    s.model.bump();
    load_agents(s);
    load(s);
}

pub fn close(s: &mut State) {
    s.schedule.open = false;
    s.schedule.confirm = None;
    s.model.bump();
}

pub fn load(s: &mut State) {
    if !s.schedule.open { return; }
    s.schedule.seq = s.schedule.seq.wrapping_add(1);
    let seq = s.schedule.seq;
    net::send(&s.handle, "GET", "/api/scheduled-sends", None, move |s: &mut State, r, _| {
        if !s.schedule.open || s.schedule.seq != seq { return; }
        match r {
            Ok(v) => {
                let mut list = v["scheduled_sends"].as_array().cloned().unwrap_or_default();
                sort(&mut list);
                s.schedule.pending = Some(list);
                s.schedule.list_error = None;
            }
            Err(e) => s.schedule.list_error = Some(e),
        }
        s.schedule.clamp();
        s.model.bump();
    });
}

fn deliver_at(v: &Value) -> i64 { v["deliver_at"].as_str().and_then(parse_rfc3339).unwrap_or(i64::MAX) }

fn sort(list: &mut [Value]) { list.sort_by_key(deliver_at); }

/// Apply one record to the pending list: pending ones are added or replaced, any other state removes it.
pub fn upsert(list: &mut Vec<Value>, record: &Value) {
    let Some(id) = record["id"].as_str() else { return };
    list.retain(|r| r["id"].as_str() != Some(id));
    if record["state"].as_str().is_none_or(|st| st == "pending") { list.push(record.clone()); }
    sort(list);
}

fn apply_record(s: &mut State, record: &Value) {
    if let Some(list) = s.schedule.pending.as_mut() { upsert(list, record); }
    s.schedule.clamp();
    s.model.bump();
}

/// `scheduled_send.updated` (a global event): keep an open modal's list current.
pub fn event(s: &mut State, e: &Value) {
    if e.get("type").and_then(Value::as_str) != Some("scheduled_send.updated") || !s.schedule.open { return; }
    let record = &e["data"]["scheduled_send"];
    if record.is_object() { apply_record(s, record); }
}

fn submit(s: &mut State) {
    if !s.schedule.open || !s.schedule.form || s.schedule.busy { return; }
    let now = now_secs();
    let (body, at) = match request_body(&s.schedule, now, &utc_offset) {
        Ok(x) => x,
        Err(e) => { s.schedule.error = Some(e); s.model.bump(); return; }
    };
    s.schedule.busy = true;
    s.schedule.error = None;
    s.model.bump();
    net::send(&s.handle, "POST", "/api/scheduled-sends", Some(body), move |s: &mut State, r, _| {
        s.schedule.busy = false;
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) { apply_record(s, record); }
                s.schedule.form = false;
                s.schedule.chooser_focus = false;
                s.schedule.text = TextEdit::new("");
                s.schedule.error = None;
                s.notice = Some(format!("Scheduled for {}", label(at, now_secs(), &utc_offset, s.time_format())));
            }
            Err(e) => s.schedule.error = Some(e),
        }
        s.model.bump();
    });
}

fn selected_id(s: &State) -> Option<String> {
    s.schedule.entries().get(s.schedule.selected).and_then(|r| r["id"].as_str()).map(str::to_owned)
}

fn send_now(s: &mut State, id: Option<String>) {
    let Some(id) = id.or_else(|| selected_id(s)) else { return };
    net::send(&s.handle, "POST", format!("/api/scheduled-sends/{}/send-now", crate::panes::encode(&id)), Some(json!({})), move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) { apply_record(s, record); }
                s.notice = Some("Sent now".into());
            }
            Err(e) => s.notice = Some(format!("Could not send now: {e}")),
        }
        s.model.bump();
    });
}

fn summary(r: &Value) -> String {
    let first = crate::fmt::first_line(r["text"].as_str().unwrap_or(""));
    crate::fmt::preview(first, 60)
}

fn ask_cancel(s: &mut State, id: Option<String>) {
    let Some(id) = id.or_else(|| selected_id(s)) else { return };
    let line = s.schedule.entries().iter().find(|r| r["id"].as_str() == Some(id.as_str())).map(summary).unwrap_or_default();
    s.schedule.confirm = Some((id, line));
    s.model.bump();
}

fn cancel_confirmed(s: &mut State) {
    let Some((id, _)) = s.schedule.confirm.take() else { return };
    s.model.bump();
    net::send(&s.handle, "DELETE", format!("/api/scheduled-sends/{}", crate::panes::encode(&id)), None, move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) { apply_record(s, record); }
                s.notice = Some("Scheduled send cancelled".into());
            }
            Err(e) => s.notice = Some(format!("Could not cancel: {e}")),
        }
        s.model.bump();
    });
}

fn select(s: &mut State, index: usize) {
    let n = s.schedule.entries().len();
    if n == 0 { return; }
    s.schedule.selected = index.min(n - 1);
    s.model.bump();
}

fn modified(ev: &KeyEvent) -> bool { ev.mods.cmd || ev.mods.ctrl || ev.mods.alt }

/// The modal's keys that are not a focused control's own: Esc, the cancel confirmation, Ctrl+Enter.
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if !s.schedule.open { return false; }
    if s.schedule.confirm.is_some() {
        if ev.key == Key::Escape { s.schedule.confirm = None; s.model.bump(); return true; }
        if ev.key == Key::Enter { cancel_confirmed(s); return true; }
        return !modified(ev);
    }
    if ev.key == Key::Escape { close(s); return true; }
    if ev.key == Key::Enter && (ev.mods.ctrl || ev.mods.cmd) { submit(s); return true; }
    !modified(ev)
}

fn list_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if modified(ev) { return false; }
    match &ev.key {
        Key::Up => select(s, s.schedule.selected.saturating_sub(1)),
        Key::Down => select(s, s.schedule.selected + 1),
        Key::Enter => send_now(s, None),
        Key::Text(k) if k.eq_ignore_ascii_case("d") => ask_cancel(s, None),
        Key::Text(k) if k.eq_ignore_ascii_case("n") => { s.schedule.form = true; s.model.bump(); }
        _ => return false,
    }
    true
}

// ---- view ---------------------------------------------------------------------------------------------

fn chooser(s: &State, t: &Tokens, name: &'static str, f: Field) -> El {
    let key = format!("schedule-{}", name.to_lowercase());
    let value = shown(s, f);
    let button = row().key(format!("{key}-value")).h(26.0).px(10.0).gap(8.0).center_y().radius(4.0).fill(t.hover)
        .role("button").label(format!("{name}: {value}")).focusable(true)
        .on_press(move |s: &mut State| step(s, f, 1))
        .on_focus_change(|s: &mut State, on: bool, _: &mut Tx| { s.schedule.chooser_focus = on; s.model.bump(); })
        .on_key(move |s: &mut State, ev: &KeyEvent, _: &mut Tx| match ev.key {
            Key::Left if !modified(ev) => { step(s, f, -1); true }
            Key::Right if !modified(ev) => { step(s, f, 1); true }
            _ => false,
        })
        .child(text(value).font(BASE).color(t.text)).child(text("‹ ›").font(META).color(t.muted));
    row().key(key).w_full().gap(8.0).center_y()
        .child(text(name).font(META).color(t.muted).w(64.0))
        .child(button)
}

fn preset_button(t: &Tokens, i: usize, on: bool) -> El {
    let mut b = el().key(format!("schedule-preset-{i}")).h(26.0).px(10.0).radius(4.0).center().role("button").label(PRESETS[i])
        .focusable(true).on_press(move |s: &mut State| { s.schedule.preset = i; s.schedule.error = None; s.model.bump(); });
    b = if on { b.fill(t.row_selected) } else { b.hover_fill(t.hover) };
    b.child(text(PRESETS[i]).font(if on { BASE_MED } else { BASE }).color(if on { t.text } else { t.secondary }))
}

fn form(s: &State, k: &Kit, t: &Tokens) -> El {
    let sc = &s.schedule;
    let mut f = col().key("schedule-form").w_full().gap(8.0)
        .child(chooser(s, t, "Project", Field::Project))
        .child(chooser(s, t, "Agent", Field::Agent))
        .child(chooser(s, t, "Model", Field::Model))
        .child(chooser(s, t, "Effort", Field::Effort));
    f = f.child(TextArea::new(&sc.text).label("Message").placeholder("Message").rows(4)
        .on_edit(|s: &mut State| &mut s.schedule.text)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            if ev.key == Key::Enter && (ev.mods.ctrl || ev.mods.cmd) { submit(s); true } else { false }
        })
        .build(k).key("schedule-text").w_full().autofocus());
    let mut presets = row().key("schedule-presets").w_full().gap(6.0).center_y()
        .child(text("Send at").font(META).color(t.muted).w(64.0));
    for i in 0..PRESETS.len() { presets = presets.child(preset_button(t, i, sc.preset == i)); }
    f = f.child(presets);
    let now = now_secs();
    let mut custom_error = None;
    if sc.preset == CUSTOM {
        if !sc.custom.text.trim().is_empty() { custom_error = parse_custom(&sc.custom.text, now, &utc_offset).err(); }
        f = f.child(TextInput::new(&sc.custom).label("Custom time").placeholder("YYYY-MM-DD HH:MM or HH:MM").text_style(BASE)
            .invalid(custom_error.is_some())
            .on_edit(|s: &mut State| &mut s.schedule.custom)
            .on_change(|s: &mut State, _| { s.schedule.error = None; })
            .on_submit(|s: &mut State, _| submit(s))
            .build(k).key("schedule-custom").w_full());
    }
    if let Some(e) = custom_error {
        f = f.child(text(e).font(META).color(t.error).key("schedule-custom-error"));
    }
    if let Ok(at) = resolve(sc.preset, &sc.custom.text, now, &utc_offset) {
        f = f.child(text(format!("{} · {}", PRESETS[sc.preset], label(at, now, &utc_offset, s.time_format()))).font(META).color(t.secondary)
            .key("schedule-resolved"));
    }
    if let Some(e) = &sc.error {
        f = f.child(text(e.clone()).font(BASE).color(t.error).wrap().key("schedule-error"));
    }
    f
}

fn project_name(s: &State, id: Option<&str>) -> String {
    id.and_then(|p| s.model.projects.get(p)).map_or_else(|| id.unwrap_or("").to_owned(), |p| p.name.clone())
}

type RowAction = (&'static str, String, Box<dyn Fn(&mut State)>);

fn list_view(s: &State, t: &Tokens) -> El {
    let sc = &s.schedule;
    let entries = sc.entries();
    let now = now_secs();
    let mut list = col().key("schedule-list").w_full().gap(2.0).focusable(true)
        .on_key(list_key)
        .child(text(format!("Scheduled · {}", entries.len())).font(BASE_MED).color(t.secondary).pt(4.0).pb(2.0));
    if let Some(e) = &sc.list_error {
        list = list.child(text(format!("Could not refresh: {e}")).font(BASE).color(t.warning).py(4.0));
    }
    if entries.is_empty() {
        let note = if sc.pending.is_none() && sc.list_error.is_none() { "Loading…" } else { "Nothing scheduled." };
        list = list.child(text(note).font(BASE).color(t.muted).py(6.0).key("schedule-empty"));
    }
    for (i, r) in entries.iter().enumerate() {
        let id = r["id"].as_str().unwrap_or_default().to_owned();
        let when = label(deliver_at(r), now, &utc_offset, s.time_format());
        let choice = [r["agent"].as_str(), r["model"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let mut line = row().key(format!("schedule-{id}")).w_full().min_h(30.0).px(10.0).py(3.0).gap(10.0).center_y().radius(3.0)
            .role("button").label(format!("Scheduled {when}"))
            .child(text(when).font(BASE_MED).color(t.text).w(120.0))
            .child(text(project_name(s, r["project"].as_str())).font(META).color(t.secondary).truncate().max_w(110.0))
            .child(text(if choice.is_empty() { "default".to_owned() } else { choice }).font(META).color(t.muted).truncate().max_w(160.0))
            .child(text(summary(r)).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
        let (send_id, cancel_id) = (id.clone(), id.clone());
        let actions: [RowAction; 2] = [
            ("Send now", format!("schedule-send-{id}"), Box::new(move |s: &mut State| send_now(s, Some(send_id.clone())))),
            ("Cancel", format!("schedule-cancel-{id}"), Box::new(move |s: &mut State| ask_cancel(s, Some(cancel_id.clone())))),
        ];
        for (name, key, run) in actions {
            line = line.child(el().key(key).h(22.0).px(8.0).radius(3.0).center().role("button").label(name).hover_fill(t.hover)
                .on_press(move |s: &mut State| run(s)).child(text(name).font(META).color(t.secondary)));
        }
        line = line.on_press(move |s: &mut State| select(s, i));
        list = list.child(if i == sc.selected { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    list
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let sc = &s.schedule;
    if !sc.open { return; }
    if let Some((_, line)) = &sc.confirm {
        let body = col().w_full().gap(6.0)
            .child(text("Cancel this scheduled send?").font(BASE).color(t.text))
            .child(text(line.clone()).font(BASE).color(t.secondary).wrap());
        let footer = crate::dialog_footer::bar(t, Some("enter cancel send · esc keep"), vec![
            crate::dialog_footer::button("Cancel send", rune_kit::ButtonVariant::Danger)
                .on_press(|s: &mut State| cancel_confirmed(s)).build(k)
                .key("schedule-cancel-confirm").tab_always(true),
        ]);
        Dialog::new("schedule-cancel", "Cancel scheduled send").open(true).width(480.0).fit()
            .on_close(|s: &mut State| { s.schedule.confirm = None; s.model.bump(); })
            .child(col().w_full().px(16.0).child(body)).footer(footer).build(k, layer);
        return;
    }
    let mut body = col().w_full().gap(10.0);
    if sc.form { body = body.child(form(s, k, t)); }
    let mut list = list_view(s, t);
    if !sc.form { list = list.autofocus(); }
    body = body.child(list);
    let mut hints = Vec::new();
    if sc.form { hints.push("ctrl+enter schedule"); }
    if sc.form && sc.chooser_focus { hints.push("←/→ change"); }
    if !sc.entries().is_empty() { hints.extend(["enter send now", "d cancel"]); }
    if !sc.form { hints.push("n new"); }
    hints.push("esc close");
    let mut actions = Vec::new();
    if sc.form {
        actions.push(crate::dialog_footer::button(if sc.busy { "Scheduling…" } else { "Schedule" }, rune_kit::ButtonVariant::Neutral)
            .on_press(|s: &mut State| submit(s)).build(k).key("schedule-submit"));
    }
    let footer = crate::dialog_footer::bar(t, Some(&hints.join(" · ")), actions);
    Dialog::new("schedule", "Schedule a message").open(true).width(680.0).fit().on_close(close)
        .child(col().w_full().px(16.0).max_h(560.0).scroll(ScrollSpec::default())
            .child(body).scroll_bar_styled(crate::theme::scroll_style(t)))
        .footer(footer).build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTC: &dyn Fn(i64) -> i64 = &|_| 0;
    const PLUS2: &dyn Fn(i64) -> i64 = &|_| 7200;

    fn at(y: i64, m: i64, d: i64, h: i64, mi: i64, off: i64) -> i64 { days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60 - off }

    #[test]
    fn civil_round_trips_and_rfc3339() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        let t = at(2026, 12, 13, 14, 40, 0);
        assert_eq!(rfc3339(t), "2026-12-13T14:40:00Z");
        assert_eq!(parse_rfc3339("2026-12-13T14:40:00Z"), Some(t));
        assert_eq!(parse_rfc3339("2026-12-13T16:40:00.250+02:00"), Some(t));
        assert_eq!(parse_rfc3339("2026-12-13T09:40:00-05:00"), Some(t));
        assert_eq!(civil_from_days(days_from_civil(2028, 2, 29)), (2028, 2, 29));
    }

    #[test]
    fn presets_resolve_against_the_injected_clock() {
        let now = at(2026, 12, 13, 14, 40, 0);
        assert_eq!(resolve(0, "", now, UTC), Ok(now + 3600));
        assert_eq!(resolve(1, "", now, UTC), Ok(now + 7200));
        assert_eq!(resolve(2, "", now, UTC), Ok(at(2026, 12, 14, 9, 0, 0)));
        // Tomorrow 09:00 is local: at UTC+2 it is 07:00 UTC, and a late local evening still means the next local day.
        assert_eq!(resolve(2, "", now, PLUS2), Ok(at(2026, 12, 14, 9, 0, 7200)));
        let late = at(2026, 12, 13, 23, 30, 7200);
        assert_eq!(resolve(2, "", late, PLUS2), Ok(at(2026, 12, 14, 9, 0, 7200)));
        assert_eq!(label(now + 7200, now, UTC, "24h"), "16:40");
        assert_eq!(label(at(2026, 12, 14, 9, 0, 0), now, UTC, "24h"), "Dec 14 09:00");
        assert_eq!(label(at(2030, 1, 15, 14, 30, 0), now, UTC, "24h"), "2030-01-15 14:30");
    }

    #[test]
    fn custom_times_parse_or_explain() {
        let now = at(2026, 12, 13, 14, 40, 0);
        assert_eq!(parse_custom("2026-12-20 08:15", now, UTC), Ok(at(2026, 12, 20, 8, 15, 0)));
        assert_eq!(parse_custom("16:00", now, UTC), Ok(at(2026, 12, 13, 16, 0, 0)));
        assert_eq!(parse_custom("09:00", now, UTC), Ok(at(2026, 12, 14, 9, 0, 0)));
        assert_eq!(parse_custom("2026-12-13 09:00", now, UTC), Err("That time has already passed.".into()));
        for bad in ["", "soon", "25:00", "12:60", "2026-13-01 10:00", "2026-02-30 10:00", "2026-12-20"] {
            assert_eq!(parse_custom(bad, now, UTC), Err(CUSTOM_HELP.into()), "{bad:?}");
        }
    }

    #[test]
    fn request_body_has_exactly_the_chosen_fields() {
        let now = at(2026, 12, 13, 14, 40, 0);
        let mut sc = Schedule { project: Some("p1".into()), ..Default::default() };
        assert_eq!(request_body(&sc, now, UTC).unwrap_err(), "Write a message first.");
        sc.text = TextEdit::new("  run the tests\nthen report  ");
        sc.preset = 1;
        let (body, when) = request_body(&sc, now, UTC).unwrap();
        assert_eq!(body, json!({"project": "p1", "text": "run the tests\nthen report", "deliver_at": "2026-12-13T16:40:00Z"}));
        assert_eq!(when, now + 7200);
        sc.agent = Some("plan".into());
        sc.model = Some("a/b".into());
        sc.effort = Some("high".into());
        let (body, _) = request_body(&sc, now, UTC).unwrap();
        assert_eq!(body["agent"], "plan");
        assert_eq!(body["model"], "a/b");
        assert_eq!(body["effort"], "high");
        sc.preset = CUSTOM;
        sc.custom = TextEdit::new("nope");
        assert_eq!(request_body(&sc, now, UTC).unwrap_err(), CUSTOM_HELP);
        sc.project = None;
        assert_eq!(request_body(&sc, now, UTC).unwrap_err(), "Choose a project first.");
    }

    #[test]
    fn events_upsert_pending_and_drop_finished() {
        let rec = |id: &str, state: &str, at: &str| json!({"id": id, "state": state, "deliver_at": at, "text": "x"});
        let mut list = vec![rec("ss_1", "pending", "2026-12-14T09:00:00Z")];
        upsert(&mut list, &rec("ss_2", "pending", "2026-12-13T20:00:00Z"));
        assert_eq!(list.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["ss_2", "ss_1"]);
        upsert(&mut list, &rec("ss_2", "sent", "2026-12-13T20:00:00Z"));
        assert_eq!(list.len(), 1);
        upsert(&mut list, &rec("ss_1", "cancelled", "2026-12-14T09:00:00Z"));
        assert!(list.is_empty());
    }

    #[test]
    fn summary_is_the_first_line() {
        assert_eq!(summary(&json!({"text": "\nfirst line\nsecond"})), "first line");
    }
}
