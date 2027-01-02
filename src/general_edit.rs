//! New agent and Edit agents (General): `POST /api/general/agents` makes one, and
//! `GET/PUT /api/general/agents/{id}/{character,memory}` read and write its two files. An agent writes its own
//! memory too, so a save names the revision it started from and a conflict keeps what the user typed.

use std::collections::BTreeMap;

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, TextArea};
use serde_json::{Value, json};

use crate::app::State;
use crate::general_agents::GeneralAgents;
use crate::metrics as m;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const NAME_MAX: usize = 32;
const DESCRIPTION_MAX: usize = 160;
const CHARACTER_MAX: usize = 8000;
const ID_MAX: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    #[default]
    Character,
    Memory,
}

impl Kind {
    fn path(self) -> &'static str { match self { Kind::Character => "character", Kind::Memory => "memory" } }
    fn label(self) -> &'static str { match self { Kind::Character => "Character", Kind::Memory => "Memory" } }
}

/// One file of one agent: what Core has, and what the user typed.
#[derive(Default)]
struct File {
    loaded: bool,
    saving: bool,
    saved: String,
    revision: String,
    limit: usize,
    applies: String,
    draft: TextEdit,
    error: Option<String>,
    /// Core's text changed while the user was typing.
    conflict: bool,
}

impl File {
    fn dirty(&self) -> bool { self.loaded && self.draft.text != self.saved }
    fn over(&self) -> usize { if self.limit == 0 { 0 } else { self.draft.text.chars().count().saturating_sub(self.limit) } }

    fn read(&mut self, v: &Value) {
        let text = v["text"].as_str().unwrap_or_default();
        self.loaded = true;
        self.saved = text.to_owned();
        self.draft = TextEdit::new(text);
        self.limit = v["limit"].as_u64().unwrap_or(0) as usize;
        self.applies = v["applies"].as_str().unwrap_or_default().to_owned();
        self.revision = v["revision"].as_str().unwrap_or_default().to_owned();
        self.error = None;
        self.conflict = false;
    }

    /// Core stored `sent`; anything typed since stays as an unsaved change.
    fn stored(&mut self, v: &Value, sent: &str) {
        let typed = (self.draft.text != sent).then(|| std::mem::take(&mut self.draft));
        self.read(v);
        if let Some(draft) = typed { self.draft = draft; }
    }

    /// The draft stays; the next save starts from the newer text and so replaces it.
    fn conflicted(&mut self, body: &Value) {
        self.saved = body["text"].as_str().unwrap_or_default().to_owned();
        self.revision = body["revision"].as_str().unwrap_or_default().to_owned();
        self.conflict = self.draft.text != self.saved;
        self.error = None;
    }
}

#[derive(Default)]
pub struct Editor {
    pub open: bool,
    new: bool,
    /// Counts openings, so an answer to an earlier one changes nothing.
    opening: u64,
    agent: String,
    kind: Kind,
    files: BTreeMap<(String, Kind), File>,
    name: TextEdit,
    description: TextEdit,
    character: TextEdit,
    creating: bool,
    error: Option<String>,
    confirm_close: bool,
}

impl Editor {
    fn key(&self) -> (String, Kind) { (self.agent.clone(), self.kind) }
    fn file(&self) -> Option<&File> { self.files.get(&self.key()) }
    fn file_mut(&mut self) -> &mut File { let key = self.key(); self.files.entry(key).or_default() }

    fn dirty(&self) -> bool {
        if self.new { [&self.name, &self.description, &self.character].iter().any(|e| !e.text.trim().is_empty()) }
        else { self.files.values().any(File::dirty) }
    }

    fn can_save(&self) -> bool {
        self.file().is_some_and(|f| f.dirty() && !f.saving && f.over() == 0
            && (self.kind == Kind::Memory || !f.draft.text.trim().is_empty()))
    }

    fn can_create(&self) -> bool {
        !self.creating && [&self.name, &self.description, &self.character].iter().all(|e| !e.text.trim().is_empty())
            && self.character.text.chars().count() <= CHARACTER_MAX
    }
}

/// The folder name for a new agent: its name in lowercase letters, digits and `-`, numbered when it is taken.
fn new_id(name: &str, general: &GeneralAgents) -> String {
    let mut base = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() { base.push(c); }
        else if !base.is_empty() && !base.ends_with('-') { base.push('-'); }
    }
    let base = base.trim_matches('-');
    let base = match base.chars().next() {
        None => "agent".to_owned(),
        Some(c) if c.is_ascii_digit() => format!("agent-{base}"),
        Some(_) => base.to_owned(),
    };
    let cut = |len: usize| base[..base.len().min(len)].trim_end_matches('-').to_owned();
    let taken = |id: &str| general.agents.iter().any(|a| a.id == id) || general.problems.iter().any(|p| p.id == id);
    let first = cut(ID_MAX);
    if !taken(&first) { return first; }
    (2..).map(|n| { let end = format!("-{n}"); format!("{}{end}", cut(ID_MAX - end.len())) })
        .find(|id| !taken(id)).expect("a free number")
}

fn start(s: &mut State) {
    s.general_picker = None;
    s.general_edit = Editor { open: true, opening: s.general_edit.opening + 1, ..Editor::default() };
    s.model.bump();
}

pub fn open_new(s: &mut State, tx: &mut Tx) {
    start(s);
    s.general_edit.new = true;
    tx.focus_when_shown("general-new-name", true);
}

pub fn open(s: &mut State, agent: &str) {
    start(s);
    show(s, agent.to_owned(), Kind::Character);
}

/// Show one file of one agent. Other drafts stay until the dialog closes.
fn show(s: &mut State, agent: String, kind: Kind) {
    s.general_edit.agent = agent;
    s.general_edit.kind = kind;
    s.general_edit.confirm_close = false;
    if s.general_edit.file().is_none_or(|f| !f.loaded) { load(s); }
    s.model.bump();
}

fn load(s: &mut State) {
    let (key, opening) = (s.general_edit.key(), s.general_edit.opening);
    s.general_edit.file_mut().error = None;
    let path = format!("/api/general/agents/{}/{}", key.0, key.1.path());
    crate::net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        if !s.general_edit.open || s.general_edit.opening != opening { return; }
        let file = s.general_edit.files.entry(key).or_default();
        if file.loaded { return; }
        match r {
            Ok(v) => file.read(&v),
            Err(e) => file.error = Some(e),
        }
        s.model.bump();
    });
}

fn save(s: &mut State) {
    if !s.general_edit.can_save() { return; }
    let (key, opening) = (s.general_edit.key(), s.general_edit.opening);
    let file = s.general_edit.file_mut();
    file.saving = true;
    file.error = None;
    let sent = file.draft.text.clone();
    let body = json!({"text": sent, "revision": file.revision});
    let path = format!("/api/general/agents/{}/{}", key.0, key.1.path());
    crate::net::send_detailed(&s.handle, "PUT", path, Some(body), move |s: &mut State, r, _| {
        if !s.general_edit.open || s.general_edit.opening != opening { return; }
        let file = s.general_edit.files.entry(key).or_default();
        file.saving = false;
        match r {
            Ok(v) => file.stored(&v, &sent),
            Err(e) => match e.body.filter(|b| b["error"] == "conflict") {
                Some(body) => file.conflicted(&body),
                None => file.error = Some(e.message),
            },
        }
        s.model.bump();
    });
    s.model.bump();
}

fn create(s: &mut State) {
    if !s.general_edit.can_create() { return; }
    let opening = s.general_edit.opening;
    let e = &mut s.general_edit;
    let name = e.name.text.trim().to_owned();
    if s.model.general.agents.iter().any(|a| a.name.to_lowercase() == name.to_lowercase()) {
        e.error = Some(format!("There is already an agent called {name}."));
        s.model.bump();
        return;
    }
    e.creating = true;
    e.error = None;
    let id = new_id(&name, &s.model.general);
    let body = json!({"id": id, "name": name, "description": e.description.text.trim(), "character": e.character.text.trim()});
    crate::net::send(&s.handle, "POST", "/api/general/agents", Some(body), move |s: &mut State, r, tx| {
        let current = s.general_edit.open && s.general_edit.opening == opening;
        match r {
            Ok(_) => {
                crate::general_agents::load(s);
                if current {
                    s.general_edit.open = false;
                    crate::general_agents::choose(s, id, true, tx);
                }
            }
            Err(e) if current => {
                s.general_edit.creating = false;
                s.general_edit.error = Some(e);
            }
            Err(_) => {}
        }
        s.model.bump();
    });
    s.model.bump();
}

/// Close, or ask first when something typed would be lost.
fn close(s: &mut State) {
    if s.general_edit.creating { return; }
    if s.general_edit.dirty() && !s.general_edit.confirm_close { s.general_edit.confirm_close = true; }
    else if s.general_edit.confirm_close { s.general_edit.confirm_close = false; }
    else { s.general_edit.open = false; }
    s.model.bump();
}

fn submit(s: &mut State) { if s.general_edit.new { create(s) } else { save(s) } }

/// Cmd/Ctrl+Enter saves or creates.
fn shortcut(s: &mut State, ev: &KeyEvent) -> bool {
    let hit = ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.shift && !ev.mods.alt;
    if hit { submit(s); }
    hit
}

/// The dialog's keys while none of its fields has the caret; the app's own shortcuts wait until it closes.
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if !s.general_edit.open { return false; }
    if ev.key == Key::Escape { close(s); return true; }
    shortcut(s, ev) || ev.key != Key::Tab
}

fn button(key: &'static str, label: &'static str, main: bool, enabled: bool, t: &Tokens, press: fn(&mut State)) -> El {
    let b = el().key(key).h(34.0).min_w(96.0).px(12.0).center().radius(m::RADIUS_CONTROL).border(1.0, if main { t.contrast } else { t.border_strong })
        .role("button").label(label).focusable(true).press_on_return().focus_ring(2.0, 2.0, t.accent).disabled(!enabled)
        .child(text(label).font(BASE_MED).color(if main { t.on_contrast } else { t.text }));
    let b = if main { b.fill(t.contrast).hover_fill(t.contrast.mix(t.canvas, 0.12)) } else { b.hover_fill(t.hover) };
    if enabled { b.on_press(move |s: &mut State| press(s)) } else { b.opacity(0.45) }
}

fn tab(key: String, label: String, selected: bool, unsaved: bool, t: &Tokens) -> El {
    let spoken = if unsaved { format!("{label}, unsaved") } else { label.clone() };
    let r = row().key(key).h(28.0).px(10.0).gap(6.0).center_y().radius(m::RADIUS_CONTROL).role("button").label(spoken).focus_selected(selected)
        .child(text(label).font(if selected { BASE_MED } else { BASE }).color(if selected { t.text } else { t.secondary }))
        .children(unsaved.then(|| el().size(6.0, 6.0).radius(3.0).fill(t.accent)));
    if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) }
}

fn framed(area: El, t: &Tokens) -> El {
    col().w_full().px(12.0).py(8.0).radius(m::RADIUS_CONTROL).border(1.0, t.border_strong).child(area)
}

fn line(edit: &TextEdit, key: &'static str, label: &'static str, max: usize, field: fn(&mut State) -> &mut TextEdit, t: &Tokens) -> El {
    framed(rune::text_input(edit, BASE).label(label).color(t.text).caret_color(t.text).placeholder(label, t.muted).max_len(max)
        .on_edit(field).on_key_preview(|s: &mut State, ev: &KeyEvent, _| shortcut(s, ev))
        .key(key).w_full().h(20.0), t)
}

fn area(edit: &TextEdit, key: String, label: &str, field: fn(&mut State) -> &mut TextEdit, k: &Kit, t: &Tokens) -> El {
    let mut k = k.clone();
    k.ty.ui = BASE;
    k.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: BASE, padding: 0.0 });
    framed(TextArea::new(edit).plain().label(label.to_owned()).placeholder(label.to_owned()).auto_grow(12, 18).return_inserts_newline(true)
        .on_edit(field).on_change(|s: &mut State, _| s.model.bump())
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _| shortcut(s, ev))
        .build(&k).key(key).w_full(), t)
}

fn note(key: &'static str, message: String, color: rune::Color) -> El {
    text(message).font(META).color(color).wrap().grow(1.0).shrink().min_w(0.0).key(key)
}

fn new_body(e: &Editor, k: &Kit, t: &Tokens) -> El {
    col().w_full().gap(8.0)
        .child(line(&e.name, "general-new-name", "Name", NAME_MAX, |s| &mut s.general_edit.name, t))
        .child(line(&e.description, "general-new-description", "What it does, in one line", DESCRIPTION_MAX, |s| &mut s.general_edit.description, t))
        .child(area(&e.character, "general-new-character".into(), "Character: who it is and how it talks", |s| &mut s.general_edit.character, k, t))
}

fn edit_body(s: &State, k: &Kit, t: &Tokens) -> El {
    let e = &s.general_edit;
    let unsaved = |agent: &str, kind: Kind| e.files.get(&(agent.to_owned(), kind)).is_some_and(File::dirty);
    let mut agents = row().key("general-edit-agents").w_full().gap(4.0).flex_wrap();
    for a in &s.model.general.agents {
        let id = a.id.clone();
        let dirty = unsaved(&a.id, Kind::Character) || unsaved(&a.id, Kind::Memory);
        agents = agents.child(tab(format!("general-edit-agent:{}", a.id), a.name.clone(), a.id == e.agent, dirty, t)
            .on_press(move |s: &mut State| { let kind = s.general_edit.kind; show(s, id.clone(), kind); }));
    }
    let mut kinds = row().w_full().gap(4.0);
    for kind in [Kind::Character, Kind::Memory] {
        kinds = kinds.child(tab(format!("general-edit-{}", kind.path()), kind.label().to_owned(), kind == e.kind, unsaved(&e.agent, kind), t)
            .on_press(move |s: &mut State| { let agent = s.general_edit.agent.clone(); show(s, agent, kind); }));
    }
    let body = col().w_full().gap(8.0).child(agents).child(kinds);
    match e.file() {
        Some(f) if f.loaded => {
            let label = if e.kind == Kind::Memory { "Nothing remembered yet" } else { "Who it is and how it talks" };
            body.child(area(&f.draft, format!("general-edit-text:{}:{}", e.agent, e.kind.path()), label, |s| &mut s.general_edit.file_mut().draft, k, t))
        }
        Some(f) if f.error.is_some() => body,
        _ => body.child(text("Loading…").font(BASE).color(t.muted).py(12.0).key("general-edit-loading")),
    }
}

fn applies(value: &str) -> &'static str {
    match value {
        "next_voice_call" => "Applies from the next voice call",
        _ => "Applies from the next conversation",
    }
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let e = &s.general_edit;
    if !e.open { return; }
    let body = if e.new { new_body(e, k, t) } else { edit_body(s, k, t) };
    let file = if e.new { None } else { e.file() };
    let error = if e.new { e.error.clone() } else { file.and_then(|f| f.error.clone()) };
    let body = col().w_full().px(16.0).pt(2.0).pb(16.0).gap(8.0).child(body)
        .children(error.map(|error| text(error).font(BASE).color(t.error).wrap().key("general-edit-error")));

    let (left, actions) = if e.confirm_close {
        (note("general-edit-note", "Your changes are not saved.".into(), t.text), vec![
            button("general-edit-discard", "Discard", false, true, t, |s| { s.general_edit.open = false; s.model.bump(); }),
            button("general-edit-keep", "Keep editing", true, true, t, |s| { s.general_edit.confirm_close = false; s.model.bump(); }),
        ])
    } else if e.new {
        let over = e.character.text.chars().count().saturating_sub(CHARACTER_MAX);
        let left = if over > 0 { note("general-edit-note", format!("{over} characters too long"), t.error) }
            else { note("general-edit-note", "It can talk, remember and ask the other agents. Give it tools in its agent.md.".into(), t.muted) };
        (left, vec![button("general-new-create", "Create", true, e.can_create(), t, create)])
    } else {
        let conflict = file.is_some_and(|f| f.conflict);
        let left = match file {
            Some(f) if f.over() > 0 => note("general-edit-note", format!("{} characters too long", f.over()), t.error),
            Some(f) if f.conflict => note("general-edit-note", "It changed while you were editing.".into(), t.text),
            Some(f) if f.loaded => note("general-edit-note", applies(&f.applies).into(), t.muted),
            _ => el().grow(1.0),
        };
        let mut actions = Vec::new();
        if conflict {
            actions.push(button("general-edit-newer", "Use the newer text", false, true, t, |s| {
                let f = s.general_edit.file_mut();
                f.draft = TextEdit::new(&f.saved);
                f.conflict = false;
                s.model.bump();
            }));
        }
        actions.push(button("general-edit-save", if conflict { "Save mine" } else { "Save" }, true, e.can_save(), t, save));
        (left, actions)
    };
    Dialog::new("general-edit", if e.new { "New agent" } else { "Edit agents" })
        .open(true).width(620.0).fit().close_disabled(e.creating).on_close(close)
        .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| shortcut(s, ev))
        .child(body).footer(crate::dialog_footer::with_left(left, actions)).build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn general(ids: &[&str]) -> GeneralAgents {
        let mut g = GeneralAgents::default();
        g.apply(&json!({"agents": ids.iter().map(|id| json!({"id": id, "name": id})).collect::<Vec<_>>(),
            "problems": [{"id": "broken", "path": "", "error": "body is missing"}]}));
        g
    }

    #[test]
    fn a_new_id_is_valid_and_free() {
        let g = general(&["annie", "chef", "chef-2"]);
        assert_eq!(new_id("Travel Agent!", &g), "travel-agent");
        assert_eq!(new_id("Chef", &g), "chef-3");
        assert_eq!(new_id("Broken", &g), "broken-2", "a broken agent keeps its folder");
        assert_eq!(new_id("3PO", &g), "agent-3po");
        assert_eq!(new_id("अनी", &g), "agent");
        assert_eq!(new_id(&"x".repeat(32), &general(&[&"x".repeat(32)])), format!("{}-2", "x".repeat(30)));
    }

    #[test]
    fn a_conflict_keeps_the_draft_and_saves_over_the_newer_text() {
        let mut f = File::default();
        f.read(&json!({"text": "old", "revision": "r1", "limit": 10, "applies": "next_episode"}));
        assert!(!f.dirty());
        f.draft = TextEdit::new("mine");
        f.conflicted(&json!({"error": "conflict", "text": "theirs", "revision": "r2"}));
        assert_eq!((f.draft.text.as_str(), f.saved.as_str(), f.revision.as_str()), ("mine", "theirs", "r2"));
        assert!(f.conflict && f.dirty());
    }

    #[test]
    fn words_typed_during_a_save_stay_unsaved() {
        let mut f = File::default();
        f.read(&json!({"text": "a", "revision": "r1", "limit": 3}));
        f.draft = TextEdit::new("abcd");
        assert_eq!(f.over(), 1);
        f.stored(&json!({"text": "ab", "revision": "r2", "limit": 3}), "ab");
        assert_eq!((f.draft.text.as_str(), f.saved.as_str()), ("abcd", "ab"));
        assert!(f.dirty());
    }
}
