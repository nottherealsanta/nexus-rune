//! The composer's sending (NSH's `sendPrompt` and the composer keys): send, steer, queue (Tab) and
//! interrupt-and-send (Alt+Enter); collapsed pastes and images; the pending-input stack; slash commands.

use std::collections::HashMap;

use rune::{ClipboardContent, El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::commands::{self, all};
use crate::icons as ic;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

/// A paste of at least this many characters becomes a `[Pasted ~N tokens]` marker, as in the TUI and NSH.
const COLLAPSE_CHARS: usize = 500;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Paste { pub marker: String, pub text: String }

#[derive(Clone, Debug)]
pub struct Image { pub id: String, pub name: String, pub data_url: String }

#[derive(Clone, Debug)]
pub struct Input { pub id: String, pub mode: String, pub label: String }

/// Queued and steering inputs per session, and whether the queue is held.
#[derive(Default)]
pub struct Inputs { pub by_session: HashMap<String, (Vec<Input>, bool)> }

pub fn paste_label(text: &str) -> String { format!("[Pasted ~{} tokens]", (text.chars().count() / 4).max(1)) }

fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ")
        .chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() { out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char); } else { out.push('='); }
        }
    }
    out
}

fn add_image(s: &mut State, name: String, mime: &str, bytes: &[u8]) {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES { s.notice = Some("Images must be at most 8 MiB".into()); return; }
    let id = format!("img{}", s.images.len() + 1 + s.images.iter().map(|i| i.id.len()).sum::<usize>());
    s.images.push(Image { id, name, data_url: format!("data:{mime};base64,{}", base64(bytes)) });
}

/// A paste into the composer: an image becomes an attachment, a long text a marker.
pub fn on_paste(s: &mut State, c: &ClipboardContent, _tx: &mut Tx) -> bool {
    if let Some(img) = c.image() {
        add_image(s, "pasted image.png".into(), "image/png", img.png());
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !c.files().is_empty() { drop_files(s, c.files()); return true; }
    let text = normalise(c.text());
    if text.chars().count() < COLLAPSE_CHARS { return false; }
    let base = paste_label(&text);
    let mut marker = base.clone();
    let mut n = 2;
    while s.pastes.iter().any(|p| p.marker == marker) || s.draft.text.contains(&marker) {
        marker = format!("{} #{n}]", &base[..base.len() - 1]);
        n += 1;
    }
    s.draft.insert(&marker);
    s.pastes.push(Paste { marker, text });
    true
}

/// Image files dropped on (or pasted into) the composer, native only: Core needs the bytes.
#[cfg(not(target_arch = "wasm32"))]
pub fn drop_files(s: &mut State, files: &[std::path::PathBuf]) {
    for f in files {
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
        let mime = match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", _ => {
            s.draft.insert(&format!("@{} ", f.display()));
            continue;
        } };
        match std::fs::read(f) {
            Ok(bytes) => add_image(s, f.file_name().map_or("image".into(), |n| n.to_string_lossy().into_owned()), mime, &bytes),
            Err(e) => s.notice = Some(format!("Could not read {}: {e}", f.display())),
        }
    }
}

/// Send the draft. `mode`: `send` (a steer while busy), `queue`, or `interrupt`.
pub fn send(s: &mut State, mode: &str, tx: &mut Tx) {
    let raw = s.draft.text.trim().to_owned();
    if raw.is_empty() && s.images.is_empty() || s.sending { return; }
    if raw.starts_with('/') && s.images.is_empty() && run_slash(s, &raw, tx) { return; }
    // On a phone with an approval waiting, the composer's text is "what to do instead": sending denies with it.
    if s.is_phone() && !raw.is_empty() && s.images.is_empty() && crate::phone::deny_with_note(s, &raw) { s.draft.clear(); return; }
    if s.model.selected().is_none() {
        if let Some(p) = s.project.clone() {
            if s.draft_choice.model.is_empty() { s.notice = Some("Pick a model first".into()); crate::pickers::open(s, crate::pickers::Kind::Model, tx); return; }
            app::new_session(s, p, Some(raw));
        }
        return;
    }
    let id = s.model.selected().unwrap_or_default().to_owned();
    let busy = s.model.busy(&id);
    let mode = match mode { "send" if busy => "steer", "queue" | "interrupt" if !busy => "send", m => m }.to_owned();
    let pastes: Vec<Value> = s.pastes.iter().filter(|p| raw.contains(&p.marker)).map(|p| json!({"marker": p.marker, "text": p.text})).collect();
    let images: Vec<Value> = s.images.iter().map(|i| json!({"id": i.id, "name": i.name, "data_url": i.data_url})).collect();
    let (draft, kept_pastes, kept_images) = (s.draft.text.clone(), std::mem::take(&mut s.pastes), std::mem::take(&mut s.images));
    s.sending = true;
    s.notice = None;
    s.draft.clear();
    tx.scroll_to_bottom("timeline");
    let body = json!({"text": raw, "images": images, "pastes": pastes, "mode": mode});
    net::send(&s.handle, "POST", format!("/api/session/{id}/prompt"), Some(body), move |s: &mut State, r, _| {
        s.sending = false;
        match r {
            Ok(_) => if mode != "send" { load_inputs(s, &id) },
            Err(e) => {
                s.notice = Some(format!("Not sent: {e}"));
                if s.draft.text.is_empty() { s.draft = TextEdit::new(draft); s.pastes = kept_pastes; s.images = kept_images; }
            }
        }
    });
}

/// The composer's own keys, before its text area: Enter sends or steers, Tab queues and Alt+Enter
/// interrupts while busy, Shift+Tab cycles the agent; ↑/↓ and Enter drive an open slash list.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let busy = s.model.selected().is_some_and(|id| s.model.busy(id));
    let slash = slash_items(s);
    if !slash.is_empty() {
        match ev.key {
            Key::Down => { s.slash_idx = (s.slash_idx + 1).min(slash.len() - 1); return true; }
            Key::Up => { s.slash_idx = s.slash_idx.saturating_sub(1); return true; }
            Key::Tab | Key::Enter if !ev.mods.shift => {
                let name = slash[s.slash_idx.min(slash.len() - 1)].0.clone();
                s.draft = TextEdit::new(format!("/{name} "));
                if ev.key == Key::Enter { send(s, "send", tx); }
                return true;
            }
            _ => {}
        }
    }
    match ev.key {
        Key::Enter if ev.mods.alt => { send(s, "interrupt", tx); true }
        Key::Enter if !ev.mods.shift => { send(s, "send", tx); true }
        Key::Tab if ev.mods.shift => { crate::pickers::cycle_agent(s); true }
        Key::Tab if busy && !s.draft.text.trim().is_empty() => { send(s, "queue", tx); true }
        _ => false,
    }
}

// ----------------------------------------------------------------------------------------- slash

fn slash_names() -> Vec<(String, &'static str, &'static str)> {
    let mut out = Vec::new();
    for c in commands::manifest()["command"].as_array().into_iter().flatten() {
        let (Some(slash), Some(id)) = (c.get("slash").and_then(Value::as_str), c.get("id").and_then(Value::as_str)) else { continue };
        if let Some(cmd) = all().iter().find(|x| x.id == id) { out.push((slash.to_owned(), cmd.id.as_str(), cmd.title.as_str())); }
    }
    out
}

/// Slash commands matching the draft while it is only `/word`.
pub fn slash_items(s: &State) -> Vec<(String, &'static str, &'static str)> {
    slash_items_in(&s.draft.text, &slash_names())
}

fn slash_items_in(text: &str, names: &[(String, &'static str, &'static str)]) -> Vec<(String, &'static str, &'static str)> {
    let Some(q) = text.strip_prefix('/') else { return Vec::new() };
    if q.contains(char::is_whitespace) { return Vec::new(); }
    names.iter().filter(|(n, _, _)| n.starts_with(q)).cloned().collect()
}

/// `/name [argument]`: run the command it names. Unknown names are sent as text.
fn run_slash(s: &mut State, raw: &str, tx: &mut Tx) -> bool {
    let body = &raw[1..];
    let (name, arg) = body.split_once(char::is_whitespace).map_or((body, ""), |(a, b)| (a, b.trim()));
    let Some((_, id, _)) = slash_names().into_iter().find(|(n, _, _)| n == name) else { return false };
    s.draft.clear();
    s.slash_idx = 0;
    match id {
        "session.switch" | "session.search" => {
            crate::panes::open_switcher(s, tx);
            if let Some(sw) = s.switcher.as_mut() { sw.query = TextEdit::new(arg); }
        }
        "model.change" | "agent.change" | "model.effort" => {
            commands::run(s, id, tx);
            if let Some(p) = s.picker.as_mut() { p.query = TextEdit::new(arg); }
        }
        "session.rename" if !arg.is_empty() => {
            if let Some(sid) = s.model.selected().map(str::to_owned) {
                net::send(&s.handle, "PATCH", format!("/api/session/{sid}"), Some(json!({"title": arg})), |s: &mut State, r, _| { if let Err(e) = r { s.notice = Some(e); } });
            }
        }
        _ => commands::run(s, id, tx),
    }
    true
}

pub fn slash_view(s: &State, t: &Tokens) -> Option<El> {
    let items = slash_items(s);
    if items.is_empty() { return None; }
    let idx = s.slash_idx.min(items.len() - 1);
    let mut list = col().w_full().py(4.0).px(4.0).radius(4.0).fill(t.raised).border(1.0, t.border).max_h(260.0).scroll(rune::ScrollSpec::default());
    for (i, (name, id, title)) in items.iter().enumerate() {
        let avail = commands::by_id(id).map(|c| commands::availability(s, c));
        let n = name.clone();
        let line = row().key(name.clone()).w_full().h(if s.is_phone() { 44.0 } else { 28.0 }).px(10.0).gap(10.0).center_y().radius(3.0).role("button").label(format!("/{name}"))
            .child(text(format!("/{name}")).font(MONO).color(t.text).w(140.0))
            .child(text((*title).to_owned()).font(BASE).color(if matches!(avail, Some(Ok(()))) { t.secondary } else { t.faint }).truncate().grow(1.0).shrink().min_w(0.0))
            .on_press_tx(move |s: &mut State, tx: &mut Tx| { s.draft = TextEdit::new(format!("/{n}")); send(s, "send", tx); });
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    Some(list)
}

// -------------------------------------------------------------------------------- pending inputs

pub fn load_inputs(s: &mut State, id: &str) {
    let sid = id.to_owned();
    net::send(&s.handle, "GET", format!("/api/session/{id}/input"), None, move |s: &mut State, r, _| {
        let Ok(v) = r else { return };
        let items = v["inputs"].as_array().into_iter().flatten().map(|i| {
            let parts = i["parts"].as_array();
            let text = parts.and_then(|p| p.iter().find(|x| x["type"] == "text")).map(|p| {
                if p["collapsed"] == true { paste_label(p["text"].as_str().unwrap_or_default()) } else { p["text"].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned() }
            }).unwrap_or_else(|| "[image]".into());
            let via = i["origin"].as_str().filter(|o| *o != "user").map(|o| format!("via {} · ", crate::rows::capitalise(o))).unwrap_or_default();
            Input { id: i["id"].as_str().unwrap_or_default().to_owned(), mode: i["mode"].as_str().unwrap_or("queue").to_owned(), label: format!("{via}{text}") }
        }).collect();
        s.inputs.by_session.insert(sid, (items, v["held"].as_bool().unwrap_or(false)));
    });
}

fn input_action(s: &mut State, id: &str, action: &str) {
    let Some(sid) = s.model.selected().map(str::to_owned) else { return };
    let ids: Vec<String> = s.inputs.by_session.get(&sid).map(|(v, _)| v.iter().filter(|i| i.mode == "queue").map(|i| i.id.clone()).collect()).unwrap_or_default();
    let at = ids.iter().position(|x| x == id);
    let reload = |s: &mut State, r: Result<Value, String>, _: &mut Tx| {
        if let Err(e) = r { s.notice = Some(e); }
        if let Some(sid) = s.model.selected().map(str::to_owned) { load_inputs(s, &sid); }
    };
    match action {
        "remove" => net::send(&s.handle, "DELETE", format!("/api/session/{sid}/input/{id}"), None, reload),
        "edit" => {
            if !s.draft.text.trim().is_empty() || !s.images.is_empty() { s.notice = Some("Clear the draft before restoring a pending input".into()); return; }
            net::send(&s.handle, "DELETE", format!("/api/session/{sid}/input/{id}"), None, move |s: &mut State, r, tx| {
                if let Ok(v) = &r {
                    let parts = v["parts"].as_array().or_else(|| v.pointer("/input/parts").and_then(Value::as_array)).cloned().unwrap_or_default();
                    let mut text = String::new();
                    for p in parts {
                        match p["type"].as_str() {
                            Some("text") if p["collapsed"] == true => {
                                let t = p["text"].as_str().unwrap_or_default().to_owned();
                                let marker = paste_label(&t);
                                text.push_str(&marker);
                                s.pastes.push(Paste { marker, text: t });
                            }
                            Some("text") => text.push_str(p["text"].as_str().unwrap_or_default()),
                            _ => {}
                        }
                    }
                    s.draft = TextEdit::new(text);
                    tx.focus("composer", true);
                }
                reload(s, r.map(|_| Value::Null), tx);
            });
        }
        "up" | "down" => {
            let Some(at) = at else { return };
            let body = if action == "up" { at.checked_sub(1).map(|j| (id.to_owned(), ids[j].clone())) } else { ids.get(at + 1).map(|n| (n.clone(), id.to_owned())) };
            if let Some((mover, before)) = body {
                net::send(&s.handle, "POST", format!("/api/session/{sid}/input/{mover}/move"), Some(json!({"before": before})), reload);
            }
        }
        "steer" => net::send(&s.handle, "PATCH", format!("/api/session/{sid}/input/{id}"), Some(json!({"mode": "steer"})), reload),
        "next" => net::send(&s.handle, "POST", format!("/api/session/{sid}/input/next"), Some(json!({})), reload),
        _ => {}
    }
}

pub fn pending_view(s: &State, t: &Tokens) -> Option<El> {
    let sid = s.model.selected()?;
    let (items, held) = s.inputs.by_session.get(sid).filter(|(v, _)| !v.is_empty())?;
    let mut c = col().w_full().radius(4.0).border(1.0, t.border).fill(t.panel).px(8.0).py(4.0);
    if *held {
        c = c.child(row().key("held").w_full().justify_end().child(el().key("send-next").h(24.0).px(8.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Send next")
            .child(text("Send next").font(BASE).color(t.text)).on_press(|s: &mut State| input_action(s, "", "next"))));
    }
    let act = |i: &'static rune::Icon, label: &'static str, id: &str, action: &'static str| {
        let id = id.to_owned();
        el().key(label).size(24.0, 24.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label).help(label)
            .child(icon(i, 14.0).color(t.secondary))
            .on_press(move |s: &mut State| input_action(s, &id, action))
    };
    for i in items {
        let queue = i.mode == "queue";
        let mut r = row().key(i.id.clone()).w_full().min_h(30.0).gap(8.0).center_y()
            .child(text(if queue { "Q" } else { "S" }).font(BASE).color(t.text).w(16.0))
            .child(text(format!("{}{}", i.label, if *held { " held" } else { "" })).font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0));
        if queue {
            r = r.child(act(&ic::EDIT, "Edit", &i.id, "edit")).child(act(&ic::ARROW_UP, "Move up", &i.id, "up"))
                .child(act(&ic::ARROW_DOWN, "Move down", &i.id, "down"))
                .child(el().key("steer").h(24.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Steer now")
                    .child(text("steer").font(META).color(t.secondary)).on_press({ let id = i.id.clone(); move |s: &mut State| input_action(s, &id, "steer") }));
        }
        r = r.child(act(&ic::X, "Remove", &i.id, "remove"));
        c = c.child(r);
    }
    Some(c)
}

/// The draft's attachments over the text: image chips and paste markers, each removable.
pub fn attachments(s: &State, t: &Tokens) -> Option<El> {
    let pastes: Vec<&Paste> = s.pastes.iter().filter(|p| s.draft.text.contains(&p.marker)).collect();
    if s.images.is_empty() && pastes.is_empty() { return None; }
    let mut r = row().w_full().gap(6.0).flex_wrap().pb(8.0);
    for img in &s.images {
        let id = img.id.clone();
        r = r.child(row().key(img.id.clone()).h(26.0).pl(8.0).gap(4.0).center_y().radius(3.0).fill(t.raised).border(1.0, t.border)
            .child(text(format!("▣ {}", img.name)).font(MONO).color(t.text))
            .child(el().size(22.0, 22.0).center().role("button").label("Remove image").child(icon(&ic::X, 12.0).color(t.muted))
                .on_press(move |s: &mut State| s.images.retain(|i| i.id != id))));
    }
    for p in pastes {
        r = r.child(row().key(p.marker.clone()).h(26.0).px(8.0).center_y().radius(3.0).fill(t.raised)
            .child(text(format!("{} · {} lines", p.marker, p.text.lines().count().max(1))).font(MONO).color(t.secondary)));
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_paste_labels() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(paste_label(&"x".repeat(800)), "[Pasted ~200 tokens]");
        assert_eq!(normalise("a\r\nb\tc\u{7}"), "a\nb    c");
    }

    #[test]
    fn slash_names_filter_only_while_the_draft_is_a_bare_slash_word() {
        let names = vec![
            ("model".to_owned(), "model.change", "Change model"),
            ("search".to_owned(), "session.search", "Search sessions"),
        ];
        assert_eq!(slash_items_in("/mo", &names).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["model"]);
        assert!(slash_items_in("/model claude", &names).is_empty());
        assert!(slash_items_in("hello", &names).is_empty());
        assert!(slash_names().iter().any(|(n, id, _)| n == "model" && *id == "model.change"));
    }
}
