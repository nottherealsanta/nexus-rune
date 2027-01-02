//! The resources view NSH and the TUI share (docs/tools.md "Tabs in the resources view"): the viewed
//! session tree's live kernels, background shells and agent browser tabs, reached from the location
//! line's counts and `session.resources`/`/resources`. Core owns every resource; this module reads
//! them, renders one browser tab as a refreshing screenshot (on its own CDP session), and forwards
//! front, close and stop to Core.

use std::collections::{HashMap, HashSet};

use rune::Tx;
use serde_json::Value;

use crate::app::State;
use crate::model::Model;
use crate::net;

/// A tab a session owns (`GET /api/browser/tabs`).
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserTab {
    pub id: String,
    pub session: String,
    pub browser: String,
    pub title: String,
    pub url: String,
    pub mode: String,
}

impl BrowserTab {
    pub fn label(&self) -> String {
        let title = self.title.trim();
        if !title.is_empty() { title.to_owned() } else if !self.url.trim().is_empty() { self.url.clone() } else { self.id.clone() }
    }
    /// Which browser the tab is in, as NSH's resources list says it.
    pub fn browser_label(&self) -> &'static str {
        if self.mode == "chrome" || self.browser == "chrome" { "your Chrome" } else { "Nexus browser" }
    }
}

/// One value an agent of the viewed session's tree shared with `share(name, value)`
/// (`GET /api/session/{id}/shared`).
#[derive(Clone, Debug, PartialEq)]
pub struct SharedEntry {
    pub name: String,
    pub kind: String,
    pub size: Option<u64>,
    pub bytes: u64,
    pub writer: String,
    pub written: f64,
    pub preview: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    All,
    Kernels,
    Shells,
    Browser,
    Subagents,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self { Kind::All => "Kernels, shells and browser tabs", Kind::Kernels => "Kernels", Kind::Shells => "Shells", Kind::Browser => "Browser tabs", Kind::Subagents => "Subagents" }
    }
    pub fn kernels(self) -> bool { matches!(self, Kind::All | Kind::Kernels) }
    pub fn jobs(self) -> bool { matches!(self, Kind::All | Kind::Shells) }
    pub fn tabs(self) -> bool { matches!(self, Kind::All | Kind::Browser) }
    pub fn subagents(self) -> bool { self == Kind::Subagents }
}

/// How often a shown browser tab's screenshot is captured (NSH's `PREVIEW_MS`).
pub const PREVIEW: f64 = 2.0;
/// How often the list reloads while the session works or the list is open (NSH's timer).
const RELOAD: f64 = 2.0;
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Resources {
    pub kernels: Vec<Value>,
    pub shared: Vec<SharedEntry>,
    shared_for: Option<String>,
    pub jobs: Vec<Value>,
    pub tabs: Vec<BrowserTab>,
    pub loaded: bool,
    pub error: Option<String>,
    /// The list is open, which section it shows, and the selected entry across kernels, jobs and tabs.
    pub open: bool,
    /// Opened from a location-line chip: anchored above the chip instead of as the centred dialog.
    pub anchored: bool,
    pub kind: Kind,
    pub selected: usize,
    pub expanded: Option<usize>,
    /// A shell's captured output, fetched when its row opens (`GET /api/bash/{id}`).
    pub job_outputs: HashMap<String, Result<String, String>>,
    job_output_at: HashMap<String, f64>,
    /// Full kernel metadata (cells, variables, users), fetched when a kernel's details open
    /// (`GET /api/kernel/{id}`).
    pub kernel_details: HashMap<String, Result<Value, String>>,
    shots: HashMap<String, rune::Image>,
    shot_errors: HashMap<String, String>,
    pending: HashMap<String, Vec<u8>>,
    inflight: HashSet<String>,
    shot_at: HashMap<String, f64>,
    last_load: Option<f64>,
}

pub fn parse_shared(v: &Value) -> Vec<SharedEntry> {
    v["entries"].as_array().into_iter().flatten().filter_map(|e| {
        let name = e.get("name").and_then(Value::as_str)?;
        if name.is_empty() { return None; }
        Some(SharedEntry {
            name: name.to_owned(),
            kind: e.get("type").and_then(Value::as_str).unwrap_or("").to_owned(),
            size: e.get("size").and_then(Value::as_u64),
            bytes: e.get("bytes").and_then(Value::as_u64).unwrap_or(0),
            writer: e.get("writer").and_then(Value::as_str).unwrap_or("").to_owned(),
            written: e.get("written").and_then(Value::as_f64).unwrap_or(0.0),
            preview: e.get("preview").and_then(Value::as_str).unwrap_or("").to_owned(),
        })
    }).collect()
}

/// The viewed session's shared data; entries from a session no longer selected are not shown.
pub fn view_shared(s: &State) -> &[SharedEntry] {
    if s.resources.shared_for.as_deref() == s.model.selected() { &s.resources.shared } else { &[] }
}

pub fn parse_tabs(v: &Value) -> Vec<BrowserTab> {
    let text = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    v["tabs"].as_array().into_iter().flatten().filter_map(|t| {
        let id = text(t, "id");
        if id.is_empty() { return None; }
        Some(BrowserTab {
            id,
            session: text(t, "session"),
            browser: text(t, "browser"),
            title: text(t, "title"),
            url: text(t, "url"),
            mode: text(t, "mode"),
        })
    }).collect()
}

/// The ids of the viewed session's tree.
fn tree(m: &Model, selected: Option<&str>) -> HashSet<String> {
    let Some(selected) = selected else { return HashSet::new() };
    let root = m.root_of(selected);
    m.sessions.keys().filter(|id| m.root_of(id) == root).cloned().collect()
}

fn in_tree(m: &Model, selected: Option<&str>, id: &str) -> bool {
    let Some(selected) = selected else { return false };
    m.sessions.contains_key(id) && m.root_of(id) == m.root_of(selected)
}

pub fn view_kernels(s: &State) -> Vec<&Value> {
    let tree = tree(&s.model, s.model.selected());
    let mut out: Vec<&Value> = s.resources.kernels.iter().filter(|k| {
        k.get("created_by").and_then(Value::as_str).is_some_and(|id| tree.contains(id))
            || k["users"].as_array().is_some_and(|users| users.iter().filter_map(Value::as_str).any(|id| tree.contains(id)))
    }).collect();
    out.sort_by_key(|k| !kernel_active(k));
    out
}

pub fn view_jobs(s: &State) -> Vec<&Value> {
    let tree = tree(&s.model, s.model.selected());
    let mut out: Vec<&Value> = s.resources.jobs.iter().filter(|j| {
        j.get("root").and_then(Value::as_str).is_some_and(|id| tree.contains(id))
            || j.get("session_id").and_then(Value::as_str).is_some_and(|id| tree.contains(id))
    }).collect();
    out.sort_by_key(|j| !job_active(j));
    out
}

pub fn view_tabs(s: &State) -> Vec<&BrowserTab> {
    let mut out: Vec<&BrowserTab> = s.resources.tabs.iter().filter(|t| in_tree(&s.model, s.model.selected(), &t.session)).collect();
    out.sort_by_key(|t| tab_rank(s, t));
    out
}

/// The viewed session's child sessions (running and done), oldest first, for the subagents chip and list.
pub fn view_children(s: &State) -> Vec<&crate::model::Session> {
    let mut out: Vec<&crate::model::Session> = s.model.selected().map_or_else(Vec::new, |id| {
        s.model.sessions.values()
            .filter(|c| c.parent_id.as_deref() == Some(id) || c.carried_to.as_deref() == Some(id))
            .collect()
    });
    out.sort_by_key(|child| !child_active(s, child));
    out
}

pub fn kernel_active(kernel: &Value) -> bool {
    kernel.get("busy").and_then(Value::as_bool).unwrap_or(false)
}

pub fn job_active(job: &Value) -> bool {
    job.get("status").and_then(Value::as_str) == Some("running")
}

/// A subagent counts as live while its turn runs or it waits for input.
pub fn child_active(s: &State, child: &crate::model::Session) -> bool {
    s.model.busy(&child.id) || s.model.waiting(&child.id)
}

/// Where a browser tab is shown: the focused group's active tab, elsewhere on screen, or only in
/// Core's tab list (its pane is closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TabState {
    Active,
    Open,
    Background,
}

pub fn tab_state(s: &State, tab: &BrowserTab) -> TabState {
    let tab = crate::layout::Tab::Browser(tab.id.clone());
    if s.layout.focused().active_tab() == Some(&tab) {
        TabState::Active
    } else if s.layout.groups.iter().any(|g| g.tabs.contains(&tab)) {
        TabState::Open
    } else {
        TabState::Background
    }
}

fn tab_rank(s: &State, tab: &BrowserTab) -> u8 {
    match tab_state(s, tab) {
        TabState::Active => 0,
        TabState::Open => 1,
        TabState::Background => 2,
    }
}

/// One row of the Subagents popover's tree, nested under the viewed session's root.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentEntry {
    pub id: String,
    pub depth: usize,
    pub status: &'static str,
    pub carried: bool,
}

/// The viewed session tree's subagents (its root's descendants nested below): live children before idle ones,
/// each level in its sidebar order.
pub fn view_subagents(s: &State) -> Vec<SubagentEntry> {
    fn walk(s: &State, id: &str, depth: usize, offline: bool, out: &mut Vec<SubagentEntry>) {
        if depth > 6 { return; }
        let live = |c: &crate::model::Session| matches!(s.model.work_status(&c.id, offline), "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer");
        let mut children = s.model.children_of(id);
        children.sort_by_key(|c| !live(c));
        for c in children {
            out.push(SubagentEntry {
                id: c.id.clone(),
                depth,
                status: s.model.work_status(&c.id, offline),
                carried: c.carried_to.as_deref() == s.model.selected(),
            });
            walk(s, &c.id, depth + 1, offline, out);
        }
    }
    let Some(selected) = s.model.selected() else { return Vec::new() };
    let root = s.model.root_of(selected).to_owned();
    let mut out = Vec::new();
    walk(s, &root, 0, !s.is_live(), &mut out);
    out
}

/// `(working, total)` subagents in the viewed session's tree for the subagents chip. Working means
/// the child is working or waiting; idle and failed children are not.
pub fn child_counts(s: &State) -> (usize, usize) {
    let tree = view_subagents(s);
    let working = tree.iter().filter(|c| matches!(c.status, "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer")).count();
    (working, tree.len())
}

/// `(live kernels, running shells, browser tabs)` for the location line's counts.
pub fn counts(s: &State) -> (usize, usize, usize) {
    let running = view_jobs(s).iter().filter(|j| j.get("status").and_then(Value::as_str) == Some("running")).count();
    (view_kernels(s).len(), running, view_tabs(s).len())
}

/// The entry counts of the open section: kernels, shared data, jobs, tabs.
pub fn lenses(s: &State) -> (usize, usize, usize, usize) {
    let k = if s.resources.kind.kernels() { view_kernels(s).len() } else { 0 };
    let d = if s.resources.kind.kernels() { view_shared(s).len() } else { 0 };
    let j = if s.resources.kind.jobs() { view_jobs(s).len() } else { 0 };
    let t = if s.resources.kind.tabs() { view_tabs(s).len() } else { 0 };
    (k, d, j, t)
}

pub fn total(s: &State) -> usize {
    if s.resources.kind.subagents() {
        return view_subagents(s).len();
    }
    let (k, d, j, t) = lenses(s);
    k + d + j + t
}

pub fn load(s: &mut State) {
    s.resources.last_load = Some(s.now);
    let selected = s.model.selected().map(str::to_owned);
    if s.resources.shared_for != selected {
        s.resources.shared = Vec::new();
        s.resources.shared_for = selected.clone();
    }
    if let Some(id) = selected {
        let path = format!("/api/session/{}/shared", crate::panes::encode(&id));
        net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
            if s.model.selected() != Some(id.as_str()) { return; }
            s.resources.shared = match r { Ok(v) => parse_shared(&v), Err(_) => Vec::new() };
            clamp(s);
            s.model.bump();
        });
    }
    net::send(&s.handle, "GET", "/api/kernel?summary=1", None, |s: &mut State, r, _| {
        match r {
            Ok(v) => { s.resources.kernels = v.as_array().cloned().unwrap_or_default(); s.resources.loaded = true; s.resources.error = None; }
            Err(e) => s.resources.error = Some(e),
        }
        clamp(s);
        s.model.bump();
    });
    net::send(&s.handle, "GET", "/api/bash", None, |s: &mut State, r, _| {
        match r {
            Ok(v) => { s.resources.jobs = v.as_array().cloned().unwrap_or_default(); s.resources.loaded = true; s.resources.error = None; }
            Err(e) => s.resources.error = Some(e),
        }
        clamp(s);
        s.model.bump();
    });
    net::send(&s.handle, "GET", "/api/browser/tabs", None, |s: &mut State, r, _| {
        match r {
            Ok(v) => { s.resources.tabs = parse_tabs(&v); s.resources.loaded = true; s.resources.error = None; }
            Err(e) => s.resources.error = Some(e),
        }
        clamp(s);
        s.model.bump();
    });
}

fn clamp(s: &mut State) {
    let n = total(s);
    s.resources.selected = s.resources.selected.min(n.saturating_sub(1));
    if s.resources.expanded.is_some_and(|i| i >= n) { s.resources.expanded = None; }
}

/// Open the centred dialog at one section (`session.resources` uses `All`).
pub fn open(s: &mut State, kind: Kind) {
    s.resources.open = true;
    s.resources.anchored = false;
    s.resources.kind = kind;
    s.resources.selected = 0;
    s.resources.expanded = None;
    s.resources.error = None;
    load(s);
}

/// A location-line chip: open the anchored popover for its section, or close it when that
/// chip's popover is already open.
pub fn toggle_chip(s: &mut State, kind: Kind) {
    if s.resources.open && s.resources.anchored && s.resources.kind == kind { close(s); return; }
    open_chip(s, kind);
}

/// Open the anchored popover for one location-line chip's section.
pub fn open_chip(s: &mut State, kind: Kind) {
    s.resources.open = true;
    s.resources.anchored = true;
    s.resources.kind = kind;
    s.resources.selected = 0;
    s.resources.expanded = None;
    s.resources.error = None;
    load(s);
}

pub fn close(s: &mut State) {
    s.resources.open = false;
    s.resources.anchored = false;
    s.resources.expanded = None;
}

pub fn toggle_expanded(s: &mut State, index: usize) {
    s.resources.expanded = if s.resources.expanded == Some(index) { None } else { Some(index) };
    if let Some(id) = preview_id(s) { ensure_shot(s, &id); }
    if s.resources.expanded == Some(index) {
        if let Some(id) = view_kernels(s).get(index).and_then(|k| k.get("id")).and_then(Value::as_str).map(str::to_owned) {
            load_kernel_details(s, &id);
        }
    }
    let (k, d, j, _) = lenses(s);
    if index >= k + d && index < k + d + j {
        if let Some(id) = view_jobs(s).get(index - k - d).and_then(|job| job.get("id")).and_then(Value::as_str).map(str::to_owned) {
            load_job_output(s, &id, false);
        }
    }
}

/// Read a kernel's full metadata (cells, variables, users) once when its details open.
pub fn load_kernel_details(s: &mut State, id: &str) {
    if s.resources.kernel_details.contains_key(id) { return; }
    let key = id.to_owned();
    net::send(&s.handle, "GET", format!("/api/kernel/{}", crate::panes::encode(id)), None, move |s: &mut State, r, _| {
        let value = match r { Ok(v) => Ok(v), Err(e) => Err(e) };
        s.resources.kernel_details.insert(key.clone(), value);
        s.model.bump();
    });
}

pub fn kernel_detail<'a>(s: &'a State, id: &str) -> Option<&'a Result<Value, String>> {
    s.resources.kernel_details.get(id)
}

/// Delete a kernel (`DELETE /api/kernel/{id}`); its details close and the list reloads.
pub fn delete_kernel(s: &mut State, id: &str, token: Option<u64>) {
    let id = id.to_owned();
    net::send(&s.handle, "DELETE", format!("/api/kernel/{}", crate::panes::encode(&id)), None, move |s: &mut State, r, _| {
        let result: Result<(), String> = r.map(|_| ());
        match &result {
            Ok(()) => {
                if let Some(i) = view_kernels(s).iter().position(|k| k.get("id").and_then(Value::as_str) == Some(id.as_str())) {
                    if s.resources.expanded == Some(i) { s.resources.expanded = None; }
                }
                s.resources.kernels.retain(|k| k.get("id").and_then(Value::as_str) != Some(id.as_str()));
                s.resources.kernel_details.remove(&id);
                clamp(s);
                load(s);
            }
            Err(e) => s.notice = Some(format!("Could not delete the kernel: {e}")),
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, result); }
        s.model.bump();
    });
}

/// A chip press: toggles the anchored popover; the kernel chip with exactly one kernel opens its details.
pub fn press_chip(s: &mut State, kind: Kind) {
    let open_same = s.resources.open && s.resources.anchored && s.resources.kind == kind;
    if kind == Kind::Kernels && !open_same && view_kernels(s).len() == 1 {
        open_chip(s, Kind::Kernels);
        toggle_expanded(s, 0);
        return;
    }
    toggle_chip(s, kind);
}

pub fn job_output<'a>(s: &'a State, id: &str) -> Option<&'a Result<String, String>> {
    s.resources.job_outputs.get(id)
}

/// The shell under the open details, and whether it is still running.
fn expanded_job(s: &State) -> Option<(String, bool)> {
    let (k, d, j, _) = lenses(s);
    let index = s.resources.expanded?;
    if index < k + d || index >= k + d + j { return None; }
    let jobs = view_jobs(s);
    let job = jobs.get(index - k - d)?;
    Some((job.get("id").and_then(Value::as_str)?.to_owned(), job_active(job)))
}

/// Read one shell's captured output. Core keeps the text behind `GET /api/bash/{id}`; the list
/// only carries its size, so the details fetch it on demand and refresh it while the shell runs.
fn load_job_output(s: &mut State, id: &str, refresh: bool) {
    if !refresh && s.resources.job_outputs.contains_key(id) { return; }
    if refresh && s.resources.job_output_at.get(id).is_some_and(|at| s.now - at < RELOAD) { return; }
    s.resources.job_output_at.insert(id.to_owned(), s.now);
    let key = id.to_owned();
    net::send(&s.handle, "GET", format!("/api/bash/{}", crate::panes::encode(id)), None, move |s: &mut State, r, _| {
        let value = match r {
            Ok(v) => Ok(v.get("output").and_then(Value::as_str).unwrap_or_default().to_owned()),
            Err(e) => Err(e),
        };
        s.resources.job_outputs.insert(key.clone(), value);
        s.model.bump();
    });
}

/// The browser tab under the expanded entry, when the expanded entry is a tab.
pub fn preview_id(s: &State) -> Option<String> {
    let (k, d, j, t) = lenses(s);
    let index = s.resources.expanded?;
    if index < k + d + j || index >= k + d + j + t { return None; }
    view_tabs(s).get(index - k - d - j).map(|x| x.id.clone())
}

pub fn shot<'a>(s: &'a State, id: &str) -> Option<&'a rune::Image> { s.resources.shots.get(id) }
pub fn shot_error<'a>(s: &'a State, id: &str) -> Option<&'a str> { s.resources.shot_errors.get(id).map(String::as_str) }

/// The tab selected in the list, for `f`/`x`.
pub fn selected_tab(s: &State) -> Option<String> {
    let (k, d, j, t) = lenses(s);
    let i = s.resources.selected;
    if i < k + d + j || i >= k + d + j + t { return None; }
    view_tabs(s).get(i - k - d - j).map(|x| x.id.clone())
}

/// The shell selected in the list, for `s`.
pub fn selected_job(s: &State) -> Option<(String, bool)> {
    let (k, d, j, _) = lenses(s);
    let i = s.resources.selected;
    if i < k + d || i >= k + d + j { return None; }
    let jobs = view_jobs(s);
    let job = jobs.get(i - k - d)?;
    Some((job.get("id").and_then(Value::as_str)?.to_owned(), job.get("status").and_then(Value::as_str) == Some("running")))
}

/// Bring a tab to the front (`POST …/front`); Core refuses while its browser is hidden.
pub fn front(s: &mut State, id: &str) {
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/front", crate::panes::encode(id)), Some(serde_json::json!({})), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Could not bring the browser tab to the front: {e}")); }
    });
}

/// Close an agent tab (`DELETE …`); Core's `browser.tabs` event refreshes the list.
pub fn close_tab(s: &mut State, id: &str) {
    let id = id.to_owned();
    net::send(&s.handle, "DELETE", format!("/api/browser/tabs/{}", crate::panes::encode(&id)), None, move |s: &mut State, r, _| {
        match r {
            Ok(_) => {
                if preview_id(s).as_deref() == Some(id.as_str()) { s.resources.expanded = None; }
                s.resources.tabs.retain(|t| t.id != id);
                s.resources.shots.remove(&id);
                s.resources.shot_errors.remove(&id);
                s.resources.pending.remove(&id);
                s.resources.inflight.remove(&id);
                s.resources.shot_at.remove(&id);
                clamp(s);
                s.model.bump();
            }
            Err(e) => s.notice = Some(format!("Could not close the browser tab: {e}")),
        }
    });
}

/// Stop a background shell (`DELETE /api/bash/{id}`; a finished job is unchanged).
pub fn stop_job(s: &mut State, id: &str) {
    net::send(&s.handle, "DELETE", format!("/api/bash/{}", crate::panes::encode(id)), None, |s: &mut State, r, _| {
        match r {
            Ok(_) => load(s),
            Err(e) => s.notice = Some(format!("Could not stop the shell: {e}")),
        }
    });
}

/// Reload while the session works or the list is open, and refresh an expanded tab's screenshot.
pub fn poll(s: &mut State) {
    let busy = s.model.selected().is_some_and(|id| s.model.busy(id));
    let panes = pane_tabs(s);
    if (busy || s.resources.open || !panes.is_empty()) && s.resources.last_load.is_none_or(|at| s.now - at >= RELOAD) { load(s); }
    if s.resources.open {
        if let Some(id) = preview_id(s) { refresh_shot(s, &id); }
        if let Some((id, true)) = expanded_job(s) { load_job_output(s, &id, true); }
    }
    // A screenshot remains the fallback until a live surface has its first frame.
    for id in panes {
        #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
        if s.live_browser.surface(&id).is_some() { continue; }
        ensure_shot(s, &id);
        refresh_shot(s, &id);
    }
}

/// The browser tabs shown in tab groups, so their panes keep loading while the tab is open.
fn pane_tabs(s: &State) -> Vec<String> {
    s.layout.groups.iter().flat_map(|g| &g.tabs)
        .filter_map(|t| match t { crate::layout::Tab::Browser(id) => Some(id.clone()), _ => None })
        .collect()
}

/// Keep a shown tab's screenshot fallback fresh (the browser window uses this while its live
/// surface has not received its first frame yet).
pub fn preview(s: &mut State, id: &str) {
    ensure_shot(s, id);
    refresh_shot(s, id);
}

fn ensure_shot(s: &mut State, id: &str) {
    if !s.resources.shot_at.contains_key(id) && !s.resources.inflight.contains(id) { request_shot(s, id); }
}

fn refresh_shot(s: &mut State, id: &str) {
    if s.resources.inflight.contains(id) { return; }
    if s.resources.shot_at.get(id).is_some_and(|at| s.now - at < PREVIEW) { return; }
    request_shot(s, id);
}

fn request_shot(s: &mut State, id: &str) {
    if !s.resources.inflight.insert(id.to_owned()) { return; }
    s.resources.shot_at.insert(id.to_owned(), s.now);
    s.resources.pending.insert(id.to_owned(), Vec::new());
    let (key, own) = (id.to_owned(), id.to_owned());
    let path = format!("/api/browser/tabs/{}/screenshot?t={}", crate::panes::encode(id), (s.now * 1000.0) as u64);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    net::open_stream(&s.handle, path, cancel, std::sync::Arc::new(move |s: &mut State, msg: net::StreamMsg, _: &mut Tx| match msg {
        net::StreamMsg::Data(chunk) => {
            if let Some(buf) = s.resources.pending.get_mut(&key) {
                if buf.len().saturating_add(chunk.len()) <= LIMIT { buf.extend(chunk); } else { s.resources.pending.remove(&key); }
            }
        }
        net::StreamMsg::End(error) => {
            s.resources.inflight.remove(&own);
            let bytes = s.resources.pending.remove(&own).unwrap_or_default();
            match error {
                Some(e) => { s.resources.shot_errors.insert(own.clone(), e); }
                None if !bytes.is_empty() => {
                    if let Some(cache) = &s.image_cache {
                        s.resources.shots.insert(own.clone(), cache.load(bytes));
                        s.resources.shot_errors.remove(&own);
                    }
                }
                None => { s.resources.shot_errors.insert(own.clone(), "no screenshot returned".into()); }
            }
            s.model.bump();
        }
        net::StreamMsg::Open { .. } => {}
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tabs() -> Value {
        json!({"tabs":[
            {"id":"t1","session":"s1","browser":"nexus","mode":"own","title":"Example","url":"https://example.com"},
            {"id":"t2","session":"s2","browser":"chrome","mode":"chrome","title":"","url":"https://chrome.test/","control":null},
            {"session":"s3","url":"https://no-id.test/"}
        ]})
    }

    #[test]
    fn tabs_parse_titles_urls_and_browsers() {
        let t = parse_tabs(&tabs());
        assert_eq!(t.len(), 2, "a tab without an id is skipped");
        assert_eq!(t[0].label(), "Example");
        assert_eq!(t[0].browser_label(), "Nexus browser");
        assert_eq!(t[1].label(), "https://chrome.test/");
        assert_eq!(t[1].browser_label(), "your Chrome");
        assert_eq!(parse_tabs(&json!({})).len(), 0);
    }

    #[test]
    fn a_session_tree_contains_its_children_but_not_another_root() {
        let mut m = Model::default();
        m.sessions.insert("s1".into(), crate::model::Session { id: "s1".into(), ..Default::default() });
        m.sessions.insert("s2".into(), crate::model::Session { id: "s2".into(), parent_id: Some("s1".into()), ..Default::default() });
        m.sessions.insert("s9".into(), crate::model::Session { id: "s9".into(), ..Default::default() });
        assert!(in_tree(&m, Some("s2"), "s1") && in_tree(&m, Some("s2"), "s2"));
        assert!(!in_tree(&m, Some("s2"), "s9"));
        assert!(!in_tree(&m, None, "s1"));
        assert_eq!(tree(&m, Some("s2")).len(), 2);
    }
}
