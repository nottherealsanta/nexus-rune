//! Context window occupancy and the detailed sidebar breakdown from Core.

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::{BASE_MED, META};
use rune::{El, col, el, row, text};

fn reading(s: &State, id: Option<&str>) -> Option<(u64, u64, bool)> {
    match id {
        Some(id) => s.context.get(id).map(|&(used, window)| (used, window, s.context_exact.get(id).copied().unwrap_or(true))),
        None => s.draft_ctx.answer.as_ref().and_then(|v| Some((v["used"].as_u64()?, v["window"].as_u64().unwrap_or(0), false))),
    }
}

fn budget(used: u64, window: u64, exact: bool) -> String {
    let prefix = if exact { "" } else { "~" };
    let used_text = crate::fmt::count(used);
    if window == 0 { return format!("{prefix}{used_text} tokens · window unknown"); }
    format!("{prefix}{used_text} / {} · {:.0}%", crate::fmt::count(window), (100.0 * used as f64 / window as f64).round())
}

fn meter(used: u64, window: u64, t: &Tokens) -> El {
    let fraction = used as f64 / window as f64;
    let tone = if fraction >= 0.95 { t.error } else if fraction >= 0.8 { t.warning } else { t.accent };
    el().w_full().h(5.0).radius(2.5).fill(t.border)
        .child(el().w_frac(fraction.clamp(0.0, 1.0) as f32).h(5.0).radius(2.5).fill(tone))
}

pub fn quick(s: &State, id: Option<&str>, t: &Tokens) -> El {
    let more = el().key("context-more").px(10.0).h(28.0).center().radius(6.0).fill(t.raised).hover_fill(t.hover)
        .role("button").label("More").focusable(true).child(text("More").font(META).color(t.text))
        .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
            crate::app::open_details(s, false);
            tx.focus("details-tab-context", false);
        });
    let mut summary = col().gap(2.0).grow(1.0).min_w(0.0).child(text("Context").font(BASE_MED).color(t.text));
    let info = reading(s, id);
    summary = summary.child(text(info.map_or_else(|| "Not reported".into(), |(u, w, e)| budget(u, w, e))).font(META).color(t.secondary).wrap());
    let mut body = col().w_full().gap(9.0).child(row().w_full().gap(12.0).center_y().child(summary).child(more));
    if let Some((used, window, _)) = info.filter(|&(_, w, _)| w > 0) { body = body.child(meter(used, window, t)); }
    body
}

fn local_date(secs: f64) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs * 1000.0));
        format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { return "unknown".into(); }
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

fn panel(t: &Tokens) -> El {
    col().w_full().padding(12.0).gap(7.0).radius(9.0).fill(t.panel).border(1.0, t.border)
}

fn heading(label: &str, t: &Tokens) -> El { text(label.to_owned()).font(BASE_MED).color(t.text) }
fn note(label: impl Into<String>, t: &Tokens) -> El { text(label.into()).font(META).color(t.muted).wrap() }
fn field(label: &str, value: impl Into<String>, t: &Tokens) -> El {
    row().w_full().justify_between().gap(10.0).items_start()
        .child(text(label.to_owned()).font(META).color(t.secondary))
        .child(text(value.into()).font(META).color(t.text).wrap().shrink().min_w(0.0).selectable(true))
}

pub fn details(s: &State, t: &Tokens) -> El {
    let id = s.model.selected();
    let mut hero = panel(t).key("context-window").child(heading("Context window", t));
    match reading(s, id) {
        Some((used, window, exact)) => {
            let used_label = format!("{}{}", if exact { "" } else { "~" }, crate::fmt::count(used));
            hero = hero.child(text(used_label).font(rune::TextStyle::new(28.0, 500.0).lh(32.0)).color(t.text));
            let detail = if window == 0 { "tokens · window unknown".into() } else {
                format!("of {} tokens · {:.0}% used", crate::fmt::count(window), (100.0 * used as f64 / window as f64).round())
            };
            hero = hero.child(note(detail, t));
            if window > 0 { hero = hero.child(meter(used, window, t)); }
        }
        None => hero = hero.child(note("Not reported", t)),
    }
    let mut body = col().w_full().gap(12.0).child(hero);
    let answer = if id.is_some() { s.context_breakdown.as_ref() } else { s.draft_ctx.answer.as_ref() };
    let Some(v) = answer else {
        let message = if id.is_none() { "No context estimate yet." }
            else if s.context_breakdown_failed { "Could not load the breakdown. Reopen Context to retry." }
            else { "Loading breakdown…" };
        return body.child(note(message, t));
    };

    let parts = &v["parts"];
    let breakdown = [
        ("instructions", "System prompt", t.violet), ("instruction_file", "AGENTS.md", t.warning),
        ("tools", "Tools", t.success), ("skills", "Skills", t.info), ("mcp", "MCP", t.secondary),
        ("messages", "Messages", t.accent),
    ].into_iter().filter_map(|(key, label, tone)| Some((label, parts[key].as_u64()?, tone))).collect::<Vec<_>>();
    let sum = breakdown.iter().map(|(_, n, _)| *n as f64).sum::<f64>();
    let mut card = panel(t).key("context-breakdown").child(heading("Breakdown", t));
    if sum > 0.0 && id.is_some() {
        // The colored strip is composition of the estimates, not occupancy of the model window.
        let mut strip = row().w_full().h(6.0).radius(3.0).fill(t.border);
        for &(_, n, tone) in &breakdown {
            if n > 0 { strip = strip.child(el().h(6.0).w_frac((n as f64 / sum) as f32).fill(tone)); }
        }
        card = card.child(strip);
    }
    for (label, n, tone) in breakdown {
        card = card.child(row().w_full().gap(7.0).center_y()
            .child(el().size(7.0, 7.0).radius(2.0).fill(tone))
            .child(field(label, format!("~{}", crate::fmt::count(n)), t).grow(1.0).min_w(0.0)));
    }
    body = body.child(card.child(note("Breakdown is estimated and may not add up to the window reading.", t)));
    if let Some(id) = id {
        let stats = &v["stats"];
        let mut session = panel(t).key("context-session").child(heading("Session", t));
        if let Some(x) = s.model.sessions.get(id) {
            session = session.child(field("Agent", &x.agent, t)).child(field("Model", &x.model, t))
                .child(field("Effort", if x.effort.is_empty() { "default" } else { &x.effort }, t));
        }
        let created = stats["created"].as_f64();
        if let Some(created) = created {
            let relative = crate::fmt::rel_time(created, s.now);
            let relative = if relative == "now" || relative.is_empty() { relative } else { format!("{relative} ago") };
            session = session.child(field("Started", format!("{} · {}", relative, crate::fmt::clock_with(created, s.time_format())), t));
        }
        for (key, label) in [("turns", "Turns"), ("tool_calls", "Tool calls"), ("requests", "Requests")] {
            if let Some(n) = stats[key].as_u64() { session = session.child(field(label, n.to_string(), t)); }
        }
        if let Some(x) = s.model.sessions.get(id) {
            let copy = el().key("copy-session-id").px(7.0).h(24.0).center().radius(4.0).hover_fill(t.hover)
                .role("button").label("Copy session id").child(text("Copy").font(META).color(t.secondary))
                .on_press_tx(|s: &mut State, tx: &mut rune::Tx| crate::commands::run(s, "session.copy_id", tx));
            session = session.child(row().center_y().gap(6.0).child(field("Id", id, t).grow(1.0).min_w(0.0)).child(copy))
                .child(field("Directory", crate::fmt::home_path(&x.directory, &s.home), t));
        }
        let mut usage = panel(t).key("context-usage").child(heading("Usage", t));
        let totals = &v["totals"];
        for (key, label) in [("input", "Input"), ("cached", "Cached"), ("output", "Output"), ("reasoning", "Reasoning")] {
            if let Some(n) = totals[key].as_u64().filter(|&n| n > 0 || key != "reasoning") {
                usage = usage.child(field(label, crate::fmt::count(n), t));
            }
        }
        let cost = totals["cost"]["total"].as_f64().map(|usd| format!("${usd:.2}")).unwrap_or_else(|| "unknown".into());
        usage = usage.child(field("Cost", cost, t));
        if let Some(since) = stats["usage_since"].as_f64().filter(|&since| created.is_some_and(|created| since > created + 60.0)) {
            usage = usage.child(note(format!("Usage since {}", local_date(since)), t));
        }
        body = body.child(session).child(usage);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_distinguishes_estimates_and_unknown_windows() {
        assert_eq!(budget(45_000, 200_000, true), "45.0K / 200K · 23%");
        assert_eq!(budget(45_000, 0, false), "~45.0K tokens · window unknown");
    }
}
