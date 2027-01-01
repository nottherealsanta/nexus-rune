//! Context window occupancy and the detailed sidebar breakdown from Core.

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::{BASE_MED, META};
use rune::{Color, El, TextStyle, col, el, icon, row, text};
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub struct UsageSummary {
    cached_share: Option<f64>,
    cost: Option<f64>,
    tokens: Option<(u64, u64, u64)>,
    cost_split: Option<(f64, f64, f64)>,
}

impl UsageSummary {
    pub fn from_totals(totals: &Value) -> Self {
        let input = totals["input"].as_u64();
        let cached = totals["cached"].as_u64();
        let cached_share = input.zip(cached).filter(|&(i, c)| i > 0 && c <= i).map(|(i, c)| c as f64 / i as f64);
        let cost = &totals["cost"];
        Self {
            cached_share,
            cost: cost["total"].as_f64(),
            tokens: input.zip(cached).zip(totals["output"].as_u64()).map(|((i, c), o)| (i, c, o)),
            cost_split: cost["input"].as_f64().zip(cost["cached"].as_f64()).zip(cost["output"].as_f64()).map(|((i, c), o)| (i, c, o)),
        }
    }

    fn cached_label(self) -> String {
        self.cached_share.map_or_else(|| "Not reported".into(), |p| format!("{:.1}%", 100.0 * p))
    }

    fn cost_label(self) -> String {
        self.cost.map_or_else(|| "Not reported".into(), money)
    }
}

pub(crate) fn money(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 { format!("${usd:.4}") } else { format!("${usd:.2}") }
}

fn reading(s: &State, id: Option<&str>) -> Option<(u64, u64, bool)> {
    match id {
        Some(id) => s.context.get(id).map(|&(used, window)| (used, window, s.context_exact.get(id).copied().unwrap_or(true))),
        None => s.draft_ctx.answer.as_ref().and_then(|v| Some((v["used"].as_u64()?, v["window"].as_u64().unwrap_or(0), false))),
    }
}

pub(crate) fn budget(used: u64, window: u64, exact: bool) -> String {
    let prefix = if exact { "" } else { "~" };
    let used_text = crate::fmt::count(used);
    if window == 0 { return format!("{prefix}{used_text} tok · window unknown"); }
    format!("{prefix}{used_text} / {} · {:.0}%", crate::fmt::count(window), (100.0 * used as f64 / window as f64).round())
}

/// The composer meter's compact label: the share of a known window, else the token count.
pub(crate) fn meter_label(used: u64, window: u64, exact: bool) -> String {
    let prefix = if exact { "" } else { "~" };
    if window > 0 {
        format!("{prefix}{:.0}%", (100.0 * used as f64 / window as f64).round())
    } else {
        format!("{prefix}{} tok", crate::fmt::count(used))
    }
}

fn occupancy_tone(fraction: f64, t: &Tokens) -> Color {
    if fraction >= 0.95 { t.error } else if fraction >= 0.8 { t.warning } else { t.accent }
}

fn bar(fraction: f64, height: f32, tone: Color, track: Color) -> El {
    let mut bar = el().w_full().h(height).radius(height / 2.0).fill(track);
    if fraction > 0.0 {
        bar = bar.child(el().w_frac(fraction.min(1.0) as f32).h(height).radius(height / 2.0).fill(tone));
    }
    bar
}

fn remaining(used: u64, window: u64, mark_estimate: bool) -> String {
    if window == 0 { return "Not reported".into(); }
    format!("{}{}", if mark_estimate { "~" } else { "" }, crate::fmt::count(window.saturating_sub(used)))
}

pub fn quick(s: &State, id: Option<&str>, t: &Tokens) -> El {
    let more = el().key("context-more").px(12.0).h(30.0).center().radius(6.0)
        .fill(t.panel).border(1.0, t.border_strong).hover_fill(t.hover)
        .role("button").label("More").focusable(true).child(text("More").font(BASE_MED).color(t.text))
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            crate::app::open_details(s);
            tx.focus("details-tab-context", false);
        });
    let mut summary = col().gap(2.0).grow(1.0).min_w(0.0).child(text("Context").font(BASE_MED).color(t.text));
    let info = reading(s, id);
    summary = summary.child(text(info.map_or_else(|| "Not reported".into(), |(u, w, e)| budget(u, w, e))).font(META).color(t.secondary).wrap());
    let mut body = col().w_full().gap(9.0).child(row().w_full().gap(12.0).center_y().child(summary).child(more));
    if let Some((used, window, exact)) = info {
        let model = id.and_then(|id| s.model.sessions.get(id)).map_or(s.draft_choice.model.as_str(), |x| x.model.as_str());
        let mut tiers = s.catalog.get(model).map(|m| m.tiers.clone()).unwrap_or_default();
        tiers.retain(|&tier| tier > 0 && tier != window);
        tiers.sort_unstable();
        tiers.dedup();
        if !tiers.is_empty() {
            let tiers = tiers.into_iter().map(|tier| format!("{:.1}% at {}", 100.0 * used as f64 / tier as f64, crate::fmt::count(tier))).collect::<Vec<_>>().join(" · ");
            body = body.child(note(format!("Price tiers: {tiers}"), t));
        }
        body = body.child(note(if exact { "Provider usage" } else { "Estimated context" }, t));
    }
    if let Some((used, window, _)) = info.filter(|&(_, w, _)| w > 0) {
        let fraction = used as f64 / window as f64;
        body = body.child(bar(fraction, 4.0, occupancy_tone(fraction, t), t.border));
    }
    let remaining = info.map_or_else(|| "Not reported".into(), |(u, w, e)| remaining(u, w, !e));
    let mut metrics = col().w_full().gap(5.0).pt(7.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(field("Remaining", remaining, t));
    if let Some(id) = id {
        let usage = s.context_usage.get(id).copied().unwrap_or_default();
        if let Some((input, cached, output)) = usage.tokens {
            let count = crate::fmt::count;
            metrics = metrics.child(note(format!("Session: {} in ({} cached) · {} out · {} total", count(input), count(cached), count(output), count(input.saturating_add(output))), t));
        }
        metrics = metrics.child(field("Cached input", usage.cached_label(), t)).child(field("Cost", usage.cost_label(), t));
        if let Some((input, cached, output)) = usage.cost_split {
            metrics = metrics.child(note(format!("Input {} · cached {} · output {}", money(input), money(cached), money(output)), t));
        }
    }
    body = body.child(metrics);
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
    col().w_full().padding(12.0).gap(7.0).radius(crate::metrics::RADIUS_CARD).fill(t.panel).border(1.0, t.border)
}

fn heading(label: &str, t: &Tokens) -> El { text(label.to_owned()).font(BASE_MED).color(t.text) }
fn note(label: impl Into<String>, t: &Tokens) -> El { text(label.into()).font(META).color(t.muted).wrap() }
pub(crate) fn field(label: &str, value: impl Into<String>, t: &Tokens) -> El {
    row().w_full().justify_between().gap(10.0).items_start()
        .child(text(label.to_owned()).font(META).color(t.secondary))
        .child(text(value.into()).font(META).color(t.text).wrap().shrink().min_w(0.0).selectable(true))
}

/// A window-sized grid, independent of the estimated composition shown below it.
fn window_grid(fraction: f64, t: &Tokens) -> El {
    const COLS: usize = 20;
    const ROWS: usize = 3;
    let used = (fraction.clamp(0.0, 1.0) * (COLS * ROWS) as f64).round() as usize;
    let tone = occupancy_tone(fraction, t);
    let mut grid = col().key("context-window-grid").w_full().gap(3.0);
    for i in 0..ROWS {
        let mut cells = row().w_full().gap(3.0);
        for j in 0..COLS {
            cells = cells.child(el().grow(1.0).min_w(0.0).h(9.0).radius(2.0)
                .fill(if i * COLS + j < used { tone } else { t.border }));
        }
        grid = grid.child(cells);
    }
    grid
}

fn usage_card(totals: &Value, summary: UsageSummary, since: Option<f64>, t: &Tokens) -> El {
    let mut usage = panel(t).key("context-usage").child(heading("Usage", t));
    usage = usage.child(field("Cached input", summary.cached_label(), t));
    if let Some(p) = summary.cached_share {
        usage = usage.child(bar(p, 6.0, t.violet, t.border).key("context-cache-bar"));
    }
    for (key, label) in [("input", "Input"), ("cached", "Cached"), ("output", "Output"), ("reasoning", "Reasoning")] {
        if let Some(n) = totals[key].as_u64().filter(|&n| n > 0 || key != "reasoning") {
            usage = usage.child(field(label, crate::fmt::count(n), t));
        }
    }
    usage = usage.child(field("Cost", summary.cost_label(), t));
    if let Some(since) = since {
        usage = usage.child(note(format!("Usage since {}", local_date(since)), t));
    }
    usage
}

pub fn details(s: &State, t: &Tokens) -> El {
    let id = s.model.selected();
    let answer = if id.is_some() { s.context_breakdown.as_ref() } else { s.draft_ctx.answer.as_ref() };
    let mut hero = panel(t).key("context-window").child(heading("Context window", t));
    match reading(s, id) {
        Some((used, window, exact)) => {
            let used_label = crate::fmt::count(used);
            hero = hero.child(text(used_label).font(TextStyle::new(30.0, 500.0).lh(34.0)).color(t.text));
            let detail = if window == 0 { "tokens · window unknown".into() } else {
                format!("of {} tokens · {:.0}% used", crate::fmt::count(window), (100.0 * used as f64 / window as f64).round())
            };
            hero = hero.child(note(detail, t));
            if window > 0 { hero = hero.child(window_grid(used as f64 / window as f64, t)); }
            hero = hero.child(field("Remaining", remaining(used, window, false), t));
            if !exact { hero = hero.child(note("Estimated context", t)); }
        }
        None => hero = hero.child(note("Not reported", t)).child(field("Remaining", "Not reported", t)),
    }
    let mut body = col().w_full().gap(12.0).child(hero);
    if let Some(id) = id {
        if let Some(v) = answer {
            let stats = &v["stats"];
            let since = stats["usage_since"].as_f64().filter(|&since| stats["created"].as_f64().is_some_and(|created| since > created + 60.0));
            body = body.child(usage_card(&v["totals"], UsageSummary::from_totals(&v["totals"]), since, t));
        } else if let Some(summary) = s.context_usage.get(id) {
            body = body.child(usage_card(&Value::Null, *summary, None, t));
        }
    }
    let Some(v) = answer else {
        let message = if id.is_none() { "No context estimate yet." }
            else if s.context_breakdown_failed { "Could not load the breakdown. Reopen Context to retry." }
            else { "Loading breakdown…" };
        return body.child(note(message, t));
    };

    let parts = &v["parts"];
    let breakdown = [
        ("instructions", "System prompt", t.violet), ("instruction_file", "AGENTS.md", t.warning),
        ("tools", "Tool definitions", t.success), ("skills", "Skills", t.info), ("mcp", "MCP", t.secondary),
        ("conversation", "Conversation", t.accent), ("tool_history", "Tool calls & results", t.success),
        ("messages", "Conversation & tools", t.accent),
    ].into_iter().filter(|(key, _, _)| *key != "messages" || parts.get("conversation").is_none())
        .filter_map(|(key, label, tone)| Some((label, parts[key].as_u64()?, tone))).collect::<Vec<_>>();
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
        let mut entry = row().w_full().min_h(21.0).gap(7.0).center_y()
            .child(el().size(7.0, 7.0).radius(2.0).fill(tone))
            .child(text(label).font(META).color(t.secondary).grow(1.0).min_w(0.0));
        if sum > 0.0 && id.is_some() {
            entry = entry.child(el().w(50.0).child(bar(n as f64 / sum, 3.0, tone, t.border)));
        }
        card = card.child(entry.child(row().w(48.0).justify_end()
            .child(text(crate::fmt::count(n)).font(META).color(t.text))));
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
            let copy = el().key("copy-session-id").size(26.0, 26.0).center().radius(4.0).hover_fill(t.hover)
                .role("button").label("Copy session id").help("Copy session id").focusable(true)
                .child(icon(&crate::icons::COPY, 14.0).color(t.secondary))
                .on_press(|s: &mut State, tx: &mut rune::Tx| crate::commands::run(s, "session.copy_id", tx));
            session = session.child(row().center_y().gap(6.0).child(field("Id", id, t).grow(1.0).min_w(0.0)).child(copy))
                .child(field("Directory", crate::fmt::home_path(&x.directory, &s.home), t));
        }
        body = body.child(session);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_distinguishes_estimates_and_unknown_windows() {
        assert_eq!(budget(45_000, 200_000, true), "45.0K / 200K · 23%");
        assert_eq!(budget(45_000, 0, false), "~45.0K tok · window unknown");
        assert_eq!(meter_label(45_000, 200_000, true), "23%");
        assert_eq!(meter_label(45_000, 200_000, false), "~23%");
        assert_eq!(meter_label(80, 0, true), "80 tok");
        assert_eq!(meter_label(82, 0, false), "~82 tok");
    }

    #[test]
    fn cache_percentage_requires_valid_reported_input() {
        for (totals, label) in [
            (serde_json::json!({"input": 0, "cached": 0}), "Not reported"),
            (serde_json::json!({"input": 5, "cached": 7}), "Not reported"),
            (serde_json::json!({"input": 5}), "Not reported"),
            (serde_json::json!({"input": 5, "cached": 0}), "0.0%"),
        ] {
            assert_eq!(UsageSummary::from_totals(&totals).cached_label(), label);
        }
    }
}
