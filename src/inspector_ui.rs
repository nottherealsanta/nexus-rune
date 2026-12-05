//! The session inspector's UI (docs/inspector.md, NSH's `inspector.tsx`): the six views, live state,
//! filters, the session-tree selector, the Timing ruler, the cache panel and rows, and page controls.
//! Reading and request state live in `inspector.rs`; this module only draws it.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::inspector::{self, Inspector, VIEWS};
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

fn cmd(label: impl Into<String>, key: impl Into<String>, active: bool, cmd: &'static str, t: &Tokens) -> El {
    let label = label.into();
    el().key(key).h(24.0).px(8.0).center().radius(3.0).role("button").label(label.clone())
        .fill(if active { t.row_selected } else { t.raised }).hover_fill(t.hover)
        .child(text(label).font(META).color(if active { t.text } else { t.secondary }))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| { crate::inspector::command(s, cmd, tx); })
}

fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let id = match &ev.key {
        Key::Escape => { crate::inspector::close(s); return true; }
        Key::Enter => "inspector.expand",
        Key::Text(c) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => match c.as_str() {
            "1" => "inspector.view_timing", "2" => "inspector.view_conversation", "3" => "inspector.view_steps",
            "4" => "inspector.view_requests", "5" => "inspector.view_raw", "6" => "inspector.view_questions",
            "r" => "inspector.refresh", "w" => "inspector.live_toggle", "[" => "inspector.session_prev",
            "]" => "inspector.session_next", "/" => "inspector.search", "f" => "inspector.filter_kind",
            "s" => "inspector.filter_status", "t" => "inspector.filter_type", "x" => "inspector.filter_clear",
            "j" => "inspector.select_next", "k" => "inspector.select_prev", "e" => "inspector.load_full",
            "n" => "inspector.older", "p" => "inspector.newer", "c" => "inspector.copy",
            "i" => "inspector.cache_info", "=" | "+" => "inspector.zoom_in", "-" => "inspector.zoom_out",
            "h" => "inspector.pan_left", "l" => "inspector.pan_right", "z" => "inspector.fit",
            _ => return false,
        },
        _ => return false,
    };
    crate::inspector::command(s, id, tx);
    true
}

fn session_label(i: &Inspector, id: &str) -> String {
    i.data()["tree"].as_array().and_then(|t| t.iter().find(|n| n["id"].as_str() == Some(id)))
        .and_then(|n| n["title"].as_str()).unwrap_or(id).to_owned()
}

fn lane_color(lane: &Value, t: &Tokens) -> rune::Color {
    let status = lane["status"].as_str().unwrap_or("");
    if lane["end_unknown"] == true { t.faint }
    else if status.contains("fail") || status.contains("error") || status == "interrupted" { t.error }
    else if lane["running"] == true { t.warning }
    else if lane["kind"] == "model" { t.info }
    else if lane["kind"] == "tool" { t.success }
    else { t.muted }
}

fn duration(lane: &Value) -> String {
    if lane["end_unknown"] == true { return "end unknown".into(); }
    let start = lane["start"].as_f64().unwrap_or(0.0);
    let end = lane["end"].as_f64().unwrap_or(start);
    format!("{:.2}s{}", end - start, if lane["running"] == true { " live" } else { "" })
}

fn detail(s: &State, item: &Value, t: &Tokens) -> El {
    let id = match &item["id"] { Value::String(x) => x.clone(), other => other.to_string() };
    let page = s.inspector.as_ref().map(Inspector::page).unwrap_or_default();
    let full = page.full.get(&id);
    let body = full.map(String::as_str).or(item["detail"].as_str()).unwrap_or("");
    let mut c = col().key(format!("detail-{id}")).w_full().pl(24.0).gap(2.0);
    if let Some(links) = item["links"].as_object() {
        let links: Vec<String> = links.iter().filter_map(|(k, v)| v.as_str().map(|v| format!("{k} {v}"))).collect();
        if !links.is_empty() { c = c.child(text(format!("Links · {}", links.join(" · "))).font(META).color(t.muted).wrap()); }
    }
    let lines: Vec<&str> = body.lines().collect();
    let shown = lines.iter().take(120).cloned().collect::<Vec<_>>().join("\n");
    c = c.child(text(shown).font(MONO).color(t.text).wrap().selectable(true));
    if lines.len() > 120 { c = c.child(text(format!("… {} more lines (c copies all)", lines.len() - 120)).font(META).color(t.muted)); }
    if full.is_some() {
        c = c.child(text(format!("Full record loaded · {} bytes", item["detail_bytes"].as_u64().unwrap_or(body.len() as u64))).font(META).color(t.muted));
    } else if item["detail_truncated"] == true {
        if s.inspector.as_ref().is_some_and(|i| i.loading_full.as_deref() == Some(id.as_str())) {
            c = c.child(text("Loading full record…").font(META).color(t.muted));
        } else {
            c = c.child(text(format!("Clipped · showing the first part of {} · e loads the full record",
                crate::inspector::bytes_text(item["detail_bytes"].as_u64().unwrap_or(0)))).font(META).color(t.warning).wrap());
        }
    }
    c
}

fn tree_selector(i: &Inspector, t: &Tokens) -> Option<El> {
    let tree = i.data()["tree"].as_array()?;
    if tree.len() <= 1 { return None; }
    let at = tree.iter().position(|n| n["id"].as_str() == Some(i.target.as_str())).unwrap_or(0);
    let start = at.saturating_sub(2).min(tree.len().saturating_sub(6));
    let end = (start + 6).min(tree.len());
    let mut row = row().key("inspect-tree").w_full().gap(4.0).center_y().flex_wrap()
        .child(text(format!("Sessions ({}) [ ]", tree.len())).font(META).color(t.muted));
    if start > 0 { row = row.child(text(format!("… {start} before")).font(META).color(t.muted)); }
    for n in &tree[start..end] {
        let id = n["id"].as_str().unwrap_or_default();
        let target = id.to_owned();
        let label = format!("{}{} {}", if id == i.target { "›" } else { "" }, n["title"].as_str().unwrap_or(id), n["status"].as_str().unwrap_or(""));
        row = row.child(el().key(format!("inspect-session-{id}")).h(24.0).px(6.0).radius(3.0).hover_fill(t.hover)
            .role("button").label(label.clone())
            .child(text(label).font(BASE).color(if id == i.target { t.text } else { t.muted }))
            .on_press(move |s: &mut State| crate::inspector::set_target(s, target.clone())));
    }
    if end < tree.len() { row = row.child(text(format!("… {} after", tree.len() - end)).font(META).color(t.muted)); }
    Some(row)
}

fn rows(s: &State, i: &Inspector, t: &Tokens) -> El {
    let items = i.items();
    let index = i.index();
    let page = i.page();
    let range = crate::inspector::window(index, items.len());
    let mut list = col().w_full().gap(2.0);
    if range.start > 0 { list = list.child(text(format!("… {} rows above", range.start)).font(META).color(t.muted)); }
    let mut last_session = String::new();
    let axis = i.axis().unwrap_or((0.0, 1.0));
    let (start, span) = crate::inspector::time_window(axis.0, axis.1, page.zoom, page.pan);
    for at in range.clone() {
        let item = &items[at];
        let id = match &item["id"] { Value::String(x) => x.clone(), other => other.to_string() };
        let selected = page.selected.as_deref() == Some(id.as_str()) || (page.selected.is_none() && at == index);
        let open = page.expanded.contains(&id);
        if i.view == 0 {
            let sid = item["session_id"].as_str().unwrap_or("").to_owned();
            if sid != last_session {
                last_session = sid.clone();
                let count = items.iter().filter(|l| l["session_id"].as_str() == Some(sid.as_str())).count();
                list = list.child(text(format!("{} · {} operation{}", item["session"].as_str().unwrap_or(&sid), count, if count == 1 { "" } else { "s" }))
                    .font(META).color(t.secondary).pt(6.0).key(format!("inspect-group-{sid}")));
            }
        }
        let mut r = row().key(if i.view == 0 { format!("lane-{id}") } else { format!("row-{id}") })
            .w_full().min_h(28.0).px(6.0).gap(6.0).center_y().radius(3.0).role("button")
            .child(text(format!("{} {}", if open { "▾" } else { "▸" }, if i.view == 0 { item["kind"].as_str().unwrap_or("") } else { item["summary"].as_str().unwrap_or("") }))
                .font(BASE).color(t.text).truncate().shrink());
        if i.view == 0 {
            r = r.child(col().w(170.0).gap(0.0)
                .child(text(format!("{} {}", item["kind"].as_str().unwrap_or(""), item["label"].as_str().unwrap_or(""))).font(META).color(t.secondary).truncate())
                .child(text(duration(item)).font(META).color(t.muted)));
            let a = item["start"].as_f64().unwrap_or(start);
            let b = item["end"].as_f64().unwrap_or(a);
            let left = ((a - start) / span).clamp(0.0, 1.0);
            let width = if item["end_unknown"] == true { 0.006 } else { (((b - start) / span).clamp(0.0, 1.0) - left).max(0.006) };
            let visible = b >= start && a <= start + span;
            let mut track = row().grow(1.0).min_w(0.0).h(18.0).fill(t.panel);
            if visible {
                track = track.child(el().w_frac(left as f32))
                    .child(el().w_frac(width as f32).h(6.0).radius(2.0).fill(lane_color(item, t)))
                    .child(el().grow(1.0));
            }
            r = r.child(track);
        } else {
            r = r.child(el().grow(1.0));
        }
        let pick_id = id.clone();
        r = r.on_press(move |s: &mut State| crate::inspector::pick(s, &pick_id));
        list = list.child(if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) });
        if open { list = list.child(detail(s, item, t)); }
    }
    if range.end < items.len() { list = list.child(text(format!("… {} rows below", items.len() - range.end)).font(META).color(t.muted)); }
    if items.is_empty() {
        let f = &page.filters;
        let empty = if f.any() { if i.view == 0 { "No timings match the filters." } else { "No records match the filters." } }
            else if i.view == 0 { "No retained execution timings." } else { i.data()["text"].as_str().unwrap_or("") };
        list = list.child(text(empty.to_owned()).font(BASE).color(t.muted).wrap());
    }
    list
}

/// The inspector modal, while open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(i) = s.inspector.as_ref() else { return };
    let data = i.data().clone();
    let page = i.page();
    let status = i.status_line(crate::fmt::now());
    let status_color = if status.starts_with('○') { t.error } else if status.starts_with('‖') { t.warning } else { t.success };

    let mut head = col().w_full().gap(2.0);
    let session_line = if i.target == i.session { i.session.clone() }
        else { format!("{} → inspecting {} ({})", i.session, session_label(i, &i.target), i.target) };
    head = head.child(text(session_line).font(META).color(t.secondary).key("inspect-session"));
    let mut views = row().gap(4.0).flex_wrap().key("inspect-views");
    for (n, v) in VIEWS.iter().enumerate() {
        let id = ["inspector.view_timing", "inspector.view_conversation", "inspector.view_steps", "inspector.view_requests", "inspector.view_raw", "inspector.view_questions"][n];
        views = views.child(cmd(format!("{} {v}", n + 1), format!("inspect-{}", v.to_lowercase()), i.view == n, id, t));
    }
    head = head.child(views).child(text(status).font(BASE).color(status_color).key("inspect-status"));
    let f = &page.filters;
    let mut filters = format!("Filters · search {}", if f.q.is_empty() { "none".into() } else { format!("\"{}\"", f.q) });
    if !crate::inspector::kind_options(i.view).is_empty() { filters.push_str(&format!(" · kind {}", if f.kind.is_empty() { "any" } else { &f.kind })); }
    if !crate::inspector::status_options(i.view).is_empty() { filters.push_str(&format!(" · status {}", if f.status.is_empty() { "any" } else { &f.status })); }
    if crate::inspector::supports_type(i.view) { filters.push_str(&format!(" · type {}", if f.types.is_empty() { "any" } else { &f.types })); }
    head = head.child(text(filters).font(META).color(t.muted).key("inspect-filters"));

    let mut inputs = row().w_full().gap(6.0).center_y();
    let search = TextInput::new(&s.inspector_q).plain().placeholder("search").label("Search").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.inspector_q)
        .on_submit(|s: &mut State, tx: &mut Tx| { let q = s.inspector_q.text.trim().to_owned(); crate::inspector::apply_filter(s, "q", &q); tx.focus("inspector", false); })
        .build(k).key("inspect-q").grow(1.0).min_w(0.0);
    inputs = inputs.child(col().w(180.0).border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(search));
    if !crate::inspector::kind_options(i.view).is_empty() {
        inputs = inputs.child(cmd(format!("Kind: {}", if f.kind.is_empty() { "any" } else { &f.kind }), "inspect-kind", false, "inspector.filter_kind", t));
    }
    if !crate::inspector::status_options(i.view).is_empty() {
        inputs = inputs.child(cmd(format!("Status: {}", if f.status.is_empty() { "any" } else { &f.status }), "inspect-status-filter", false, "inspector.filter_status", t));
    }
    if crate::inspector::supports_type(i.view) {
        let types = TextInput::new(&s.inspector_types).plain().placeholder("event types").label("Event types").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.inspector_types)
            .on_submit(|s: &mut State, tx: &mut Tx| { let v = s.inspector_types.text.trim().to_owned(); crate::inspector::apply_filter(s, "types", &v); tx.focus("inspector", false); })
            .build(k).key("inspect-types").grow(1.0).min_w(0.0);
        inputs = inputs.child(col().w(150.0).border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(types));
    }
    inputs = inputs.child(cmd("Clear filters", "inspect-clear", false, "inspector.filter_clear", t));
    head = head.child(inputs);
    if let Some(tree) = tree_selector(i, t) { head = head.child(tree); }

    let items = i.items();
    if i.view == 0 && !items.is_empty() {
        let (origin, total) = i.axis().unwrap_or((0.0, 1.0));
        let (start, span) = crate::inspector::time_window(origin, total, page.zoom, page.pan);
        let controls = row().w_full().gap(4.0).center_y().flex_wrap()
            .child(cmd("Zoom in", "inspect-zoom-in", false, "inspector.zoom_in", t))
            .child(cmd("Zoom out", "inspect-zoom-out", false, "inspector.zoom_out", t))
            .child(cmd("Earlier", "inspect-earlier", false, "inspector.pan_left", t))
            .child(cmd("Later", "inspect-later", false, "inspector.pan_right", t))
            .child(cmd("Fit", "inspect-fit", false, "inspector.fit", t))
            .child(text(format!("{}× · view +{:.2}s to +{:.2}s of {:.2}s", page.zoom, start - origin, start + span - origin, total))
                .font(META).color(t.muted).key("inspect-axis"));
        head = head.child(controls);
        let ticks = [0.0, 0.25, 0.5, 0.75, 1.0].map(|f| format!("+{:.2}s", start + span * f - origin));
        head = head.child(row().key("inspect-ruler").w_full().justify_between()
            .child(text(ticks[0].clone()).font(META).color(t.muted))
            .child(text(ticks[1].clone()).font(META).color(t.faint))
            .child(text(ticks[2].clone()).font(META).color(t.muted))
            .child(text(ticks[3].clone()).font(META).color(t.faint))
            .child(text(ticks[4].clone()).font(META).color(t.muted)));
        let ttfb = items.iter().any(|l| l["ttfb"].is_number());
        head = head.child(text(format!("model · tool · turn / attempt · live · failed · ? end unknown{}", if ttfb { " · | first byte" } else { "" }))
            .font(META).color(t.muted));
    }

    let mut body = col().w_full().gap(1.0);
    let mut cache = Vec::new();
    i.cache_lines(&mut cache);
    for line in cache { body = body.child(text(line).font(MONO).color(t.secondary)); }
    if let Some(omitted) = data["omitted"].as_array() {
        for o in omitted {
            let mut line = format!("Omitted · {}", o["kind"].as_str().unwrap_or(""));
            if let Some(c) = o["count"].as_u64() { line.push_str(&format!(" ×{c}")); }
            if let Some(b) = o["bytes"].as_u64() { line.push_str(&format!(" · {}", crate::inspector::bytes_text(b))); }
            line.push_str(&format!(" · {}", o["reason"].as_str().unwrap_or("")));
            body = body.child(text(line).font(META).color(t.warning).wrap());
        }
    }
    if let Some(notes) = data["notes"].as_array() {
        for note in notes.iter().filter_map(Value::as_str).filter(|n| i.info || !n.starts_with("Cache")) {
            body = body.child(text(note.to_owned()).font(META).color(t.muted).wrap());
        }
    }
    if i.loading && data.is_null() { body = body.child(text("Loading inspector…").font(BASE).color(t.secondary)); }
    if !i.error.is_empty() { body = body.child(text(format!("Error · {}", i.error)).font(BASE).color(t.error).wrap()); }
    let page_line = if page.stack.is_empty() {
        if data["more"] == true { "Newest records · n older".to_owned() } else { "Newest records".to_owned() }
    } else if data["more"] == true { "Older records · p newer · n older".to_owned() } else { "Older records · p newer · oldest retained".to_owned() };
    body = body.child(text(page_line).font(META).color(t.muted));
    body = body.child(rows(s, i, t));

    let mut controls = row().w_full().gap(4.0).center_y().flex_wrap()
        .child(cmd("Refresh", "inspect-refresh", false, "inspector.refresh", t))
        .child(cmd(if i.paused { "Resume live" } else { "Pause live" }, "inspect-live", false, "inspector.live_toggle", t));
    if !page.stack.is_empty() { controls = controls.child(cmd("Newer", "inspect-newer", false, "inspector.newer", t)); }
    if data["next_before"].as_str().is_some() { controls = controls.child(cmd("Older", "inspect-older", false, "inspector.older", t)); }
    let selected = i.selected_item();
    let selected_id = selected.as_ref().and_then(|r| match &r["id"] {
        Value::String(x) => Some(x.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    });
    if selected.as_ref().is_some_and(|r| r["detail_truncated"] == true)
        && selected_id.as_ref().is_some_and(|id| !page.full.contains_key(id)) {
        controls = controls.child(cmd("Load full record", "inspect-full", false, "inspector.load_full", t));
    }
    controls = controls
        .child(cmd("Cache info", "inspect-info", i.info, "inspector.cache_info", t))
        .child(cmd(if selected.is_some() { "Copy row" } else { "Copy view" }, "inspect-copy", false, "inspector.copy", t));
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text("1-6 view · j/k select · enter expand · / search · esc close").font(META).color(t.muted))
        .child(text(format!("{} {}", items.len(), if i.view == 0 { "timings" } else { "records" })).font(META).color(t.muted));

    Dialog::new("inspector", "Session inspector").open(true).width(980.0).fit().on_close(inspector::close)
        .child(col().w_full().px(16.0).gap(6.0).key("inspector").focusable(true).autofocus().on_key(key)
            .child(head)
            .child(col().key("inspector-body").w_full().max_h(460.0).scroll(ScrollSpec::default()).child(body))
            .child(controls))
        .footer(footer)
        .build(k, layer);
}
