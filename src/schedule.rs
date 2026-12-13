//! Schedule mode of the new-session composer (`schedule.open`, `/schedule`): a message is scheduled to start a
//! NEW agent session at a time. Core owns the sends (`/api/scheduled-sends`, `scheduled_send.updated`). The
//! composer's own agent, model and effort chips choose the session; the strip above it holds the project and
//! the time. The Scheduled messages dialog (`scheduled.rs`) shares the list code.

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::scheduled::apply_record;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const PRESETS: [&str; 5] = ["In 1 hour", "In 2 hours", "Tomorrow 09:00", "Custom…", "When usage resets"];
const CUSTOM: usize = 3;
const RESET: usize = 4;
const CUSTOM_HELP: &str = "Use YYYY-MM-DD HH:MM or HH:MM.";

/// The strip's fields, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field { Project, SendAt, Custom, Close }

/// Schedule mode's state, and the pending list `scheduled.rs` keeps current.
pub struct Schedule {
    pub on: bool,
    /// The strip's project (`None`: the current one). Changing it never switches the open project.
    pub project: Option<String>,
    pub preset: usize,
    pub custom: TextEdit,
    /// Core's provider usage, read when schedule mode starts.
    pub usage: Option<Value>,
    pub error: Option<String>,
    pub busy: bool,
    /// A strip field has focus (the strip then shows its keys).
    pub strip_focus: bool,
    /// Pending sends, `None` until the first answer.
    pub pending: Option<Vec<Value>>,
    pub selected: usize,
    /// The send awaiting a cancel confirmation: id and one-line summary.
    pub confirm: Option<(String, String)>,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            on: false, project: None, preset: 0, custom: TextEdit::new(""), usage: None, error: None, busy: false,
            strip_focus: false, pending: None, selected: 0, confirm: None,
        }
    }
}

impl Schedule {
    pub fn entries(&self) -> &[Value] { self.pending.as_deref().unwrap_or(&[]) }
    pub fn clamp_selected(&mut self) { self.selected = self.selected.min(self.entries().len().saturating_sub(1)); }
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

/// The POST body of a schedule: the composer's choices and the time.
pub fn request_body(project: &str, agent: &str, model: &str, effort: &str, text: &str, at: i64) -> Value {
    let mut body = json!({"project": project, "agent": agent, "model": model, "text": text.trim(), "deliver_at": rfc3339(at)});
    if !effort.is_empty() { body["effort"] = json!(effort); }
    body
}

/// Seconds after a provider's reset that a "When usage resets" send is delivered.
const RESET_GRACE: i64 = 60;

/// The provider's reset for "When <provider> usage resets": its display name and delivery time. The latest
/// `resets_at` among windows at 100 % used, else the soonest future `resets_at`; `None` when it has no future reset.
pub fn reset_time(usage: &Value, provider: &str, now: f64) -> Option<(String, i64)> {
    let p = usage["providers"].as_array()?.iter().find(|p| p["id"].as_str() == Some(provider))?;
    let future: Vec<(f64, f64)> = p["windows"].as_array()?.iter()
        .filter_map(|w| Some((w["used_percent"].as_f64().unwrap_or(0.0), w["resets_at"].as_f64().filter(|r| *r > now)?)))
        .collect();
    let at = future.iter().filter(|(used, _)| *used >= 100.0).map(|(_, r)| *r).fold(None, |a: Option<f64>, r| Some(a.map_or(r, |a| a.max(r))))
        .or_else(|| future.iter().map(|(_, r)| *r).fold(None, |a: Option<f64>, r| Some(a.map_or(r, |a| a.min(r)))))?;
    let name = p["label"].as_str().filter(|n| !n.is_empty()).unwrap_or(provider).to_owned();
    Some((name, at.ceil() as i64 + RESET_GRACE))
}

fn now_secs() -> i64 { crate::fmt::now() as i64 }

// ---- composer schedule mode ---------------------------------------------------------------------------

/// Schedule mode is the new-session composer's alone; it is desktop and web only.
pub fn mode(s: &State) -> bool { s.schedule.on && s.model.selected().is_none() && !s.is_phone() }

/// The composer's model (the provider is its first part), `""` until one is chosen.
fn composer_model(s: &State) -> String { crate::pickers::current(s).1 }

fn provider_of(s: &State) -> String { composer_model(s).split('/').next().unwrap_or_default().to_owned() }

/// `When <provider> usage resets`: the selected model's provider, its reset and the delivery time.
pub fn reset_option(s: &State) -> Option<(String, i64)> {
    let provider = provider_of(s);
    if provider.is_empty() { return None; }
    reset_time(s.schedule.usage.as_ref()?, &provider, crate::fmt::now())
}

/// The Send at presets shown now, in order: the usage reset appears only when it is known.
fn presets(s: &State) -> Vec<usize> {
    let mut v = vec![0, 1, 2];
    if reset_option(s).is_some() { v.push(RESET); }
    v.push(CUSTOM);
    v
}

fn preset_label(s: &State, preset: usize) -> String {
    match (preset, reset_option(s)) {
        (RESET, Some((name, _))) => format!("When {name} usage resets"),
        (RESET, None) => PRESETS[0].to_owned(),
        _ => PRESETS[preset].to_owned(),
    }
}

/// The chosen preset, falling back to the first when its usage reset is no longer known.
fn current_preset(s: &State) -> usize {
    if s.schedule.preset == RESET && reset_option(s).is_none() { 0 } else { s.schedule.preset }
}

fn resolved(s: &State, now: i64) -> Result<i64, String> {
    match current_preset(s) {
        RESET => reset_option(s).map(|(_, at)| at).ok_or_else(|| "No usage reset is known.".to_owned()),
        p => resolve(p, &s.schedule.custom.text, now, &utc_offset),
    }
}

/// The strip's project: its own choice, else the current project.
fn strip_project(s: &State) -> Option<String> { s.schedule.project.clone().or_else(|| s.project.clone()) }

/// Move Send at (`Field::SendAt`) or the strip's project (`Field::Project`) to the next or previous option.
pub fn step(s: &mut State, f: Field, dir: isize) {
    match f {
        Field::Project => {
            let ids: Vec<String> = s.model.projects.values().map(|p| p.id.clone()).collect();
            if ids.is_empty() { return; }
            let at = strip_project(s).and_then(|p| ids.iter().position(|i| *i == p)).unwrap_or(0) as isize;
            s.schedule.project = Some(ids[(at + dir).rem_euclid(ids.len() as isize) as usize].clone());
        }
        Field::SendAt => {
            let list = presets(s);
            let at = list.iter().position(|p| *p == current_preset(s)).unwrap_or(0) as isize;
            s.schedule.preset = list[(at + dir).rem_euclid(list.len() as isize) as usize];
        }
        _ => return,
    }
    s.schedule.error = None;
    s.model.bump();
}

/// `schedule.open`: the new-session composer in schedule mode. From an existing session the new-session
/// composer of the current project opens first.
pub fn open(s: &mut State, tx: &mut Tx) {
    if s.project.is_none() || s.is_phone() { return; }
    if s.model.selected().is_some() || s.centre != crate::app::Centre::Session { crate::app::start_new(s, tx); }
    let (pending, selected) = (s.schedule.pending.take(), s.schedule.selected);
    s.schedule = Schedule { on: true, pending, selected, ..Default::default() };
    s.model.bump();
    tx.focus("composer", false);
    load_usage(s);
}

/// Leave schedule mode; the text stays in the composer.
pub fn leave(s: &mut State) {
    s.schedule.on = false;
    s.schedule.error = None;
    s.schedule.strip_focus = false;
    s.model.bump();
}

/// Core's provider usage, for "When <provider> usage resets".
fn load_usage(s: &mut State) {
    net::send(&s.handle, "GET", "/api/usage", None, |s: &mut State, r, _| {
        if !s.schedule.on { return; }
        if let Ok(v) = r { s.schedule.usage = Some(v); }
        s.model.bump();
    });
}

/// Why a draft cannot be scheduled, if it cannot: scheduled messages are text only.
fn text_only_error(s: &State) -> Option<&'static str> {
    let raw = &s.draft.text;
    (!s.images.is_empty() || s.pastes.iter().any(|p| raw.contains(&p.marker))).then_some("Scheduled messages are text only")
}

/// Whether Schedule can act now: a concrete model and a text-only message.
pub fn ready(s: &State) -> bool { !composer_model(s).is_empty() && text_only_error(s).is_none() }

/// Enter or the Schedule button: `POST /api/scheduled-sends`.
pub fn submit(s: &mut State) {
    if !mode(s) || s.schedule.busy { return; }
    let text = s.draft.text.trim().to_owned();
    if text.is_empty() || !ready(s) { return; }
    let now = now_secs();
    let at = match resolved(s, now) {
        Ok(at) => at,
        Err(e) => { s.schedule.error = Some(e); s.model.bump(); return; }
    };
    let Some(project) = strip_project(s) else { return };
    let (agent, model, effort) = crate::pickers::current(s);
    let body = request_body(&project, &agent, &model, &effort, &text, at);
    s.schedule.busy = true;
    s.schedule.error = None;
    s.model.bump();
    net::send(&s.handle, "POST", "/api/scheduled-sends", Some(body), move |s: &mut State, r, _| {
        s.schedule.busy = false;
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) { apply_record(s, record); }
                s.draft.clear();
                s.recall = None;
                s.mention = None;
                crate::new_draft::sync(s);
                leave(s);
                s.notice = Some(format!("Scheduled for {}", label(at, now_secs(), &utc_offset, s.time_format())));
            }
            Err(e) => s.schedule.error = Some(e),
        }
        s.model.bump();
    });
}

// ---- the strip ----------------------------------------------------------------------------------------

fn field_key(f: Field) -> &'static str {
    match f { Field::Project => "schedule-project", Field::SendAt => "schedule-sendat", Field::Custom => "schedule-custom", Field::Close => "schedule-close" }
}

fn fields(s: &State) -> Vec<Field> {
    let mut v = vec![Field::Project, Field::SendAt];
    if current_preset(s) == CUSTOM { v.push(Field::Custom); }
    v.push(Field::Close);
    v
}

/// Keys of a focused strip field: Tab/Shift+Tab move between fields, ←/→ change a chooser, Enter and Esc
/// return to the composer.
fn strip_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx, f: Field) -> bool {
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    match ev.key {
        Key::Tab if plain => {
            let list = fields(s);
            let at = list.iter().position(|x| *x == f).unwrap_or(0) as isize;
            let next = list[(at + if ev.mods.shift { -1 } else { 1 }).rem_euclid(list.len() as isize) as usize];
            tx.focus(field_key(next), true);
            true
        }
        Key::Enter | Key::Escape if plain => { tx.focus("composer", false); true }
        Key::Left if plain && !ev.mods.shift && matches!(f, Field::Project | Field::SendAt) => { step(s, f, -1); true }
        Key::Right if plain && !ev.mods.shift && matches!(f, Field::Project | Field::SendAt) => { step(s, f, 1); true }
        _ => false,
    }
}

fn chooser(t: &Tokens, f: Field, name: &str, value: String) -> El {
    row().key(field_key(f)).h(26.0).px(10.0).gap(6.0).center_y().radius(4.0).fill(t.hover)
        .role("button").label(format!("{name}: {value}")).focusable(true)
        .on_press(move |s: &mut State| step(s, f, 1))
        .on_focus_change(|s: &mut State, on: bool, _: &mut Tx| { s.schedule.strip_focus = on; s.model.bump(); })
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| strip_key(s, ev, tx, f))
        .child(text(name).font(META).color(t.muted))
        .child(text(value).font(BASE).color(t.text))
        .child(text("‹ ›").font(META).color(t.muted))
}

/// The strip above the composer in schedule mode: Project, Send at, the resolved time and ×.
pub fn strip(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    if !mode(s) { return None; }
    let sc = &s.schedule;
    let now = now_secs();
    let project = strip_project(s).and_then(|p| s.model.projects.get(&p).map(|p| p.name.clone())).unwrap_or_default();
    let mut line = row().key("schedule-strip").w_full().gap(10.0).center_y()
        .child(text("Schedule").font(BASE_MED).color(t.secondary).key("schedule-label"))
        .child(chooser(t, Field::Project, "Project", project))
        .child(chooser(t, Field::SendAt, "Send at", preset_label(s, current_preset(s))));
    let mut custom_error = None;
    if current_preset(s) == CUSTOM {
        if !sc.custom.text.trim().is_empty() { custom_error = parse_custom(&sc.custom.text, now, &utc_offset).err(); }
        line = line.child(TextInput::new(&sc.custom).label("Custom time").placeholder("YYYY-MM-DD HH:MM or HH:MM").text_style(BASE)
            .invalid(custom_error.is_some()).width(Some(190.0))
            .on_edit(|s: &mut State| &mut s.schedule.custom)
            .on_change(|s: &mut State, _| { s.schedule.error = None; })
            .on_submit(|_: &mut State, tx: &mut Tx| tx.focus("composer", false))
            .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| strip_key(s, ev, tx, Field::Custom))
            .build(k).key(field_key(Field::Custom)));
    }
    if let Ok(at) = resolved(s, now) {
        if !(current_preset(s) == CUSTOM && sc.custom.text.trim().is_empty()) {
            line = line.child(text(label(at, now, &utc_offset, s.time_format())).font(META).color(t.secondary).key("schedule-resolved"));
        }
    }
    line = line.child(el().grow(1.0)).child(el().key(field_key(Field::Close)).size(26.0, 26.0).radius(4.0).center().role("button")
        .label("Leave schedule mode").help("Leave schedule mode").focusable(true).hover_fill(t.hover)
        .on_focus_change(|s: &mut State, on: bool, _: &mut Tx| { s.schedule.strip_focus = on; s.model.bump(); })
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| strip_key(s, ev, tx, Field::Close))
        .on_press(leave)
        .child(text("×").font(BASE).color(t.secondary)));
    let mut strip = col().key("schedule-strip-box").w_full().gap(4.0).px(4.0).pb(8.0).child(line);
    let mut notes = row().w_full().gap(12.0).center_y();
    let mut any = false;
    let problem = text_only_error(s).map(str::to_owned).or_else(|| sc.error.clone()).or(custom_error);
    if let Some(e) = problem {
        notes = notes.child(text(e).font(META).color(t.error).key("schedule-error"));
        any = true;
    } else if composer_model(s).is_empty() {
        notes = notes.child(text("Choose a model first").font(META).color(t.warning).key("schedule-model-error"));
        any = true;
    }
    if sc.strip_focus {
        notes = notes.child(el().grow(1.0)).child(text("←/→ change · esc back").font(META).color(t.muted).key("schedule-hint"));
        any = true;
    }
    if any { strip = strip.child(notes); }
    Some(strip)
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
    fn the_body_has_exactly_the_composers_choices() {
        let at = at(2026, 12, 13, 16, 40, 0);
        let body = request_body("p1", "plan", "a/b", "high", "  run the tests\nthen report  ", at);
        assert_eq!(body, json!({"project": "p1", "agent": "plan", "model": "a/b", "effort": "high",
            "text": "run the tests\nthen report", "deliver_at": "2026-12-13T16:40:00Z"}));
        let body = request_body("p1", "build", "a/b", "", "x", at);
        assert!(body.get("effort").is_none(), "{body}");
    }

    #[test]
    fn schedule_needs_a_model_and_refuses_pastes_and_images() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft.replace_text("hello");
        assert!(!ready(&s), "no concrete model yet");
        s.draft_choice.model = "claude/opus-5.5".into();
        assert!(ready(&s));
        s.pastes.push(crate::compose::Paste { marker: "[Pasted ~9 tokens]".into(), text: "long".into() });
        assert!(ready(&s), "a paste that is no longer in the text is not sent");
        s.draft.replace_text("hello [Pasted ~9 tokens]");
        assert_eq!(text_only_error(&s), Some("Scheduled messages are text only"));
        assert!(!ready(&s));
    }

    #[test]
    fn usage_reset_takes_the_latest_exhausted_window_else_the_soonest_future_one() {
        let now = 1_000.0;
        let usage = json!({"providers": [
            {"id": "claude", "label": "Claude", "windows": [
                {"used_percent": 100.0, "resets_at": 1_500.0}, {"used_percent": 100.0, "resets_at": 9_000.0},
                {"used_percent": 20.0, "resets_at": 1_200.0}]},
            {"id": "codex", "label": "Codex", "windows": [
                {"used_percent": 40.0, "resets_at": 5_000.0}, {"used_percent": 10.0, "resets_at": 2_000.0},
                {"used_percent": 100.0, "resets_at": 500.0}, {"used_percent": 3.0, "resets_at": null}]},
            {"id": "idle", "label": "Idle", "windows": [{"used_percent": 1.0, "resets_at": null}]}]});
        assert_eq!(reset_time(&usage, "claude", now), Some(("Claude".into(), 9_060)));
        assert_eq!(reset_time(&usage, "codex", now), Some(("Codex".into(), 2_060)));
        assert_eq!(reset_time(&usage, "idle", now), None);
        assert_eq!(reset_time(&usage, "missing", now), None);
        assert_eq!(reset_time(&json!({"providers": []}), "claude", now), None);
    }
    #[test]
    fn events_upsert_pending_and_drop_finished() {
        let rec = |id: &str, state: &str, at: &str| json!({"id": id, "state": state, "deliver_at": at, "text": "x"});
        let mut list = vec![rec("ss_1", "pending", "2026-12-14T09:00:00Z")];
        crate::scheduled::upsert(&mut list, &rec("ss_2", "pending", "2026-12-13T20:00:00Z"));
        assert_eq!(list.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["ss_2", "ss_1"]);
        crate::scheduled::upsert(&mut list, &rec("ss_1", "failed", "2026-12-14T09:00:00Z"));
        assert_eq!(list.len(), 2, "a failed send stays listed");
        crate::scheduled::upsert(&mut list, &rec("ss_2", "sent", "2026-12-13T20:00:00Z"));
        assert_eq!(list.len(), 1);
        crate::scheduled::upsert(&mut list, &rec("ss_1", "cancelled", "2026-12-14T09:00:00Z"));
        assert!(list.is_empty());
    }

    #[test]
    fn summary_is_the_first_line() {
        assert_eq!(crate::scheduled::summary(&json!({"text": "\nfirst line\nsecond"})), "first line");
    }
}
