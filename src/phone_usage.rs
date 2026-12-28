//! The phone's read-only Usage page under Settings (docs/phone-design.md). Numbers and wording come from
//! `usage_ui::rows`, so the phone and the desktop dialog cannot disagree.

use rune::{El, Tx, col, el, row, text};
use serde_json::{Value, json};

use crate::app::State;
use crate::icons as ic;
use crate::net;
use crate::phone_parts::{self as parts, glyph};
use crate::phone_style::{self as style, EDGE, Kind, RIGHT, TARGET};
use crate::theme::Tokens;
use crate::usage_ui::{self, Row};

/// The `settings_page` this page is pushed as.
pub const PAGE: &str = "usage";
/// Opening the page asks the providers again only for a snapshot older than this.
const STALE_SECS: f64 = 300.0;
const NO_SNAPSHOT: &str = "No usage snapshot yet.";

#[derive(Default)]
pub struct PhoneUsage {
    pub refreshing: bool,
    pub error: Option<String>,
    /// Bumped when the Core address changes, so the old Core's late replies are ignored.
    core: u64,
}

fn stale(usage: &Value, now: f64) -> bool { usage["fetched"].as_f64().is_none_or(|at| now - at > STALE_SECS) }

/// Read Core's cached snapshot; `opened` also refreshes a stale one.
pub fn load(s: &mut State, opened: bool) {
    let core = s.phone.usage.core;
    net::send(&s.handle, "GET", "/api/usage", None, move |s: &mut State, r, _| {
        if s.phone.usage.core == core { loaded(s, opened, r); }
    });
}

/// The Core address changed: its usage is not the new one's.
pub fn forget(s: &mut State) {
    s.usage = None;
    s.usage_error = None;
    s.phone.usage = PhoneUsage { core: s.phone.usage.core + 1, ..Default::default() };
    s.model.bump();
}

fn loaded(s: &mut State, opened: bool, r: Result<Value, String>) {
    // A refresh in flight answers with something newer than this.
    if s.phone.usage.refreshing { return; }
    match r {
        Ok(v) => {
            let old = stale(&v, crate::fmt::now());
            s.usage = Some(v);
            s.phone.usage.error = None;
            if opened && old && s.phone.settings_page.as_deref() == Some(PAGE) { refresh(s); }
        }
        Err(e) => s.phone.usage.error = Some(e),
    }
    s.model.bump();
}

/// Not `app::refresh_usage`: that opens the desktop dialog, which would then own Escape and `r`.
pub fn refresh(s: &mut State) {
    if s.phone.usage.refreshing { return; }
    s.phone.usage.refreshing = true;
    s.phone.usage.error = None;
    s.model.bump();
    let core = s.phone.usage.core;
    net::send(&s.handle, "POST", "/api/usage", Some(json!({})), move |s: &mut State, r, _| {
        if s.phone.usage.core == core { refreshed(s, r); }
    });
}

fn refreshed(s: &mut State, r: Result<Value, String>) {
    s.phone.usage.refreshing = false;
    match r {
        Ok(v) => s.usage = Some(v),
        Err(e) => s.phone.usage.error = Some(e),
    }
    s.model.bump();
}

/// The provider with the least left in any of its windows: `("Claude", "38% left")`.
pub fn lowest(usage: &Value, now: f64) -> Option<(String, String)> {
    let mut provider = String::new();
    let mut best: Option<(f64, String, String)> = None;
    for r in usage_ui::rows(usage, now) {
        match r {
            Row::Provider { name, .. } => provider = name,
            Row::Window { used: Some(used), left, .. } if best.as_ref().is_none_or(|b| used > b.0) => {
                best = Some((used, provider.clone(), left));
            }
            _ => {}
        }
    }
    best.map(|(_, name, left)| (name, format!("{left} left")))
}

/// The Settings list's row.
pub fn settings_row(s: &State, t: &Tokens, press: rune::Color) -> El {
    let value = s.usage.as_ref().and_then(|u| lowest(u, s.now));
    let label = value.as_ref().map_or("Usage".to_owned(), |(name, left)| format!("Usage, {name} {left}"));
    let mut side = row().key("value-usage").grow(1.0).shrink().min_w(0.0).justify_end().gap(5.0);
    if let Some((name, left)) = value {
        // The name gives way, never the figure.
        side = side.child(text(name).font(style::meta(400.0)).color(t.muted).truncate().shrink().min_w(0.0))
            .child(text(left).font(style::meta(400.0)).color(t.muted));
    }
    row().key(PAGE).w_full().min_h(48.0).pl(EDGE).pr(RIGHT).gap(8.0).center_y().role("button").label(label).press_fill(press)
        .child(text("Usage").font(style::list(400.0)).color(t.text))
        .child(side)
        .child(glyph(&ic::CHEVRON_RIGHT, 16.0, t.muted))
        .on_press(|s: &mut State, tx: &mut Tx| crate::phone::push(s, tx, |s, _| open(s)))
}

fn open(s: &mut State) {
    s.phone.settings_page = Some(PAGE.to_owned());
    s.phone.under.settings = false;
    s.phone.usage.error = None;
    load(s, true);
}

/// A line of plain text on the text edge.
fn line(key: String, words: String, color: rune::Color) -> El {
    row().key(key).w_full().pl(EDGE).pr(RIGHT).py(4.0).child(text(words).font(style::meta(400.0)).color(color).wrap().shrink().min_w(0.0))
}

fn link(key: String, url: String, t: &Tokens) -> El {
    parts::icon_target(&ic::EXTERNAL_LINK, "Open usage page", 18.0, t).key(key)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_url(&url) { s.notice = Some(e.to_string()); }
        })
}

/// The snapshot's age and Refresh, with a failed read or refresh under them.
fn status(s: &State, t: &Tokens, age: Option<String>) -> El {
    let busy = s.phone.usage.refreshing;
    let label = if busy { "Refreshing…" } else { "Refresh" };
    let mut button = style::button("usage-refresh", label, Kind::Outlined, t, t.canvas).min_h(TARGET).px(16.0);
    if !busy { button = button.on_press(refresh); }
    let mut c = col().key("usage-status").w_full().child(row().w_full().min_h(52.0).pl(EDGE).pr(RIGHT).gap(12.0).center_y()
        .child(row().grow(1.0).shrink().min_w(0.0)
            .child(text(age.unwrap_or_default()).font(style::time()).color(t.muted).wrap().shrink().min_w(0.0).key("usage-updated")))
        .child(button));
    if let Some(error) = &s.phone.usage.error {
        let verb = if s.usage.is_some() { "refresh" } else { "load" };
        c = c.child(line("usage-failure".into(), format!("Could not {verb} provider usage: {error}"), t.error));
    }
    c
}

pub fn view(s: &State, t: &Tokens) -> El {
    let mut page = col().key("usage-page").w_full().pb(24.0);
    let Some(usage) = &s.usage else {
        page = page.child(status(s, t, None));
        if s.phone.usage.error.is_none() { page = page.child(line("usage-loading".into(), "Reading provider usage…".into(), t.muted)); }
        return page;
    };
    let rows = if usage.get("fetched").is_some_and(Value::is_null) {
        // The desktop's line names its `r` key.
        vec![Row::Note(NO_SNAPSHOT.into())]
    } else {
        usage_ui::rows(usage, s.now)
    };
    let age = rows.iter().find_map(|r| match r { Row::Note(n) if n.starts_with("Updated ") => Some(n.clone()), _ => None });
    page = page.child(status(s, t, age));
    let mut providers = 0;
    for (i, r) in rows.into_iter().enumerate() {
        match r {
            Row::Header | Row::Gap => {}
            Row::Provider { id, name, plan, url } => {
                let base = usage["providers"].as_array().into_iter().flatten()
                    .find(|p| p["id"].as_str() == Some(id.as_str())).and_then(|p| p["base"].as_str()).unwrap_or(&id);
                if providers > 0 { page = page.child(el().w_full().pt(12.0).child(parts::hairline(t.border))); }
                providers += 1;
                let mut words = col().grow(1.0).shrink().min_w(0.0)
                    .child(text(name).font(style::list(700.0)).color(t.text).wrap());
                if !plan.is_empty() { words = words.child(text(plan).font(style::meta(400.0)).color(t.muted).wrap()); }
                let mut head = row().key(format!("usage-provider-{id}")).w_full().min_h(56.0).pt(8.0).pl(style::TEXT).pr(8.0).center_y()
                    .child(words)
                    .child(parts::lead(glyph(ic::provider_mark(base), 20.0, t.text), 8.0, 48.0));
                if !url.is_empty() { head = head.child(link(format!("usage-link-{id}"), url, t)); }
                page = page.child(head);
            }
            // The provider's heading already holds the one link to the same page.
            Row::Resets { text: words, .. } => page = page.child(line(format!("usage-resets-{i}"), words, t.secondary)),
            Row::Window { label, used, left, reserve, runs_out, expires, .. } => {
                let frac = used.filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 100.0) as f32 / 100.0;
                let detail: Vec<String> = [("Expires", expires), ("Reserve", reserve), ("Runs out", runs_out)].into_iter()
                    .filter(|(_, v)| v != "—").map(|(k, v)| format!("{k} {v}")).collect();
                let left = if used.is_some() { format!("{left} left") } else { left };
                let mut w = col().key(format!("usage-window-{i}")).w_full().pl(EDGE).pr(RIGHT).py(6.0).gap(6.0)
                    .child(row().w_full().gap(12.0)
                        .child(row().grow(1.0).shrink().min_w(0.0).child(text(label).font(style::list(400.0)).color(t.text).wrap().shrink().min_w(0.0)))
                        .child(text(left).font(style::list(500.0).features("'tnum' 1")).color(t.text)))
                    .child(el().key(format!("usage-bar-{i}")).w_full().h(4.0).radius(2.0).fill(t.border)
                        .child(el().key(format!("usage-fill-{i}")).h(4.0).radius(2.0).w_frac(frac).fill(usage_ui::tone(t, used))));
                if !detail.is_empty() {
                    w = w.child(text(detail.join(" · ")).font(style::time()).color(t.muted).wrap().key(format!("usage-detail-{i}")));
                }
                page = page.child(w);
            }
            Row::Note(n) if n.starts_with("Updated ") => {}
            Row::Note(n) => {
                let color = if n.starts_with("Could not read the limits:") { t.error } else { t.muted };
                page = page.child(line(format!("usage-note-{i}"), n, color));
            }
        }
    }
    page
}

#[cfg(test)]
#[path = "phone_usage_tests.rs"]
mod tests;
