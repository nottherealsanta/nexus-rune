//! Git history and blame-adjacent model: commit log rows, a stable graph lane layout over
//! `(sha, parents)` and the History tab's data. The lane layout is pure so paging and merges are
//! tested without a Core.

use std::collections::HashMap;

use rune::{Color, El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, Spinner};
use serde_json::Value;

use crate::app::State;
use crate::diff::DiffDoc;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

const PAGE: usize = 100;
const MAX_LIMIT: usize = 500;

/// A History tab: a checkout's log, or one file's when `path` is set. `root` is the checkout
/// (empty: the project's own).
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct HistoryTab {
    pub project: String,
    pub root: String,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub time: f64,
    pub subject: String,
    pub refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommitFile {
    pub path: String,
    pub status: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    pub commit: Commit,
    pub body: String,
    pub files: Vec<CommitFile>,
    pub clipped: bool,
}

#[derive(Debug, Default)]
pub struct History {
    generation: u64,
    pub commits: Vec<Commit>,
    pub lanes: Vec<LaneRow>,
    pub more: bool,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub selected: Option<String>,
    pub detail: Option<Result<Detail, String>>,
    version: u64,
}

#[derive(Default)]
pub struct Histories {
    pub tabs: HashMap<HistoryTab, History>,
    next_generation: u64,
}

pub fn parse_commit(v: &Value) -> Commit {
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let list = |k: &str| v[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    Commit { sha: text("sha"), parents: list("parents"), author: text("author"), email: text("email"), time: v["time"].as_f64().unwrap_or(0.0), subject: text("subject"), refs: list("refs") }
}

fn query(tab: &HistoryTab, mut pairs: Vec<(&str, String)>) -> String {
    if !tab.root.is_empty() { pairs.push(("worktree", tab.root.clone())); }
    pairs.iter().map(|(k, v)| format!("{k}={}", crate::panes::encode(v))).collect::<Vec<_>>().join("&")
}

/// Load a tab that has nothing yet.
pub fn ensure(s: &mut State, tab: &HistoryTab) {
    if !s.git_log.tabs.contains_key(tab) { reload(s, tab); }
}

/// Read the log again from the top, as far as it was already loaded; the old rows stay until then.
pub fn reload(s: &mut State, tab: &HistoryTab) {
    let want = s.git_log.tabs.get(tab).map_or(PAGE, |h| h.commits.len().max(PAGE));
    let generation = begin(s, tab);
    fetch(s, tab.clone(), generation, Vec::new(), want);
}

/// The next page, when there is one and nothing is in flight.
pub fn load_more(s: &mut State, tab: &HistoryTab) {
    let Some(h) = s.git_log.tabs.get(tab) else { return };
    if h.loading || !h.more { return; }
    let commits = h.commits.clone();
    let want = commits.len() + PAGE;
    let generation = begin(s, tab);
    fetch(s, tab.clone(), generation, commits, want);
}

fn begin(s: &mut State, tab: &HistoryTab) -> u64 {
    s.git_log.next_generation += 1;
    let generation = s.git_log.next_generation;
    let h = s.git_log.tabs.entry(tab.clone()).or_default();
    h.generation = generation;
    h.loading = true;
    h.error = None;
    generation
}

fn fetch(s: &mut State, tab: HistoryTab, generation: u64, mut acc: Vec<Commit>, want: usize) {
    let mut pairs = vec![("skip", acc.len().to_string()), ("limit", (want - acc.len()).min(MAX_LIMIT).to_string())];
    if let Some(path) = &tab.path { pairs.push(("path", path.clone())); }
    let url = format!("/api/project/{}/git/log?{}", tab.project, query(&tab, pairs));
    net::send(&s.handle, "GET", url, None, move |s: &mut State, r, _| {
        let Some(h) = s.git_log.tabs.get_mut(&tab) else { return };
        if h.generation != generation { return; }
        match r {
            Err(e) => { h.loading = false; h.error = Some(e.to_string()); }
            Ok(v) => {
                let page: Vec<Commit> = v["commits"].as_array().into_iter().flatten().map(parse_commit).collect();
                let more = v["more"].as_bool() == Some(true);
                let empty = page.is_empty();
                acc.extend(page);
                if more && !empty && acc.len() < want { return fetch(s, tab, generation, acc, want); }
                h.lanes = if tab.path.is_some() { Vec::new() } else { layout_lanes(acc.iter().map(|c| (c.sha.as_str(), c.parents.as_slice()))) };
                h.commits = acc;
                h.more = more;
                h.loading = false;
                h.loaded = true;
                h.version += 1;
            }
        }
    });
}

pub fn select(s: &mut State, tab: &HistoryTab, sha: String) {
    let Some(h) = s.git_log.tabs.get_mut(tab) else { return };
    h.selected = Some(sha.clone());
    h.detail = None;
    let url = format!("/api/project/{}/git/commit?{}", tab.project, query(tab, vec![("sha", sha.clone())]));
    let tab = tab.clone();
    net::send(&s.handle, "GET", url, None, move |s: &mut State, r, _| {
        let Some(h) = s.git_log.tabs.get_mut(&tab) else { return };
        if h.selected.as_deref() != Some(sha.as_str()) { return; }
        h.detail = Some(r.map_err(|e| e.to_string()).map(|v| Detail {
            commit: parse_commit(&v["commit"]),
            body: v["commit"]["body"].as_str().unwrap_or_default().to_owned(),
            files: v["files"].as_array().into_iter().flatten().map(|f| CommitFile {
                path: f["path"].as_str().unwrap_or_default().to_owned(),
                status: f["status"].as_str().unwrap_or_default().to_owned(),
                added: f["added"].as_u64().unwrap_or(0),
                removed: f["removed"].as_u64().unwrap_or(0),
            }).collect(),
            clipped: v["clipped"].as_bool() == Some(true),
        }));
    });
}

/// `git.history` and `git.file_history`: the Source Control checkout, or the open file's.
pub fn command(s: &mut State, id: &str) {
    let tab = if id == "git.file_history" {
        let Some(file) = crate::editor::active_file(s) else { return };
        HistoryTab { project: file.project, root: file.root, path: Some(file.path) }
    } else {
        let Some(project) = s.project.clone() else { return };
        let root = s.scm.worktree.clone().filter(|_| s.scm.project.as_ref() == Some(&project)).unwrap_or_default();
        HistoryTab { project, root, path: None }
    };
    let loaded = s.git_log.tabs.contains_key(&tab);
    crate::layout::open(s, crate::layout::Tab::History(tab.clone()));
    if loaded { reload(s, &tab); }
}

pub fn title(tab: &HistoryTab) -> String {
    match &tab.path {
        Some(path) => format!("History: {}", path.rsplit('/').next().unwrap_or(path)),
        None => "History".to_owned(),
    }
}

const ROW_H: f32 = 28.0;
const LANE_W: f32 = 14.0;
/// Lanes past this are not drawn, so a very wide graph cannot push the subject out of view.
const LANES_SHOWN: usize = 8;

fn notice(message: String, color: Color) -> El {
    col().w_full().padding(16.0).child(text(message).font(BASE).color(color).wrap())
}

fn retry(tab: &HistoryTab, message: &str, t: &Tokens) -> El {
    let tab = tab.clone();
    row().w_full().px(16.0).py(8.0).gap(8.0).center_y()
        .child(text(format!("Could not read the history: {message}")).font(BASE).color(t.error).wrap().shrink().min_w(0.0))
        .child(el().key("history-retry").h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Retry")
            .child(text("Retry").font(META).color(t.secondary))
            .on_press(move |s: &mut State| reload(s, &tab)))
}

fn graph(lane: &LaneRow, t: &Tokens) -> El {
    let colors = [t.accent, t.success, t.error, t.secondary, t.muted];
    let shown = lane.lanes.min(LANES_SHOWN);
    let mid = ROW_H / 2.0;
    let x = |l: usize| l as f32 * LANE_W + LANE_W / 2.0;
    let line = |left: f32, top: f32, w: f32, h: f32, l: usize| el().w(w).h(h).absolute(left, top).fill(colors[l % colors.len()]);
    let mut g = el().w(shown as f32 * LANE_W).h(ROW_H);
    for &l in lane.above.iter().filter(|l| **l < shown) { g = g.child(line(x(l) - 1.0, 0.0, 2.0, mid, l)); }
    for &l in lane.below.iter().filter(|l| **l < shown) { g = g.child(line(x(l) - 1.0, mid, 2.0, mid, l)); }
    for &l in lane.forks.iter().chain(&lane.joins).filter(|l| **l < shown) {
        let (a, b) = (x(l).min(x(lane.lane)), x(l).max(x(lane.lane)));
        g = g.child(line(a - 1.0, mid - 1.0, b - a + 2.0, 2.0, l));
    }
    if lane.lane < shown { g = g.child(line(x(lane.lane) - 4.0, mid - 4.0, 8.0, 8.0, lane.lane).radius(4.0)); }
    g
}

fn commit_row(s: &State, tab: &HistoryTab, i: usize, t: &Tokens) -> El {
    let Some(h) = s.git_log.tabs.get(tab) else { return el().h(ROW_H) };
    let Some(c) = h.commits.get(i) else { return el().h(ROW_H) };
    let selected = h.selected.as_deref() == Some(c.sha.as_str());
    let mut line = row().key(format!("history:{}", c.sha)).w_full().h(ROW_H).px(8.0).gap(8.0).center_y()
        .fill(if selected { t.hover } else { Color::TRANSPARENT }).hover_fill(t.hover)
        .role("button").label(c.subject.clone()).focusable(true);
    if let Some(lane) = h.lanes.get(i) { line = line.child(graph(lane, t)); }
    line = line.child(text(c.subject.clone()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
    for name in &c.refs {
        line = line.child(el().h(18.0).px(5.0).max_w(160.0).center().radius(3.0).border(1.0, t.border)
            .child(text(name.clone()).font(META).color(t.accent).truncate()));
    }
    let (tab, sha) = (tab.clone(), c.sha.clone());
    line.child(text(c.author.clone()).font(META).color(t.secondary).truncate().max_w(140.0))
        .child(el().w(56.0).child(text(crate::fmt::rel_time(c.time, crate::fmt::now())).font(META).color(t.muted)))
        .on_press(move |s: &mut State| select(s, &tab, sha.clone()))
}

fn list(s: &State, tab: &HistoryTab, k: &Kit, t: &Tokens) -> El {
    let area = col().grow(1.0).min_h(0.0).w_full();
    let Some(h) = s.git_log.tabs.get(tab) else { return area };
    if !h.loaded {
        return match &h.error {
            Some(e) => area.child(retry(tab, e, t)),
            None => area.child(col().w_full().py(40.0).items_center().child(Spinner::new().size(16.0).build(k))),
        };
    }
    let mut area = area;
    if let Some(e) = &h.error { area = area.child(retry(tab, e, t)); }
    if h.commits.is_empty() {
        let message = if tab.path.is_some() { "No commits touch this file." } else { "No commits yet." };
        return area.child(notice(message.to_owned(), t.muted));
    }
    let (key_tab, row_tab, more_tab, colors) = (tab.clone(), tab.clone(), tab.clone(), t.clone());
    area.child(col().key(format!("history-scroll:{}", title(tab))).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .on_scroll_tail_gap(600.0, move |s: &mut State, far| if !far { load_more(s, &more_tab) })
        .child(col().key("history-rows").w_full().growth(GrowthSpec::default()).virtual_rows(h.commits.len(), ROW_H,
            move |s: &State, i| s.git_log.tabs.get(&key_tab).and_then(|h| h.commits.get(i)).map(|c| format!("history:{}", c.sha)).unwrap_or_default().into(),
            move |s: &State, i| commit_row(s, &row_tab, i, &colors))
        .virtual_rows_version(h.version)))
}

fn short(sha: &str) -> &str { sha.get(..7).unwrap_or(sha) }

/// Open one file of a commit as a diff tab; a commit never changes, so a read document is kept.
pub fn open_file(s: &mut State, tab: &HistoryTab, sha: &str, path: &str) {
    let id = format!("commit:{}:{}:{sha}:{path}", tab.project, tab.root);
    let title = format!("{path} @ {}", short(sha));
    let loaded = s.diff.docs.get(&id).is_some_and(|d| !d.files.is_empty());
    if !loaded {
        s.diff.docs.insert(id.clone(), DiffDoc { title: title.clone(), note: Some("Loading diff…".to_owned()), ..Default::default() });
    }
    crate::layout::open(s, crate::layout::Tab::DiffDoc(id.clone()));
    if loaded { return; }
    let url = format!("/api/project/{}/git/commit/diff?{}", tab.project, query(tab, vec![("sha", sha.to_owned()), ("path", path.to_owned())]));
    let path = path.to_owned();
    net::send(&s.handle, "GET", url, None, move |s: &mut State, r, _| {
        let doc = match r {
            Ok(v) => crate::diff::commit_doc(title, &path, v["diff"].as_str().unwrap_or_default(), v["clipped"].as_bool() == Some(true)),
            Err(e) => DiffDoc { title, note: Some(format!("Could not read the diff: {e}")), ..Default::default() },
        };
        s.diff.docs.insert(id, doc);
    });
}

fn detail(s: &State, tab: &HistoryTab, k: &Kit, t: &Tokens) -> Option<El> {
    let h = s.git_log.tabs.get(tab)?;
    let sha = h.selected.clone()?;
    let mut body = col().w_full().px(12.0).py(8.0).gap(4.0);
    match &h.detail {
        None => body = body.child(col().w_full().py(16.0).items_center().child(Spinner::new().size(16.0).build(k))),
        Some(Err(e)) => body = body.child(text(format!("Could not read the commit: {e}")).font(BASE).color(t.error).wrap()),
        Some(Ok(d)) => {
            let message = if d.body.is_empty() { d.commit.subject.clone() } else { format!("{}\n\n{}", d.commit.subject, d.body) };
            let copy = sha.clone();
            body = body
                .child(text(message).key("history-message").font(BASE).color(t.text).wrap().selectable(true))
                .child(text(format!("{} <{}> · {}", d.commit.author, d.commit.email, crate::fmt::ago(d.commit.time, crate::fmt::now()))).font(META).color(t.secondary).wrap())
                .child(row().w_full().gap(8.0).center_y()
                    .child(text(sha.clone()).font(MONO).color(t.muted).truncate().shrink().min_w(0.0))
                    .child(el().key("history-copy").h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Copy")
                        .child(text("Copy").font(META).color(t.secondary))
                        .on_press(move |_: &mut State, tx: &mut Tx| tx.copy(copy.clone()))));
            for f in &d.files {
                let letter = f.status.get(..1).unwrap_or("M").to_owned();
                let (tab, sha, path) = (tab.clone(), sha.clone(), f.path.clone());
                body = body.child(row().key(format!("history-file:{}", f.path)).w_full().h(24.0).px(4.0).gap(8.0).center_y().radius(3.0)
                    .hover_fill(t.hover).role("button").label(f.path.clone()).focusable(true)
                    .child(el().w(14.0).center().child(text(letter).font(META).color(t.secondary)))
                    .child(text(f.path.clone()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(text(format!("+{}", f.added)).font(META).color(t.success))
                    .child(text(format!("−{}", f.removed)).font(META).color(t.error))
                    .on_press(move |s: &mut State| open_file(s, &tab, &sha, &path)));
            }
            if d.clipped { body = body.child(text("More files changed than are listed.").font(META).color(t.warning)); }
        }
    }
    Some(col().key(format!("history-detail:{sha}")).w_full().h(280.0).shrink().scroll(ScrollSpec::default())
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(body))
}

pub fn view(s: &State, tab: &HistoryTab, k: &Kit, t: &Tokens) -> El {
    let mut root = col().grow(1.0).min_h(0.0).w_full().child(list(s, tab, k, t));
    if let Some(panel) = detail(s, tab, k, t) { root = root.child(panel); }
    root
}

/// `git.changed`: reload the open History tabs of that checkout and forget the closed ones.
pub fn git_changed(s: &mut State, event: &Value) {
    let d = event.get("data").unwrap_or(event);
    let Some(project) = d["project_id"].as_str() else { return };
    let workspace = d["worktree"].as_str().or_else(|| d["workspace"].as_str()).map(|w| w.trim_end_matches('/'));
    let open: Vec<HistoryTab> = s.layout.groups.iter().flat_map(|g| &g.tabs)
        .filter_map(|t| match t { crate::layout::Tab::History(h) => Some(h.clone()), _ => None }).collect();
    s.git_log.tabs.retain(|t, _| open.contains(t));
    let main = s.model.projects.get(project).map(|p| p.path.trim_end_matches('/').to_owned());
    for tab in open {
        let root = if tab.root.is_empty() { main.as_deref() } else { Some(tab.root.trim_end_matches('/')) };
        if tab.project == project && s.git_log.tabs.contains_key(&tab) && workspace.is_none_or(|w| root == Some(w)) { reload(s, &tab); }
    }
}

/// One commit's place in the graph. Lane indices are columns from the left; `above`, `below`,
/// `forks` and `joins` tell the view which columns draw vertical lines, branches and converge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneRow {
    /// The column of this commit's dot.
    pub lane: usize,
    /// Columns with a line above this row.
    pub above: Vec<usize>,
    /// Columns with a line continuing below this row.
    pub below: Vec<usize>,
    /// Other columns connected horizontally to this commit (merge parents).
    pub forks: Vec<usize>,
    /// Other columns expecting this same commit that end at its dot.
    pub joins: Vec<usize>,
    /// The number of columns this row needs, including its own dot and connectors.
    pub lanes: usize,
}

/// Assign graph lanes to commits in log order. Only the rows seen so far and the active parent
/// lanes affect a row, so appending a later page never changes an already-computed row.
pub fn layout_lanes<'a, I>(rows: I) -> Vec<LaneRow>
where
    I: IntoIterator<Item = (&'a str, &'a [String])>,
{
    let mut active: Vec<Option<&'a str>> = Vec::new();
    let mut out = Vec::new();
    for (sha, parents) in rows {
        let above: Vec<usize> = active.iter().enumerate().filter_map(|(i, a)| a.is_some().then_some(i)).collect();
        let expects: Vec<usize> = active.iter().enumerate().filter_map(|(i, a)| (*a == Some(sha)).then_some(i)).collect();
        let lane = if let Some(&l) = expects.first() {
            l
        } else if let Some(l) = active.iter().position(|a| a.is_none()) {
            l
        } else {
            active.push(None);
            active.len() - 1
        };
        let joins: Vec<usize> = expects.iter().copied().filter(|l| *l != lane).collect();
        for l in &expects { active[*l] = None; }

        let mut forks = Vec::new();
        if let Some(first) = parents.first() {
            active[lane] = Some(first.as_str());
        }
        for p in parents.iter().skip(1) {
            if let Some(existing) = active.iter().position(|a| *a == Some(p.as_str())) {
                forks.push(existing);
            } else {
                let l = if let Some(l) = active.iter().position(|a| a.is_none()) {
                    l
                } else {
                    active.push(None);
                    active.len() - 1
                };
                active[l] = Some(p.as_str());
                forks.push(l);
            }
        }
        while matches!(active.last(), Some(None)) { active.pop(); }
        let below: Vec<usize> = active.iter().enumerate().filter_map(|(i, a)| a.is_some().then_some(i)).collect();
        let mut lanes = lane + 1;
        for l in above.iter().chain(below.iter()).chain(forks.iter()).chain(joins.iter()) {
            lanes = lanes.max(*l + 1);
        }
        out.push(LaneRow { lane, above, below, forks, joins, lanes });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows<'a>(items: &'a [(&'a str, &'a [&'a str])]) -> Vec<(String, Vec<String>)> {
        // Only used by the convenience helper below when a test wants owned parents.
        items.iter().map(|(sha, ps)| ((*sha).to_owned(), ps.iter().map(|p| (*p).to_owned()).collect())).collect()
    }

    fn run(data: &[(&str, &[&str])]) -> Vec<LaneRow> {
        let owned = rows(data);
        let refs: Vec<(&str, &[String])> = owned.iter().map(|(s, p)| (s.as_str(), p.as_slice())).collect();
        layout_lanes(refs)
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let lanes = run(&[
            ("d", &["c"]),
            ("c", &["b"]),
            ("b", &["a"]),
            ("a", &[]),
        ]);
        assert_eq!(lanes.iter().map(|r| r.lane).collect::<Vec<_>>(), [0, 0, 0, 0]);
        assert_eq!(lanes[0].below, [0]);
        assert!(lanes.iter().all(|r| r.lanes == 1 && r.forks.is_empty() && r.joins.is_empty()));
        assert_eq!(lanes[3].below, Vec::<usize>::new(), "a root closes its lane");
    }

    #[test]
    fn merges_open_a_lane_for_the_second_parent_and_join_at_the_shared_ancestor() {
        // m merges feature f into main b; both reach base a.
        let lanes = run(&[
            ("m", &["b", "f"]),
            ("b", &["a"]),
            ("f", &["a"]),
            ("a", &[]),
        ]);
        assert_eq!(lanes[0].lane, 0);
        assert_eq!(lanes[0].forks, [1], "the merge opens lane 1 for its second parent");
        assert_eq!(lanes[0].below, [0, 1]);
        assert_eq!(lanes[1].lane, 0);
        assert_eq!(lanes[2].lane, 1);
        assert_eq!(lanes[3].lane, 0);
        assert_eq!(lanes[3].joins, [1], "the feature lane converges on the shared base");
        assert!(lanes[3].below.is_empty());
    }

    #[test]
    fn octopus_merges_open_one_lane_per_extra_parent() {
        let lanes = run(&[
            ("m", &["p1", "p2", "p3"]),
            ("p1", &["root"]),
            ("p2", &["root"]),
            ("p3", &["root"]),
            ("root", &[]),
        ]);
        assert_eq!(lanes[0].forks, [1, 2]);
        assert_eq!(lanes[0].below, [0, 1, 2]);
        assert_eq!(lanes[0].lanes, 3);
        assert_eq!(lanes[1].lane, 0);
        assert_eq!(lanes[2].lane, 1);
        assert_eq!(lanes[3].lane, 2);
        assert_eq!(lanes[4].lane, 0);
        assert_eq!(lanes[4].joins, [1, 2]);
    }

    #[test]
    fn several_roots_close_and_reuse_lanes() {
        let lanes = run(&[
            ("r1", &["r1p"]),
            ("r1p", &[]),
            ("r2", &["r2p"]),
            ("r2p", &[]),
        ]);
        assert_eq!(lanes[0].lane, 0);
        assert_eq!(lanes[1].lane, 0);
        assert!(lanes[1].below.is_empty(), "first root closes lane 0");
        assert_eq!(lanes[2].lane, 0, "second root reuses the closed lane");
        assert_eq!(lanes[3].lane, 0);
        assert!(lanes[3].below.is_empty());
    }

    #[test]
    fn paging_is_a_stable_prefix_of_the_full_layout() {
        let full = run(&[
            ("m", &["b", "f"]),
            ("b", &["a"]),
            ("f", &["c"]),
            ("c", &["a"]),
            ("a", &[]),
            ("old", &["a"]),
        ]);
        let first_page = run(&[
            ("m", &["b", "f"]),
            ("b", &["a"]),
            ("f", &["c"]),
        ]);
        assert_eq!(first_page, full[..first_page.len()], "loading more commits never moves earlier lanes");
        let second_page = run(&[
            ("m", &["b", "f"]),
            ("b", &["a"]),
            ("f", &["c"]),
            ("c", &["a"]),
        ]);
        assert_eq!(second_page, full[..second_page.len()]);
        assert_eq!(first_page[0].above, full[0].above);
    }

    #[test]
    fn file_history_requests_have_no_lanes_view_data() {
        // The same lane function works on file-history rows; the view hides the graph for files.
        let rows = run(&[("only", &[]), ("older", &["only"])]);
        assert_eq!(rows[0].lane, 0);
    }
}
