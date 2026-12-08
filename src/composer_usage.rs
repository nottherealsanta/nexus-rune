//! The composer's context meter tooltip (NSH's `usageLines` in `ui/composer.tsx`): occupancy
//! against each price tier and the window, whether Core measured it, and the session's token totals
//! and cost when they are known.

use crate::app::State;
use rune::{El, col, row, text};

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

pub fn panel(s: &State, id: Option<&str>, t: &crate::theme::Tokens) -> El {
    let answer = if id.is_some() { s.context_breakdown.as_ref() } else { s.draft_ctx.answer.as_ref() };
    let mut body = col().w_full().gap(4.0);
    let Some(v) = answer else { return body.child(text("Loading…").font(crate::ui::META).color(t.muted)); };
    let num = |v: &serde_json::Value, key: &str| v.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0);
    let used = num(v, "used");
    let window = num(v, "window");
    let pct = if window == 0 { 0.0 } else { 100.0 * used as f64 / window as f64 };
    let title = format!("{}{} / {} · {:.0}%", if v.get("exact").and_then(serde_json::Value::as_bool) == Some(true) { "" } else { "~" }, crate::fmt::count(used), crate::fmt::count(window), pct);
    body = body.child(row().w_full().justify_between().child(text("Context").font(crate::ui::BASE).color(t.text)).child(text(title).font(crate::ui::META).color(t.muted)));
    let model = model_ref(s, id);
    let provider = s.catalog.get(&model).map(|c| c.provider.clone()).unwrap_or_else(|| model.split('/').next().unwrap_or_default().to_owned());
    body = body.child(text(format!("{} · {}", s.model_name(&model), provider)).font(crate::ui::META).color(t.muted));
    let section = |label: &str| text(label.to_owned()).font(crate::ui::BASE).color(t.text).pt(8.0);
    let line = |label: &str, value: String| row().w_full().justify_between().child(text(label.to_owned()).font(crate::ui::META).color(t.secondary)).child(text(value).font(crate::ui::META).color(t.text));
    body = body.child(section("Breakdown"));
    let parts = &v["parts"];
    for (key, label) in [("instructions", "System prompt"), ("instruction_file", "AGENTS.md"), ("tools", "Tools"), ("skills", "Skills"), ("mcp", "MCP"), ("messages", "Messages")] {
        if matches!(key, "skills" | "mcp" | "messages") && parts.get(key).is_none() { continue; }
        body = body.child(line(label, format!("~{}", crate::fmt::count(num(parts, key)))));
    }
    if id.is_some() {
        let stats = &v["stats"];
        let created = stats["created"].as_f64().unwrap_or(0.0);
        body = body.child(section("Session"));
        let relative = crate::fmt::rel_time(created, s.now);
        let relative = if relative == "now" || relative.is_empty() { relative } else { format!("{relative} ago") };
        body = body.child(line("Started", format!("{} · {}", relative, crate::fmt::clock_with(created, s.time_format()))));
        for (key, label) in [("turns", "Turns"), ("tool_calls", "Tool calls"), ("requests", "Requests")] { body = body.child(line(label, num(stats, key).to_string())); }
        body = body.child(section("Usage"));
        let totals = &v["totals"];
        for (key, label) in [("input", "Input"), ("cached", "Cached"), ("output", "Output"), ("reasoning", "Reasoning")] {
            let n = num(totals, key);
            if key == "reasoning" && n == 0 { continue; }
            body = body.child(line(label, crate::fmt::count(n)));
        }
        body = body.child(line("Cost", totals["cost"]["total"].as_f64().map(money).unwrap_or_else(|| "unknown".into())));
        if let Some(since) = stats["usage_since"].as_f64().filter(|since| *since > created + 60.0) {
            body = body.child(text(format!("Usage since {}", local_date(since))).font(crate::ui::META).color(t.muted));
        }
    }
    body.child(text("Breakdown is estimated").font(crate::ui::META).color(t.muted).pt(8.0))
}

fn compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{}M", format!("{:.1}", n as f64 / 1e6).trim_end_matches(".0"))
    } else if n >= 10_000 {
        format!("{}K", (n as f64 / 1000.0).round() as u64)
    } else if n >= 1000 {
        format!("{}K", format!("{:.1}", n as f64 / 1000.0).trim_end_matches(".0"))
    } else {
        n.to_string()
    }
}

/// Full token counts with thousands separators, as NSH's `toLocaleString` writes them.
fn count_full(n: u64) -> String {
    let mut out = String::new();
    for (i, c) in n.to_string().chars().enumerate() {
        if i > 0 && (n.to_string().len() - i) % 3 == 0 { out.push(','); }
        out.push(c);
    }
    out
}

fn money(usd: f64) -> String {
    if usd >= 0.01 || usd == 0.0 { format!("${usd:.2}") } else { format!("${usd:.4}") }
}

fn percent(used: u64, limit: u64) -> String { format!("{:.1}%", 100.0 * used as f64 / limit as f64) }

/// The model whose window and tiers the meter explains: the session's, else the draft's.
pub fn model_ref(s: &State, id: Option<&str>) -> String {
    match id.and_then(|id| s.model.sessions.get(id)) {
        Some(session) => session.model.clone(),
        None => s.draft_choice.model.clone(),
    }
}

/// The hover card's lines for the composer's meter; empty when there is no reading.
pub fn lines(s: &State, id: Option<&str>) -> Vec<String> {
    let (used, window, exact) = match id {
        Some(id) => {
            let Some((used, window)) = s.context.get(id).copied().filter(|c| c.0 > 0) else { return Vec::new() };
            (used, Some(window).filter(|w| *w > 0), s.context_exact.get(id).copied().unwrap_or(true))
        }
        None => {
            let Some(answer) = s.draft_ctx.answer.as_ref() else { return Vec::new() };
            let used = answer.get("used").and_then(serde_json::Value::as_u64).unwrap_or(0);
            if used == 0 { return Vec::new(); }
            (used, answer.get("window").and_then(serde_json::Value::as_u64).filter(|w| *w > 0), false)
        }
    };
    let mut tiers = s.catalog.get(&model_ref(s, id)).map(|c| c.tiers.clone()).unwrap_or_default();
    tiers.retain(|tier| *tier > 0 && Some(*tier) != window);
    tiers.sort_unstable();
    tiers.dedup();

    let mut lines = vec![match window {
        Some(window) => format!("Context: {} of {} tokens", count_full(used), count_full(window)),
        None => format!("Context: {} tokens (window unknown)", count_full(used)),
    }];
    let mut detail: Vec<String> = tiers.iter().map(|tier| format!("{} at {}", percent(used, *tier), compact(*tier))).collect();
    if let Some(window) = window { detail.push(format!("{} of window", percent(used, window))); }
    if !detail.is_empty() { lines.push(detail.join(" · ")); }
    lines.push(if id.is_none() {
        "Estimated context."
    } else if exact {
        "Provider usage."
    } else {
        "Estimated context."
    }.to_owned());

    if let Some(view) = s.model.view.as_ref().filter(|v| id == Some(v.session_id.as_str())) {
        let (mut input, mut cached, mut output, mut requests) = (0u64, 0u64, 0u64, 0u64);
        for row in view.usage_models.values() {
            input += row.input;
            cached += row.cached;
            output += row.output;
            requests += row.requests;
        }
        if requests > 0 {
            lines.push(format!(
                "Session: {} in ({} cached) · {} out · {} total tokens",
                compact(input), compact(cached), compact(output), compact(input + output)
            ));
            let mut cost: Option<(f64, f64, f64)> = Some((0.0, 0.0, 0.0));
            for (model, row) in &view.usage_models {
                let Some(c) = s.catalog.get(model) else { cost = None; break; };
                let Some(input_price) = c.input_cost else { cost = None; break; };
                let Some(output_price) = c.output_cost else { cost = None; break; };
                let cache_price = c.cache_read_cost.unwrap_or(input_price);
                let per_million = |tokens: u64, price: f64| tokens as f64 * price / 1_000_000.0;
                if let Some((input_cost, cached_cost, output_cost)) = cost.as_mut() {
                    *input_cost += per_million(row.input.saturating_sub(row.cached), input_price);
                    *cached_cost += per_million(row.cached, cache_price);
                    *output_cost += per_million(row.output, output_price);
                }
            }
            lines.push(match cost {
                Some((input_cost, cached_cost, output_cost)) => format!(
                    "Cost: {} (input {} · cached {} · output {})",
                    money(input_cost + cached_cost + output_cost), money(input_cost), money(cached_cost), money(output_cost)
                ),
                None => "Cost: unknown (no models.dev price for a model used)".to_owned(),
            });
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LedgerRow, Session, View};

    #[test]
    fn compact_and_percent_read_like_the_other_clients() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1500), "1.5K");
        assert_eq!(compact(15_400), "15K");
        assert_eq!(compact(1_500_000), "1.5M");
        assert_eq!(percent(50_000, 200_000), "25.0%");
    }

    #[test]
    fn a_sessions_lines_cover_window_tiers_totals_and_cost() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut session = Session { id: "s1".into(), model: "m/one".into(), ..Default::default() };
        session.model = "m/one".into();
        s.model.sessions.insert("s1".into(), session);
        s.model.view = Some(View { session_id: "s1".into(), ..Default::default() });
        s.model.view.as_mut().unwrap().usage_models.insert("m/one".into(), LedgerRow { requests: 2, input: 50_000, cached: 10_000, output: 5_000, reasoning: 0 });
        s.context.insert("s1".into(), (45_000, 200_000));
        s.context_exact.insert("s1".into(), true);
        s.catalog.insert("m/one".into(), crate::app::CatalogModel {
            name: "One".into(), provider: "m".into(), context: 200_000, efforts: Vec::new(), zmx: false,
            input_cost: Some(3.0), output_cost: Some(15.0), cache_read_cost: Some(0.3), tiers: vec![100_000, 200_000],
        });
        let lines = lines(&s, Some("s1"));
        assert_eq!(lines[0], "Context: 45,000 of 200,000 tokens");
        assert_eq!(lines[1], "45.0% at 100K · 22.5% of window");
        assert_eq!(lines[2], "Provider usage.");
        assert_eq!(lines[3], "Session: 50K in (10K cached) · 5K out · 55K total tokens");
        assert!(lines[4].starts_with("Cost: $0."), "{:?}", lines[4]);
    }

    #[test]
    fn a_draft_reports_estimated_context_without_totals() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft_ctx.answer = Some(serde_json::json!({"used": 13425, "window": 1_000_000}));
        let lines = lines(&s, None);
        assert_eq!(lines[0], "Context: 13,425 of 1,000,000 tokens");
        assert_eq!(lines[2], "Estimated context.");
        assert!(!lines.iter().any(|l| l.starts_with("Session:")));
    }
}
