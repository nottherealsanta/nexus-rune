//! Core's disk-space state (`/api/info` `disk`, `disk.space`) and whether the code changed after a turn's checks.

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

/// The turn-details line for [`code_changed`]. The checks themselves are not shown.
pub const CODE_CHANGED: &str = "Code changed since checks ran";

/// Whether the code changed after a turn's recorded checks (`checks` in turn summaries,
/// `session.checks`); `None` without a record.
pub fn code_changed(v: &Value) -> Option<bool> {
    v.get("status")?;
    Some(v["checks"].as_array()?.iter().any(|c| c["stale"].as_bool() == Some(true)))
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
    let mut line = row().key("disk-line").w_full().min_h(style::TARGET).pl(style::TEXT)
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
