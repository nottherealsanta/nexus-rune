//! Core's disk-space state (`/api/info` `disk`, `disk.space`) and a turn's recorded checks
//! (`checks` in turn summaries, `session.checks`).

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit};
use serde_json::Value;

use crate::alerts::{Banner, Level};
use crate::app::State;
use crate::icons as ic;
use crate::phone_parts::glyph;
use crate::phone_style as style;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checks {
    pub status: String,
    pub list: Vec<Check>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub name: String,
    pub also: Vec<String>,
    pub command: String,
    pub directory: String,
    pub result: String,
    pub reason: String,
    pub commit: String,
    pub dirty: bool,
    pub finished: Option<f64>,
    pub stale: bool,
}

/// `None` for an older Core, which sends no `checks`.
pub fn checks_of(v: &Value) -> Option<Checks> {
    let st = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let status = v.get("status")?.as_str()?.to_owned();
    let list = v["checks"].as_array().into_iter().flatten().map(|c| Check {
        name: st(c, "name"),
        also: c["also"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
        command: st(c, "command"),
        directory: st(c, "directory"),
        result: st(c, "result"),
        reason: st(c, "reason"),
        commit: st(c, "commit"),
        dirty: c["dirty"].as_bool().unwrap_or(false),
        finished: c["finished"].as_f64(),
        stale: c["stale"].as_bool().unwrap_or(false),
    }).collect();
    Some(Checks { status, list })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark { Failed, Plain, Muted }

fn rank(result: &str) -> u8 {
    match result { "failed" => 0, "running" => 1, "passed" => 3, _ => 2 }
}

/// The footer item's forms, longest first; a narrow footer takes the first that fits. Each form is a
/// list of `·`-separated parts. Empty when there is nothing to say.
pub fn footer_forms(c: &Checks) -> Vec<Vec<(String, Mark)>> {
    if c.list.is_empty() {
        return if c.status == "none" { vec![vec![("no checks ran".into(), Mark::Muted)]] } else { Vec::new() };
    }
    let mut list: Vec<&Check> = c.list.iter().collect();
    list.sort_by_key(|x| rank(&x.result));
    let part = |x: &Check| {
        // A result this client does not know is never shown as passed.
        let (word, mark) = match x.result.as_str() {
            "failed" => ("failed", Mark::Failed),
            "passed" => ("passed", Mark::Plain),
            "running" => ("running", Mark::Muted),
            _ => ("unclear", Mark::Muted),
        };
        (format!("{} {word}", x.name), mark)
    };
    // Every form keeps the stale mark: a pass for older code never reads as a current one.
    let stale = list.iter().any(|x| x.stale);
    let form = |shown: usize, since: &str| {
        let mut parts: Vec<(String, Mark)> = list.iter().take(shown).map(|x| part(x)).collect();
        if list.len() > shown { parts.push((format!("+{}", list.len() - shown), Mark::Muted)); }
        if stale { parts.push((since.into(), Mark::Muted)); }
        parts
    };
    let failed = list.iter().filter(|x| x.result == "failed").count();
    let mut short = vec![if failed > 0 { (format!("{failed} failed"), Mark::Failed) }
        else { (format!("{} check{}", list.len(), if list.len() == 1 { "" } else { "s" }), Mark::Muted) }];
    if stale { short.push(("changed since".into(), Mark::Muted)); }
    let mut forms = vec![form(2, "code changed since"), form(1, "code changed since"), form(1, "changed since"), short];
    forms.dedup();
    forms
}

/// The lines the turn-details popover adds for the checks.
pub fn detail_lines(c: &Checks, time_format: &str) -> Vec<String> {
    let mut out = Vec::new();
    for x in &c.list {
        let result = if x.reason.is_empty() { x.result.clone() } else { format!("{}: {}", x.result, x.reason) };
        out.push(format!("{} · {result}{}", x.name, if x.stale { " · code changed since" } else { "" }));
        if !x.also.is_empty() { out.push(format!("also {}", x.also.join(", "))); }
        out.push(format!("$ {}", x.command));
        out.push(format!("in {}", x.directory));
        let mut meta = Vec::new();
        if !x.commit.is_empty() {
            let short: String = x.commit.chars().take(8).collect();
            meta.push(format!("commit {short}{}", if x.dirty { " with uncommitted changes" } else { "" }));
        }
        match x.finished {
            Some(f) => meta.push(crate::fmt::clock_with(f, time_format)),
            None => meta.push("not finished".into()),
        }
        out.push(meta.join(" · "));
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub state: String,
    pub free: u64,
}

/// The "Show large build folders" dialog: `None` while Core is scanning.
pub type Folders = Option<Result<Vec<(String, u64)>, String>>;

/// Sizes as Core words them.
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    let k = 1024.0f64;
    if n >= k.powi(4) { format!("{:.1} TB", n / k.powi(4)) }
    else if n >= k.powi(3) { format!("{:.1} GB", n / k.powi(3)) }
    else if n >= k * k { format!("{:.0} MB", n / (k * k)) }
    else if n >= k { format!("{:.0} KB", n / k) }
    else { format!("{n:.0} B") }
}

/// Take Core's disk state from `/api/info` `disk` or a `disk.space` event. A changed state brings a
/// dismissed warning back.
pub fn set_disk(s: &mut State, v: &Value) {
    let Some(state) = v.get("state").and_then(Value::as_str) else { return };
    let free = v.get("free_bytes").and_then(Value::as_u64).unwrap_or(0);
    if s.alerts.disk.as_ref().map_or("ok", |d| d.state.as_str()) != state {
        s.alerts.dismissed.remove("disk-warning");
    }
    s.alerts.disk = (state != "ok").then(|| Disk { state: state.to_owned(), free });
}

pub fn disk_banner(s: &State) -> Option<Banner> {
    let d = s.alerts.disk.as_ref()?;
    let critical = d.state == "critical";
    let text = if critical { format!("Disk almost full: {} free. New turns are paused.", bytes(d.free)) }
        else { format!("Low disk space: {} free", bytes(d.free)) };
    Some(Banner {
        key: if critical { "disk-critical" } else { "disk-warning" }.into(),
        level: if critical { Level::Error } else { Level::Warning },
        loading: false, text, sub: String::new(), actions: Vec::new(), dismissible: !critical,
    })
}

/// The phone's line: the desktop banner's words, wrapped, with no folder list.
pub fn phone_disk_line(s: &State, t: &Tokens) -> Option<El> {
    let b = disk_banner(s).filter(|b| !s.alerts.dismissed.contains(&b.key))?;
    // The same line as a send failure (`phone_ui::failure_line`), with Hide at its end.
    let ink = b.level.color(t);
    let font = style::meta(500.0);
    let icon = if b.level == Level::Error { &ic::X } else { &ic::WARNING };
    let mut line = row().key("disk-line").w_full().min_h(style::TARGET).pl(style::EDGE)
        .pr(if b.dismissible { 0.0 } else { style::RIGHT }).center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border).role("alert").label(b.text.clone())
        .child(col().py(12.0).grow(1.0).shrink().min_w(0.0)
            .child(text(b.text.clone()).font(font).color(ink).wrap()))
        .child(el().absolute(style::LEAD - 9.0, 12.0 + (font.line_height - 18.0) / 2.0).child(glyph(icon, 18.0, ink)));
    if b.dismissible {
        let key = b.key.clone();
        line = line.child(el().key("disk-hide").size(44.0, 44.0).center().role("button").label("Hide")
            .child(glyph(&ic::X, 18.0, t.muted))
            .on_press(move |s: &mut State| { s.alerts.dismissed.insert(key.clone()); }));
    }
    Some(line)
}

/// Ask Core once for the largest build folders (it walks every file) and show them.
pub fn show_folders(s: &mut State) {
    if matches!(s.alerts.folders, Some(None)) { return; }
    s.alerts.folders = Some(None);
    crate::net::send(&s.handle, "GET", "/api/info?disk_folders=1", None, |s: &mut State, r, _: &mut Tx| {
        if s.alerts.folders.is_none() { return; }
        s.alerts.folders = Some(Some(r.map(|info| folders_of(&info))));
        s.model.bump();
    });
}

pub fn folders_of(info: &Value) -> Vec<(String, u64)> {
    info.pointer("/disk/build_folders").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|f| Some((f["path"].as_str()?.to_owned(), f["bytes"].as_u64().unwrap_or(0))))
        .collect()
}

pub fn folders_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(folders) = &s.alerts.folders else { return };
    let note = |msg: String| col().w_full().px(16.0).pb(12.0).child(text(msg).font(BASE).color(t.secondary).wrap());
    let body = match folders {
        None => note("Measuring build folders…".into()),
        Some(Err(e)) => note(format!("Could not read the folders: {e}")),
        Some(Ok(list)) if list.is_empty() => note("Core found no build folders.".into()),
        Some(Ok(list)) => {
            let mut rows = col().w_full().px(16.0).pb(12.0).gap(6.0);
            for (i, (path, size)) in list.iter().enumerate() {
                let key = format!("folder-copy:{i}");
                let label = if s.copy_feedback.contains_key(&key) { "Copied" } else { "Copy path" };
                let (feedback, copy) = (key.clone(), path.clone());
                rows = rows.child(row().w_full().gap(12.0).center_y()
                    .child(text(path.clone()).font(BASE).color(t.text).wrap_anywhere().selectable(true).grow(1.0).shrink().min_w(0.0))
                    .child(text(bytes(*size)).font(META).color(t.secondary))
                    .child(el().key(key).h(26.0).px(8.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Copy path")
                        .child(text(label).font(BASE_MED).color(t.secondary))
                        .on_press(move |s: &mut State, tx: &mut Tx| crate::ui::copy_with_feedback(s, tx, feedback.clone(), copy.clone()))));
            }
            rows
        }
    };
    Dialog::new("build-folders", "Large build folders").open(true).width(620.0).fit()
        .on_close(|s: &mut State| s.alerts.folders = None)
        .child(body)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checks(status: &str, items: &[(&str, &str, bool)]) -> Checks {
        let list: Vec<Value> = items.iter().map(|(name, result, stale)| json!({
            "name": name, "result": result, "stale": stale, "command": name, "directory": "/r",
            "commit": "9f2c000011112222", "dirty": true, "finished": null, "reason": null,
        })).collect();
        checks_of(&json!({"status": status, "checks": list})).unwrap()
    }

    fn line(c: &Checks) -> String {
        footer_forms(c).first().map(|f| f.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(" · ")).unwrap_or_default()
    }

    #[test]
    fn footer_words_each_state_and_never_invents_a_pass() {
        assert_eq!(line(&checks("ran", &[("cargo test", "passed", false), ("ruff", "failed", false)])), "ruff failed · cargo test passed");
        assert_eq!(line(&checks("ran", &[("a", "passed", false), ("b", "failed", false), ("c", "unclear", false)])), "b failed · c unclear · +1");
        assert_eq!(line(&checks("running", &[("pytest", "running", false)])), "pytest running");
        assert_eq!(line(&checks("ran", &[("pytest", "surprising", false)])), "pytest unclear");
        assert_eq!(line(&checks("ran", &[("pytest", "passed", true)])), "pytest passed · code changed since");
        for form in footer_forms(&checks("ran", &[("pytest", "passed", true), ("ruff", "passed", false)])) {
            assert!(form.last().is_some_and(|p| p.0.ends_with("changed since")), "{form:?}");
        }
        assert_eq!(line(&checks("none", &[])), "no checks ran");
        assert_eq!(line(&checks("not_needed", &[])), "");
        assert_eq!(line(&checks("unknown", &[])), "");
        assert!(checks_of(&Value::Null).is_none(), "an older Core");
        assert_eq!(footer_forms(&checks("ran", &[("x", "unclear", false)]))[0][0].1, Mark::Muted);
    }

    #[test]
    fn details_name_command_folder_commit_and_result() {
        let lines = detail_lines(&checks("ran", &[("ruff", "failed", true)]), "24h");
        assert_eq!(lines, ["ruff · failed · code changed since", "$ ruff", "in /r", "commit 9f2c0000 with uncommitted changes · not finished"]);
    }

    #[test]
    fn disk_banner_follows_the_state_and_only_a_warning_is_dismissible() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let gb = |x: f64| (x * 1024.0 * 1024.0 * 1024.0) as u64;
        let shown = |s: &State| crate::alerts::banners(s).iter().any(|b| b.key.starts_with("disk"));
        set_disk(&mut s, &json!({"state": "warning", "free_bytes": gb(8.2)}));
        let b = disk_banner(&s).unwrap();
        assert_eq!((b.text.as_str(), b.dismissible), ("Low disk space: 8.2 GB free", true));
        s.alerts.dismissed.insert(b.key.clone());
        set_disk(&mut s, &json!({"state": "warning", "free_bytes": gb(8.0)}));
        assert!(!shown(&s), "stays hidden in one state");
        set_disk(&mut s, &json!({"state": "critical", "free_bytes": gb(1.4)}));
        let b = disk_banner(&s).unwrap();
        assert_eq!((b.text.as_str(), b.dismissible), ("Disk almost full: 1.4 GB free. New turns are paused.", false));
        set_disk(&mut s, &json!({"state": "warning", "free_bytes": gb(8.0)}));
        assert!(shown(&s), "a new state shows again");
        set_disk(&mut s, &json!({"state": "ok", "free_bytes": gb(50.0)}));
        assert!(disk_banner(&s).is_none());
        let info = json!({"disk": {"build_folders": [{"path": "/c/build/a", "bytes": gb(3.0)}]}});
        assert_eq!(folders_of(&info), vec![("/c/build/a".to_owned(), gb(3.0))]);
    }
}
