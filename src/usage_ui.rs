//! Provider usage (`app.usage`): the TUI's `/usage` table in Rune.
//!
//! Core caches one snapshot (`GET /api/usage`), refreshes it on `POST /api/usage` and on its own
//! `usage.refresh_minutes` cadence. The rows below mirror `nexus-tui/src/usage.rs`: provider groups,
//! their plan and reset credits, each limit window's bar, remaining budget and reserve, notes and
//! the provider error, plus the snapshot's age.

use rune::{El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, ScrollBar};
use serde_json::Value;

use crate::app::{self, State};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const WEEK: f64 = 604_800.0;
/// The percentage columns: a step above the 12 px metadata, tabular so the figures line up.
const NUM: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0).features("'tnum' 1");

pub const EMPTY: &str = "No provider is connected. Connect one in Settings.";

/// Remaining budget of a window: 100 minus the clamped used percentage.
pub fn percent_left(used: Option<f64>) -> String {
    let Some(used) = used.filter(|v| v.is_finite()) else { return "—".into() };
    let left = 100.0 - used.clamp(0.0, 100.0);
    if left.fract() != 0.0 && !(10.0..=90.0).contains(&left) {
        format!("{left:.1}%")
    } else {
        format!("{left:.0}%")
    }
}

/// What a window has left over its period, in whole percent (the TUI's weekly reserve).
pub fn reserve(used: Option<f64>, reset: Option<f64>, period: Option<f64>, now: f64) -> Option<f64> {
    let (used, reset, period) = (used?, reset?, period?);
    if !used.is_finite() || !reset.is_finite() || !period.is_finite() || period < WEEK || reset <= now {
        return None;
    }
    Some(100.0 * (1.0 - (reset - now) / period) - used.clamp(0.0, 100.0))
}

pub fn reserve_text(value: Option<f64>) -> String {
    match value.filter(|v| v.is_finite()).map(f64::round_ties_even) {
        Some(v) if v > 0.0 => format!("+{v:.0}%"),
        Some(v) if v < 0.0 => format!("{v:.0}%"),
        Some(_) => "0%".into(),
        None => "—".into(),
    }
}

/// Duration to a reset, at minute precision, with the two largest units.
pub fn duration(at: Option<f64>, now: f64) -> String {
    let Some(at) = at.filter(|v| v.is_finite()) else { return "—".into() };
    let secs = (at - now).max(0.0) as u64;
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => "now".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Seconds until the window is used up if the usage so far continues at the same rate;
/// `None` when it would outlast the window or there is nothing to extrapolate.
pub fn runs_out(used: Option<f64>, reset: Option<f64>, period: Option<f64>, now: f64) -> Option<f64> {
    let (used, reset, period) = (used?, reset?, period?);
    if !used.is_finite() || !reset.is_finite() || !period.is_finite() || period <= 0.0 || reset <= now {
        return None;
    }
    let used = used.clamp(0.0, 100.0);
    let elapsed = period - (reset - now);
    if used <= 0.0 || elapsed <= 0.0 {
        return None;
    }
    let left = (100.0 - used) * elapsed / used;
    (now + left < reset).then_some(left)
}

/// Time until the window runs out at the current rate, or `—`.
pub fn runs_out_text(used: Option<f64>, reset: Option<f64>, period: Option<f64>, now: f64) -> String {
    duration(runs_out(used, reset, period, now).map(|s| now + s), now)
}

fn age(at: f64, now: f64) -> String {
    let secs = (now - at).max(0.0) as u64;
    if secs < 60 { format!("{secs}s") } else { duration(Some(now), at) }
}

/// Time to a reset in its largest whole unit: `5d`, `15h`, `40m` or `now`.
fn duration_largest(at: f64, now: f64) -> String {
    let secs = (at - now).max(0.0) as u64;
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 { format!("{d}d") }
    else if h > 0 { format!("{h}h") }
    else if m > 0 { format!("{m}m") }
    else { "now".into() }
}

/// The four reserve levels: red (well behind), orange (moderately behind), gray (on pace), green (ahead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Red,
    Orange,
    Gray,
    Green,
}

pub const RESERVE_AHEAD: f64 = 3.0;
pub const RESERVE_BEHIND: f64 = -3.0;
pub const RESERVE_FAR_BEHIND: f64 = -15.0;

pub fn reserve_level(value: Option<f64>) -> Level {
    match value.filter(|v| v.is_finite()).map(f64::round_ties_even) {
        Some(v) if v >= RESERVE_AHEAD => Level::Green,
        Some(v) if v > RESERVE_BEHIND => Level::Gray,
        Some(v) if v > RESERVE_FAR_BEHIND => Level::Orange,
        Some(_) => Level::Red,
        None => Level::Gray,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Header,
    Provider {
        id: String,
        name: String,
        plan: String,
        url: String,
    },
    /// `2 resets · expires in 3d`; the link opens the provider's usage page.
    Resets {
        text: String,
        url: String,
    },
    Window {
        label: String,
        used: Option<f64>,
        kind: String,
        left: String,
        reserve: String,
        level: Level,
        runs_out: String,
        expires: String,
    },
    Note(String),
    Gap,
}

fn dashboard_url(p: &Value) -> String {
    p["dashboard_url"].as_str().unwrap_or_default().to_owned()
}

/// Stale cached snapshots may still carry Claude's breakdown row, which has no usage data.
fn hidden_window(w: &Value) -> bool {
    let label = w["label"].as_str().unwrap_or_default();
    label.starts_with("Weekly (Breakdown)")
        || (w["kind"].as_str() == Some("other") && w["used_percent"].as_f64().is_none())
}

fn resets_text(p: &Value, now: f64) -> Option<String> {
    let credits = p.get("reset_credits").filter(|c| c.is_object())?;
    let available = credits["available"].as_f64().filter(|n| *n > 0.0)? as u64;
    let mut at: Vec<f64> = credits["expires_at"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    at.sort_by(f64::total_cmp);
    at.dedup();
    let mut text = format!("{available} reset{}", if available == 1 { "" } else { "s" });
    if let Some(first) = at.first() {
        text += &format!(" · expires in {}", duration_largest(*first, now));
    }
    Some(text)
}

fn notes(p: &Value, id: &str) -> Vec<String> {
    p["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|n| !n.is_empty())
        .filter(|_| id != "codex")
        .filter(|n| !(id == "grok" && (n.starts_with("Prepaid credits:") || n.ends_with(" of credits"))))
        .filter(|n| {
            !(id == "copilot"
                && (n.starts_with("AI credits used this period:")
                    || n.starts_with("Chat: ")
                    || n.starts_with("Completions: ")))
        })
        .map(str::to_owned)
        .collect()
}

/// The TUI's table rows: one provider group per connected provider, then the snapshot's age.
pub fn rows(usage: &Value, now: f64) -> Vec<Row> {
    if usage.get("fetched").is_some_and(Value::is_null) {
        return vec![Row::Note("No usage snapshot yet. Press r to refresh.".into())];
    }
    let mut out = Vec::new();
    for p in usage["providers"].as_array().into_iter().flatten() {
        let id = p["id"].as_str().unwrap_or_default();
        let base = p["base"].as_str().unwrap_or(id);
        if out.is_empty() {
            out.push(Row::Header);
        } else {
            out.push(Row::Gap);
        }
        out.push(Row::Provider {
            id: id.to_owned(),
            name: p["label"].as_str().or(p["id"].as_str()).unwrap_or("provider").to_owned(),
            plan: p["plan"].as_str().unwrap_or_default().to_owned(),
            url: dashboard_url(p),
        });
        if let Some(text) = resets_text(p, now) {
            out.push(Row::Resets { text, url: dashboard_url(p) });
        }
        if let Some(error) = p["error"].as_str().filter(|s| !s.is_empty()) {
            out.push(Row::Note(format!("Could not read the limits: {error}")));
            continue;
        }
        let windows: Vec<_> = p["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|w| {
                let label = w["label"].as_str().unwrap_or_default();
                !hidden_window(w)
                    && (base != "copilot"
                        || !(label == "Chat (monthly)" || label == "Completions (monthly)"))
            })
            .collect();
        for w in &windows {
            let used = w["used_percent"].as_f64().map(|u| u.clamp(0.0, 100.0));
            let reset = w["resets_at"].as_f64();
            let value = reserve(used, reset, w["period_seconds"].as_f64(), now);
            out.push(Row::Window {
                label: w["label"].as_str().unwrap_or("window").to_owned(),
                used,
                kind: w["kind"].as_str().unwrap_or_default().to_owned(),
                left: percent_left(used),
                reserve: reserve_text(value),
                level: reserve_level(value),
                runs_out: runs_out_text(used, reset, w["period_seconds"].as_f64(), now),
                expires: duration(reset, now),
            });
        }
        let notes = notes(p, base);
        if windows.is_empty() && notes.is_empty() {
            out.push(Row::Note("No limit windows reported.".into()));
        }
        out.extend(notes.into_iter().map(Row::Note));
    }
    if out.is_empty() {
        out.push(Row::Note(EMPTY.into()));
    }
    if let Some(fetched) = usage["fetched"].as_f64() {
        out.push(Row::Gap);
        out.push(Row::Note(format!("Updated {} ago", age(fetched, now))));
    }
    out
}

pub struct PreviewLine {
    pub id: String,
    pub label: String,
    pub five_hour: String,
    pub weekly: String,
    pub weekly_reserve: Option<(String, Level)>,
    pub monthly: String,
    /// Reset credits or an error, shown after the window columns.
    pub tail: String,
    pub error: bool,
}

/// One table row per provider for the rail's Usage preview: fixed window columns.
pub fn preview(usage: &Value, now: f64) -> Vec<PreviewLine> {
    let mut out = Vec::new();
    for p in usage["providers"].as_array().into_iter().flatten() {
        let id = p["id"].as_str().unwrap_or_default().to_owned();
        let label = p["label"].as_str().or(p["id"].as_str()).unwrap_or("provider").to_owned();
        if let Some(error) = p["error"].as_str().filter(|s| !s.is_empty()) {
            let clipped: String = error.chars().take(40).collect();
            out.push(PreviewLine {
                id,
                label,
                five_hour: "—".into(),
                weekly: String::new(),
                weekly_reserve: None,
                monthly: String::new(),
                tail: clipped,
                error: true,
            });
            continue;
        }
        let windows: Vec<&Value> = p["windows"].as_array().into_iter().flatten().collect();
        let cell = |kind: &str, tag: &str| -> String {
            let Some(w) = windows.iter().copied().find(|x| !hidden_window(x) && x["kind"].as_str() == Some(kind) && x["used_percent"].as_f64().is_some()) else { return String::new() };
            let used = w["used_percent"].as_f64();
            format!("{tag} {}", percent_left(used))
        };
        let mut five_hour = cell("five_hour", "5h");
        let weekly = cell("weekly", "wk");
        let monthly = cell("monthly", "mo");
        let weekly_reserve = windows.iter().copied().find(|x| !hidden_window(x) && x["kind"].as_str() == Some("weekly") && x["used_percent"].as_f64().is_some())
            .and_then(|w| reserve(w["used_percent"].as_f64(), w["resets_at"].as_f64(), w["period_seconds"].as_f64(), now))
            .map(|v| (reserve_text(Some(v)), reserve_level(Some(v))));
        let resets = p["reset_credits"]["available"].as_u64().unwrap_or(0);
        let tail = if resets > 0 { format!("{resets} resets") } else { String::new() };
        if five_hour.is_empty() && weekly.is_empty() && monthly.is_empty() { five_hour = "—".into(); }
        out.push(PreviewLine { id, label, five_hour, weekly, weekly_reserve, monthly, tail, error: false });
    }
    out
}

pub fn reserve_color(t: &Tokens, level: Level) -> rune::Color { level_color(t, level) }

fn level_color(t: &Tokens, level: Level) -> rune::Color {
    match level {
        Level::Green => t.success,
        Level::Gray => t.muted,
        Level::Orange => t.warning,
        Level::Red => t.error,
    }
}

pub(crate) fn tone(t: &Tokens, used: Option<f64>) -> rune::Color {
    match used {
        Some(u) if u >= 90.0 => t.error,
        Some(u) if u >= 70.0 => t.warning,
        _ => t.success,
    }
}

fn link(id: &str, url: &str, t: &Tokens) -> El {
    let url = url.to_owned();
    el().key(format!("usage-link-{id}")).h(20.0).px(6.0).radius(3.0).center().hover_fill(t.hover)
        .role("button").label("Open usage page").help("Open usage page")
        .child(text("↗").font(BASE).color(t.accent))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_url(&url) { s.notice = Some(e.to_string()); }
        })
}

fn column(label: &str, width: f32, t: &Tokens) -> El {
    row().w(width).justify_end().child(text(label.to_owned()).font(META).color(t.muted))
}

/// The popup itself, as a rune-kit dialog below the shell.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    if !s.usage_open { return; }
    let mut c = col().w_full();
    if s.usage_loading {
        c = c.child(text("Reading provider usage…").font(BASE).color(t.muted).key("usage-loading"));
    } else if let Some(v) = &s.usage {
        if let Some(error) = &s.usage_error {
            c = c.child(text(format!("Could not refresh provider usage: {error}")).font(META).color(t.error).key("usage-refresh-error"));
        }
        let rows = rows(v, s.now);
        for (i, r) in rows.iter().enumerate() {
            match r {
                Row::Gap => c = c.child(el().h(6.0)),
                Row::Header => {
                    c = c.child(row().w_full().gap(12.0).center_y().pb(8.0).key("usage-header")
                        .child(row().grow(1.0).shrink().min_w(0.0)
                            .child(text("Window").font(META).color(t.muted)))
                        .child(text("Progress").font(META).color(t.muted).w(190.0))
                        .child(column("Left", 56.0, t))
                        .child(column("Reserve", 64.0, t))
                        .child(column("Runs out", 76.0, t))
                        .child(column("Expires", 76.0, t)))
                        .child(el().w_full().h(1.0).fill(t.border).mb(6.0));
                }
                Row::Provider { id, name, plan, url } => {
                    let mut line = row().w_full().gap(8.0).center_y().min_h(20.0).key(format!("usage-provider-{id}"))
                        .child(text(name.clone()).font(BASE_MED).color(t.text));
                    if !plan.is_empty() {
                        line = line.child(el().px(7.0).h(20.0).radius(10.0).center().fill(t.border.alpha(0.55))
                            .child(text(plan.clone()).font(META).color(t.secondary)));
                    }
                    line = line.child(el().grow(1.0));
                    if !url.is_empty() { line = line.child(link(id, url, t)); }
                    c = c.child(line);
                }
                Row::Resets { text: t_text, url } => {
                    let mut chip = row().h(22.0).px(8.0).gap(4.0).radius(11.0).center_y().fill(t.success.alpha(0.12))
                        .child(text(t_text.clone()).font(META).color(t.success));
                    if !url.is_empty() { chip = chip.child(link(&format!("resets-{i}"), url, t).h(18.0).px(2.0)); }
                    c = c.child(row().w_full().pb(4.0).key(format!("usage-resets-{i}")).child(chip));
                }
                Row::Window { label, used, kind, left, reserve, level, runs_out, expires } => {
                    let frac = (*used).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 100.0) as f32 / 100.0;
                    let bar_key = format!("usage-bar-{i}-{kind}");
                    c = c.child(row().w_full().gap(12.0).center_y().min_h(20.0).key(format!("usage-window-{i}"))
                        // The window label and its leader share the row's variable width, so every bar
                        // starts at the same x and the columns on the right meet the content edge.
                        .child(row().grow(1.0).shrink().min_w(0.0).gap(8.0).center_y()
                            .child(text(label.clone()).font(BASE).color(t.secondary).wrap().shrink().min_w(0.0))
                            .child(el().key(format!("usage-leader-{i}-{kind}")).h(1.0).grow(1.0).min_w(0.0).fill(t.border)))
                        .child(el().key(bar_key.clone()).w(190.0).h(6.0).radius(3.0).fill(t.border.alpha(0.6))
                            .child(el().key(format!("{bar_key}-fill")).h(6.0).radius(3.0).w_frac(frac).fill(tone(t, *used))))
                        .child(row().w(56.0).justify_end().child(text(left.clone()).font(NUM).color(t.text)))
                        .child(row().w(64.0).justify_end().child(text(reserve.clone()).font(NUM).color(level_color(t, *level))))
                        .child(row().w(76.0).justify_end().child(text(runs_out.clone()).font(NUM).color(if runs_out.as_str() == "—" { t.muted } else { t.text })))
                        .child(row().w(76.0).justify_end().child(text(expires.clone()).font(NUM).color(if expires.as_str() == "—" { t.muted } else { t.text }))));
                }
                Row::Note(n) => {
                    let key = if n == EMPTY {
                        "usage-empty"
                    } else if n.starts_with("Could not read the limits:") {
                        "usage-provider-error"
                    } else if n.starts_with("Updated ") {
                        "usage-updated"
                    } else {
                        "usage-note"
                    };
                    let color = if n.starts_with("Could not read the limits:") { t.error } else { t.muted };
                    let mut note = text(n.clone()).font(META).color(color).wrap().key(key);
                    if key == "usage-updated" { note = note.pt(8.0); }
                    c = c.child(note);
                    if n == EMPTY {
                        c = c.child(
                            row().key("usage-open-settings-row").pt(4.0).child(
                                Button::new("Open Settings")
                                    .variant(ButtonVariant::Contrast)
                                    .on_press(|s: &mut State, tx: &mut Tx| {
                                        s.usage_open = false;
                                        tx.instant();
                                        app::toggle_settings(s, Some("providers"));
                                    })
                                    .build(k)
                                    .key("usage-open-settings"),
                            ),
                        );
                    }
                }
            }
        }
    } else if let Some(error) = &s.usage_error {
        c = c.child(text(format!("Could not load provider usage: {error}")).font(BASE).color(t.error).key("usage-load-error"));
    } else {
        c = c.child(text("Reading provider usage…").font(BASE).color(t.muted).key("usage-loading"));
    }
    let footer = crate::dialog_footer::bar(t, Some("r refresh · esc close"), vec![
        crate::dialog_footer::button("Refresh", ButtonVariant::Neutral)
            .on_press(|s: &mut State| app::refresh_usage(s))
            .build(k).key("usage-refresh"),
    ]);
    let body_h = (window.1 - 110.0).max(120.0);
    Dialog::new("usage", "Provider usage").open(true).width(720.0).fit()
        .on_close(|s: &mut State| s.usage_open = false)
        .child(col().w_full().px(16.0).pb(16.0).max_h(body_h).scroll(ScrollSpec::default())
            .child(c).scroll_bar_styled(crate::theme::scroll_style(t)))
        .footer(footer).build(k, layer);
}

/// While the popup is open it owns Escape and `r` (the TUI's close and refresh keys).
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if !s.usage_open { return false; }
    match &ev.key {
        Key::Escape => { s.usage_open = false; true }
        Key::Text(k) if k.eq_ignore_ascii_case("r") && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt => {
            app::refresh_usage(s);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runs_out_extrapolates_the_current_rate() {
        // Half the week gone, half used: lasts exactly to the reset, so it never runs out early.
        assert_eq!(runs_out_text(Some(50.), Some(WEEK / 2.0), Some(WEEK), 0.), "—");
        // A quarter of the week gone, half used: runs out after another quarter (1d 18h).
        assert_eq!(runs_out_text(Some(50.), Some(WEEK * 0.75), Some(WEEK), 0.), "1d 18h");
        assert_eq!(runs_out_text(Some(0.), Some(WEEK / 2.0), Some(WEEK), 0.), "—");
        assert_eq!(runs_out_text(None, Some(100.), Some(WEEK), 0.), "—");
    }

    #[test]
    fn usage_gauge_left_reserve_and_duration_match_the_tui() {
        assert_eq!(percent_left(Some(24.0)), "76%");
        assert_eq!(percent_left(Some(100.0)), "0%");
        assert_eq!(percent_left(Some(0.2)), "99.8%");
        assert_eq!(percent_left(Some(99.8)), "0.2%");
        assert_eq!(percent_left(None), "—");
        assert_eq!(reserve_text(Some(8.5)), "+8%");
        assert_eq!(reserve_text(reserve(Some(41.5), Some(WEEK / 2.0), Some(WEEK), 0.0)), "+8%");
        assert_eq!(reserve_text(Some(-8.5)), "-8%");
        assert_eq!(reserve_text(Some(0.0)), "0%");
        assert_eq!(reserve(Some(10.), Some(302_400.), Some(WEEK), 0.), Some(40.));
        assert!(reserve(Some(10.), Some(100.), Some(18_000.), 0.).is_none());
        assert!(reserve(Some(10.), Some(100.), None, 0.).is_none());
        assert_eq!(reserve_level(Some(10.)), Level::Green);
        assert_eq!(reserve_level(Some(0.)), Level::Gray);
        assert_eq!(reserve_level(Some(-8.)), Level::Orange);
        assert_eq!(reserve_level(Some(-20.)), Level::Red);
        assert_eq!(duration(None, 0.), "—");
        assert_eq!(duration(Some(59.), 0.), "now");
        assert_eq!(duration(Some(11_400.), 0.), "3h 10m");
        assert_eq!(duration(Some(187_200.), 0.), "2d 4h");
        assert_eq!(duration_largest(5. * 86_400. + 15. * 3600., 0.), "5d");
        assert_eq!(duration_largest(15. * 3600., 0.), "15h");
        assert_eq!(duration_largest(40. * 60., 0.), "40m");
        assert_eq!(duration_largest(0., 0.), "now");
    }

    #[test]
    fn usage_resets_line_names_the_count_and_soonest_expiry() {
        let one = json!({"reset_credits": {"available": 1, "expires_at": [277_200]}});
        assert_eq!(resets_text(&one, 1.0).as_deref(), Some("1 reset · expires in 3d"));
        let many = json!({"reset_credits": {"available": 2, "expires_at": [277_200, 364_000]}});
        assert_eq!(resets_text(&many, 1.0).as_deref(), Some("2 resets · expires in 3d"));
        let none = json!({"reset_credits": {"available": 0, "expires_at": []}});
        assert_eq!(resets_text(&none, 1.0), None);
    }

    #[test]
    fn usage_rows_keep_provider_groups_windows_notes_and_errors() {
        let data: Value = serde_json::from_str(nexus_interface::scenarios::PROVIDER_USAGE).unwrap();
        let rows = rows(&data, 1.0);
        assert!(matches!(rows[0], Row::Header));
        let debug = format!("{rows:?}");
        for hidden in ["Weekly (Breakdown)", "Limit reached", "of credits", "of 300 left", "Prepaid credits: $2.50", "AI credits used this period"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
        assert!(debug.contains("Other xAI note"));
        assert!(debug.contains("Prepaid credits: $1.00"));
        assert!(debug.contains("Could not read the limits: timed out"));
        assert!(debug.contains("2 resets · expires in 3d"));
        assert!(debug.contains("expires: \"3d 12h\""));
        assert!(debug.contains("Updated 0s ago") || debug.contains("Updated 1s ago"));
        let providers = rows.iter().filter(|r| matches!(r, Row::Provider { .. })).count();
        assert_eq!(providers, 11);
    }

    #[test]
    fn unavailable_providers_and_empty_snapshots_have_their_own_rows() {
        let empty = rows(&json!({"fetched": null, "providers": []}), 1.0);
        assert_eq!(empty, vec![Row::Note("No usage snapshot yet. Press r to refresh.".into())]);
        let none = rows(&json!({"fetched": 1.0, "providers": []}), 1.0);
        assert!(none.contains(&Row::Note(EMPTY.into())));
        assert!(none.iter().any(|r| matches!(r, Row::Note(n) if n == "Updated 0s ago")));
        let error = rows(&json!({"fetched": 1.0, "providers": [
            {"id": "bad", "label": "Unavailable", "plan": "Plus", "windows": [], "error": "timed out"}
        ]}), 1.0);
        assert!(error.contains(&Row::Note("Could not read the limits: timed out".into())));
        let quiet = rows(&json!({"fetched": 1.0, "providers": [
            {"id": "quiet", "label": "Quiet", "windows": [], "notes": []}
        ]}), 1.0);
        assert!(quiet.contains(&Row::Note("No limit windows reported.".into())));
    }
}
