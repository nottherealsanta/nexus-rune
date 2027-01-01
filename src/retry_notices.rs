//! Provider retry notices (`nexus-nsh/src/ui/retry-notices.tsx`): the latest retry, exhaustion or
//! provider rate hold above the timeline with Details, and the "Provider retry history" dialog.
//! Saved turn attempts and live `retry_*` events feed the same list.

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

fn discarded(e: &Value) -> bool {
    e.get("type").and_then(Value::as_str) == Some("retry_scheduled")
        && e.pointer("/data/discarded").and_then(Value::as_bool) == Some(true)
}

/// While a retry runs, the discarded-response notice still shows: the latest retry event is a
/// discarded `retry_scheduled`, or the `retry_started` directly after one.
pub fn running_discard(scratch: &[Value]) -> Option<RetryNotice> {
    let retry: Vec<&Value> = scratch.iter()
        .filter(|e| e.get("type").and_then(Value::as_str).is_some_and(|t| t.starts_with("retry_"))).collect();
    let last = *retry.last()?;
    let scheduled = if discarded(last) {
        last
    } else if last.get("type").and_then(Value::as_str) == Some("retry_started") {
        let prev = retry.len().checked_sub(2).and_then(|i| retry.get(i))?;
        if discarded(prev) { prev } else { return None }
    } else {
        return None;
    };
    notices(&[], std::slice::from_ref(scheduled)).pop()
}

fn next_day((y, m, d): (i32, u32, u32)) -> (i32, u32, u32) {
    if m == 12 && d == 31 { return (y + 1, 1, 1); }
    let (ny, nm) = if m == 12 { (y, 1) } else { (y, m + 1) };
    let leap = (ny % 4 == 0 && ny % 100 != 0) || ny % 400 == 0;
    let days = match nm { 2 => if leap { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 };
    if d < days { (y, m, d + 1) } else { (ny, nm, 1) }
}

/// The rate-hold notice: when the session continues, or shortly when the reset has passed.
pub fn hold_notice(h: &crate::model::RateHold, now: f64, time_format: &str) -> RetryNotice {
    let text = match h.until {
        Some(until) if until < now - 5.0 => "Rate limit reached. Continuing shortly.".to_owned(),
        Some(until) => {
            let time = crate::fmt::clock_with(until, time_format);
            let today = crate::fmt::local_ymd(now);
            let day = crate::fmt::local_ymd(until);
            let when = if day == today { format!("at {time}") }
                else if day == today.map(next_day) { format!("tomorrow at {time}") }
                else if let Some((y, m, d)) = day { format!("on {y}-{m:02}-{d:02} at {time}") }
                else { format!("at {time}") };
            format!("Rate limit reached. This session continues by itself {when}. Sub agent reports are kept.")
        }
        None => "Rate limit reached. Sub agent reports are kept. Send a message to continue.".to_owned(),
    };
    RetryNotice { key: "rate-hold".into(), time: now, text, detail: None, error: false }
}

/// The notice the strip shows: a pending start's last live event, a running discarded retry, or a
/// failed turn's exhaustion.
pub fn active(turns: &[Turn], scratch: &[Value], pending: bool, running: bool) -> Option<RetryNotice> {
    if pending { return notices(&[], scratch).last().cloned(); }
    if running { return running_discard(scratch); }
    let last = turns.last()?;
    if last.status != "failed" { return None; }
    let request = last.requests.last()?;
    if request.status != "failed" || request.attempts.len() < 2 || request.attempts.last()?.status != "failed" { return None; }
    notices(std::slice::from_ref(last), &[]).last().cloned()
}

/// The notice the strip shows for an open session: a rate hold first, then the retry notices.
pub fn session_notice(m: &crate::model::Model, id: &str, pending: bool, now: f64, time_format: &str) -> Option<RetryNotice> {
    let v = m.view.as_ref().filter(|v| v.session_id == id)?;
    let running = m.busy(id);
    let hold = if running { None } else {
        m.sessions.get(id).and_then(|x| x.rate_hold.as_ref()).map(|h| hold_notice(h, now, time_format))
    };
    hold.or_else(|| active(&v.turns, &v.retries, pending, running))
}

/// The strip above the timeline: the latest notice, its detail and Details.
pub fn view(s: &State, t: &Tokens) -> Option<El> {
    let id = s.model.selected()?;
    let latest = session_notice(&s.model, id, s.pending.contains_key(id), s.now, s.time_format())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(status: &str) -> Value {
        json!({"watermark":{"generation":"g","head":1},
            "projects":[{"id":"p","name":"p","path":"/tmp/p","position":0,"status":"current","created":1.0}],
            "sessions":[{"id":"s1","project_id":"p","title":"t","status":status,"revision":1,"created":1.0,"updated":1.0}],
            "running":[],"approvals":[],"questions":[]})
    }

    fn event(id: i64, ty: &str, data: Value) -> Value {
        json!({"id":id,"type":ty,"session_id":"s1","data":data})
    }

    fn running_discard_notice() -> Option<RetryNotice> {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("busy"));
        m.select(Some("s1".into()));
        m.apply(&event(2, "session.status", json!({"status":"busy"})));
        m.apply(&event(3, "text_delta", json!({"text":"partial"})));
        m.apply(&event(4, "retry_scheduled", json!({"attempt":2,"max_attempts":3,"delay":4.0,"phase":"retry_response","discarded":true,"reason":"connection closed"})));
        session_notice(&m, "s1", false, 1000.0, "24h")
    }

    #[test]
    fn b1_running_turn_shows_the_discarded_notice() {
        let notice = running_discard_notice().expect("notice while running");
        assert_eq!(notice.text, "The response broke off. It was discarded and the request is being sent again. · provider retry 2/3 in 4.0s");
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("busy"));
        m.select(Some("s1".into()));
        m.apply(&event(2, "session.status", json!({"status":"busy"})));
        m.apply(&event(3, "retry_scheduled", json!({"attempt":2,"max_attempts":3,"delay":4.0,"phase":"retry_response","discarded":true})));
        m.apply(&event(4, "retry_started", json!({"attempt":2})));
        assert!(session_notice(&m, "s1", false, 1000.0, "24h").is_some_and(|n| n.text.contains("was discarded")));
    }

    #[test]
    fn b2_first_new_delta_hides_the_discarded_notice() {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("busy"));
        m.select(Some("s1".into()));
        m.apply(&event(2, "session.status", json!({"status":"busy"})));
        m.apply(&event(3, "retry_scheduled", json!({"attempt":2,"max_attempts":3,"delay":4.0,"phase":"retry_response","discarded":true})));
        m.apply(&event(4, "retry_started", json!({"attempt":2})));
        m.apply(&event(5, "text_delta", json!({"text":"new answer"})));
        assert!(session_notice(&m, "s1", false, 1000.0, "24h").is_none());
    }

    #[test]
    fn b3_ordinary_retry_while_running_is_unchanged() {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("busy"));
        m.select(Some("s1".into()));
        m.apply(&event(2, "session.status", json!({"status":"busy"})));
        m.apply(&event(3, "retry_scheduled", json!({"attempt":2,"max_attempts":3,"delay":4.0,"phase":"retry_request","reason":"overloaded"})));
        assert!(session_notice(&m, "s1", false, 1000.0, "24h").is_none());
        m.apply(&event(4, "retry_started", json!({"attempt":2})));
        assert!(session_notice(&m, "s1", false, 1000.0, "24h").is_none());
    }

    fn find_now(f: impl Fn(f64) -> bool) -> f64 {
        (0..2000).map(|i| 1_700_000_000.0 + i as f64 * 3600.0).find(|t| f(*t)).expect("a matching local time")
    }

    fn hold(until: Option<f64>) -> crate::model::RateHold {
        crate::model::RateHold { until, model: "provider/model".into(), reason: "rate_limit".into() }
    }

    #[test]
    fn a1_rate_hold_texts() {
        let now = find_now(|t| crate::fmt::local_ymd(t) == crate::fmt::local_ymd(t + 600.0));
        let at = crate::fmt::clock_with(now + 600.0, "24h");
        assert_eq!(hold_notice(&hold(Some(now + 600.0)), now, "24h").text,
            format!("Rate limit reached. This session continues by itself at {at}. Sub agent reports are kept."));

        let now = find_now(|t| crate::fmt::local_ymd(t + 86400.0).is_some()
            && crate::fmt::local_ymd(t + 86400.0) == crate::fmt::local_ymd(t).map(next_day));
        let at = crate::fmt::clock_with(now + 86400.0, "24h");
        assert_eq!(hold_notice(&hold(Some(now + 86400.0)), now, "24h").text,
            format!("Rate limit reached. This session continues by itself tomorrow at {at}. Sub agent reports are kept."));

        assert_eq!(hold_notice(&hold(Some(now - 10.0)), now, "24h").text, "Rate limit reached. Continuing shortly.");
        assert_eq!(hold_notice(&hold(None), now, "24h").text,
            "Rate limit reached. Sub agent reports are kept. Send a message to continue.");
    }

    #[test]
    fn a2_hold_comes_from_the_session_json_after_a_reload() {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("idle"));
        m.select(Some("s1".into()));
        m.apply_history("s1", &json!({"session":{"id":"s1","project_id":"p","title":"t","status":"idle","revision":1,"created":1.0,"updated":1.0,
            "rate_hold":{"until":2_000_000_000.0,"model":"provider/model","reason":"rate_limit"}},
            "messages":[],"messages_more":false,"turns":[],"starting":null}));
        let notice = session_notice(&m, "s1", false, 1_900_000_000.0, "24h").expect("held after reload");
        assert!(notice.text.starts_with("Rate limit reached. This session continues by itself at "), "{:?}", notice.text);
    }

    #[test]
    fn a3_held_false_and_absent_key_clear_the_hold() {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&snapshot("idle"));
        m.select(Some("s1".into()));
        m.apply(&event(2, "session.rate_hold", json!({"held":true,"until":2_000_000_000.0,"model":"provider/model","reason":"rate_limit"})));
        assert!(m.sessions["s1"].rate_hold.is_some());
        m.apply(&event(3, "session.rate_hold", json!({"held":false,"until":null,"model":"provider/model","reason":"rate_limit"})));
        assert!(m.sessions["s1"].rate_hold.is_none());
        assert!(session_notice(&m, "s1", false, 1_900_000_000.0, "24h").is_none());
        m.apply(&event(4, "session.rate_hold", json!({"held":true,"until":2_000_000_000.0,"model":"provider/model","reason":"rate_limit"})));
        m.apply_history("s1", &json!({"session":{"id":"s1","project_id":"p","title":"t","status":"idle","revision":2,"created":1.0,"updated":2.0},
            "messages":[],"messages_more":false,"turns":[],"starting":null}));
        assert!(m.sessions["s1"].rate_hold.is_none());
    }

    #[test]
    fn a4_another_sessions_hold_does_not_show_here() {
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&json!({"watermark":{"generation":"g","head":1},
            "projects":[{"id":"p","name":"p","path":"/tmp/p","position":0,"status":"current","created":1.0}],
            "sessions":[
                {"id":"s1","project_id":"p","title":"t","status":"idle","revision":1,"created":1.0,"updated":1.0},
                {"id":"s2","project_id":"p","title":"u","status":"idle","revision":1,"created":1.0,"updated":1.0,
                 "rate_hold":{"until":2_000_000_000.0,"model":"provider/model","reason":"rate_limit"}}
            ],"running":[],"approvals":[],"questions":[]}));
        m.select(Some("s1".into()));
        m.apply_history("s1", &json!({"session":{"id":"s1","project_id":"p","title":"t","status":"idle","revision":1,"created":1.0,"updated":1.0},
            "messages":[],"messages_more":false,"turns":[],"starting":null}));
        assert!(m.sessions["s2"].rate_hold.is_some());
        assert!(session_notice(&m, "s1", false, 1_900_000_000.0, "24h").is_none());
    }
}
