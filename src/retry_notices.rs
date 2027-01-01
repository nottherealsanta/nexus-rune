//! Provider retry notices (`nexus-nsh/src/ui/retry-notices.tsx`): the latest retry or exhaustion
//! above the timeline with Details, and the "Provider retry history" dialog. Saved turn attempts
//! and live `retry_*` events feed the same list.

use rune::{El, col, row, text};
use rune_kit::{Dialog, Kit};
use serde_json::Value;

use crate::app::State;
use crate::model::{Attempt, Turn};
use crate::theme::Tokens;
use crate::ui::{BASE, META};

#[derive(Clone, Debug, PartialEq)]
pub struct RetryNotice {
    pub key: String,
    pub time: f64,
    pub text: String,
    pub detail: Option<String>,
    pub error: bool,
}

fn attempt_time(a: &Attempt, request_time: f64, turn_started: f64) -> f64 {
    a.finished.or(a.started).unwrap_or(if request_time > 0.0 { request_time } else { turn_started })
}

/// All retry notices of a session, oldest first.
pub fn notices(turns: &[Turn], scratch: &[Value]) -> Vec<RetryNotice> {
    let mut out = Vec::new();
    for turn in turns.iter().filter(|t| t.status != "running") {
        for request in &turn.requests {
            let attempts = &request.attempts;
            for (i, a) in attempts.iter().enumerate() {
                let next = attempts.get(i + 1);
                let time = attempt_time(a, request.time, turn.started);
                if let Some(next) = next {
                    let delay = next.delay.map(|d| format!(" in {}", crate::fmt::duration(d))).unwrap_or_default();
                    out.push(RetryNotice {
                        key: format!("retry-{}-{}", request.model, next.n),
                        time, text: format!("provider retry attempt {}{}", next.n, delay),
                        detail: a.error.clone(), error: false,
                    });
                } else if i > 0 && a.status == "failed" {
                    out.push(RetryNotice {
                        key: "retry-end".into(), time, text: "provider retries exhausted".into(),
                        detail: a.error.clone(), error: true,
                    });
                }
            }
        }
    }
    for event in scratch {
        let ty = event.get("type").and_then(Value::as_str).unwrap_or("");
        let data = event.get("data").unwrap_or(&Value::Null);
        let base = |text: String, detail: Option<String>, error: bool| RetryNotice {
            key: format!("retry-event-{}", event.get("id").and_then(Value::as_i64).unwrap_or(0)),
            time: event.get("time").and_then(Value::as_f64).unwrap_or(0.0), text, detail, error,
        };
        let reason = data.get("reason").and_then(Value::as_str).map(str::to_owned);
        match ty {
            "retry_scheduled" if data.get("phase").and_then(Value::as_str) == Some("waiting_network") => {
                let wait = data.get("delay").and_then(Value::as_f64).map(|d| format!(" · retrying in {}", crate::fmt::duration(d))).unwrap_or_default();
                out.push(base(format!("Waiting for network{wait}"), reason, false));
            }
            "retry_scheduled" => {
                let delay = data.get("delay").and_then(Value::as_f64).map(|d| crate::fmt::duration(d)).unwrap_or_else(|| "?".into());
                let retry = format!("provider retry {}/{} in {delay}",
                    data.get("attempt").and_then(Value::as_u64).map_or_else(String::new, |n| n.to_string()),
                    data.get("max_attempts").and_then(Value::as_u64).map_or_else(String::new, |n| n.to_string()));
                let text = if data.get("discarded").and_then(Value::as_bool) == Some(true) {
                    format!("The response broke off. It was discarded and the request is being sent again. · {retry}")
                } else { retry };
                out.push(base(text, reason, false));
            }
            "retry_started" => out.push(base(format!("provider retry started (attempt {})",
                data.get("attempt").and_then(Value::as_u64).map_or_else(String::new, |n| n.to_string())), None, false)),
            "retry_exhausted" => out.push(base("provider retries exhausted".into(), reason, true)),
            _ => {}
        }
    }
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

/// The notice the strip shows: a pending start's last live event, or a failed turn's exhaustion.
pub fn active(turns: &[Turn], scratch: &[Value], pending: bool, running: bool) -> Option<RetryNotice> {
    if pending { return notices(&[], scratch).last().cloned(); }
    if running { return None; }
    let last = turns.last()?;
    if last.status != "failed" { return None; }
    let request = last.requests.last()?;
    if request.status != "failed" || request.attempts.len() < 2 || request.attempts.last()?.status != "failed" { return None; }
    notices(std::slice::from_ref(last), &[]).last().cloned()
}

/// The strip above the timeline: the latest notice, its detail and Details.
pub fn view(s: &State, t: &Tokens) -> Option<El> {
    let id = s.model.selected()?;
    let v = s.model.view.as_ref().filter(|v| v.session_id == id)?;
    let latest = active(&v.turns, &v.retries, s.pending.contains_key(id), s.model.busy(id))?;
    let detail = latest.detail.clone().unwrap_or_default();
    let mut line = format!("{}", latest.text);
    if !detail.is_empty() { line.push_str(&format!(" · {detail}")); }
    let color = if latest.error { t.error } else { t.warning };
    Some(row().key("retry-notices").w_full().min_h(28.0).px(20.0).gap(8.0).center_y().hover_fill(t.hover)
        .role("button").label(format!("{line}, show retry history"))
        .child(text("▪").font(BASE).color(color))
        .child(text(line).font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text("Details").font(META).color(t.secondary))
        .on_press(|s: &mut State| s.retry_detail = Some(history_text(s))))
}

fn history_text(s: &State) -> String {
    let Some(v) = s.model.view.as_ref() else { return String::new() };
    notices(&v.turns, &v.retries).into_iter().map(|n| {
        match n.detail { Some(d) => format!("{} · {d}", n.text), None => n.text }
    }).collect::<Vec<_>>().join("\n\n")
}

/// "Provider retry history": every retry notice of the session.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(history) = &s.retry_detail else { return };
    let body = if history.trim().is_empty() {
        text("No provider retries in this session.").font(BASE).color(t.muted)
    } else {
        text(history.clone()).font(BASE).color(t.text).wrap().selectable(true)
    };
    Dialog::new("retry-history", "Provider retry history").open(true).width(520.0).fit()
        .on_close(|s: &mut State| s.retry_detail = None)
        .child(col().key("retry-history").w_full().gap(0.0).px(16.0).pb(4.0)
            .child(col().key("retry-history-text").w_full().max_h(360.0).scroll(rune::ScrollSpec::default()).child(body)))
        .build(k, layer);
}
