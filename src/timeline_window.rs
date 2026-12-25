//! Windowed timeline rows: only the rows near the viewport are built and mounted. Rune's virtual
//! row list keeps the exact extent of the rows out of the window (measured once mounted, estimated
//! before that), scroll anchoring, jump-to-row targets and the measured heights across commits.
//!
//! Settled rows (everything but a reply still streaming in) are cached by their version, so a
//! token delta rebuilds only the trailing live row instead of the whole conversation's rows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{El, GrowthSpec, VirtualFill, col, el};

use crate::rows::Row;

/// One timeline row with the space above it and the estimate used until it is measured.
#[derive(Clone)]
pub struct Entry {
    pub key: String,
    pub row: Rc<Row>,
    /// Points of space above the row (gaps between rows and the answer gap).
    pub space: f32,
    /// First row of the timeline.
    #[allow(dead_code)]
    pub first: bool,
    /// Height estimate in points, space included, until the row mounts and measures.
    pub estimate: f32,
}

impl Entry {
    pub fn new(row: Row, space: f32, first: bool) -> Entry {
        let estimate = space + estimate(&row);
        Entry { key: row.key().to_owned(), row: Rc::new(row), space, first, estimate }
    }
}

/// A naive height for a row that has not been mounted yet. Only the scrollbar and jump targets
/// depend on it until the row is measured.
pub fn estimate(row: &Row) -> f32 {
    match row {
        Row::User { .. } | Row::Pending { .. } => 96.0,
        Row::Text { text, .. } => (text.len() as f32 / 2.6).clamp(48.0, 900.0) + 32.0,
        Row::Activity { .. } => 36.0,
        Row::Child { .. } => 56.0,
        Row::Thought(_) => 34.0,
        Row::Footer { .. } => 28.0,
        Row::Older { .. } | Row::Divider { .. } => 36.0,
        Row::Notice { .. } | Row::Diag { .. } | Row::Compacting { .. } => 64.0,
        Row::Handoff { .. } => 120.0,
    }
}

/// Rows mounted at most, fully, without windowing: short timelines behave exactly as before.
pub const KEEP_MOUNTED: usize = 24;

thread_local! {
    static SETTLED: RefCell<HashMap<(u64, String), (u64, Rc<Vec<Entry>>)>> = RefCell::new(HashMap::new());
}

/// The settled entries of the timeline `scope` for `version`, built by `build` only on a miss.
pub fn settled(scope: &str, version: u64, build: impl FnOnce() -> Vec<Entry>) -> Rc<Vec<Entry>> {
    let key = (rune::current_runtime_id(), scope.to_owned());
    let hit = SETTLED.with_borrow(|all| all.get(&key).filter(|(v, _)| *v == version).map(|(_, e)| e.clone()));
    if let Some(entries) = hit { return entries; }
    let entries = Rc::new(build());
    SETTLED.with_borrow_mut(|all| {
        if all.len() >= 16 && !all.contains_key(&key) { all.clear(); }
        all.insert(key, (version, entries.clone()));
    });
    entries
}

/// The entries to mount: the settled ones, followed by the live reply still streaming in. When a
/// live row could join the last settled group, the whole list is rebuilt so the grouping matches a
/// full rebuild exactly.
pub fn with_live(settled: Rc<Vec<Entry>>, live: Vec<Row>, space: f32, answer_extra: f32, full: impl FnOnce() -> Vec<Entry>) -> Rc<Vec<Entry>> {
    if live.is_empty() { return settled; }
    let groupable = |r: &Row| matches!(r, Row::Activity { .. } | Row::Thought(_));
    if settled.last().is_some_and(|e| groupable(&e.row)) && live.first().is_some_and(groupable) {
        let mut entries = full();
        // The rebuilt list carries the live rows too, so skip the append below.
        return Rc::new(std::mem::take(&mut entries));
    }
    let mut entries = Vec::with_capacity(settled.len() + live.len());
    entries.extend(settled.iter().cloned());
    let mut after_work = settled.last().is_some_and(|e| matches!(*e.row, Row::Activity { .. } | Row::Child { .. }));
    for row in live {
        let extra = if after_work && matches!(row, Row::Text { .. }) { answer_extra } else { 0.0 };
        after_work = matches!(row, Row::Activity { .. } | Row::Child { .. });
        let first = entries.is_empty();
        entries.push(Entry::new(row, space + extra, first));
    }
    Rc::new(entries)
}

/// Build the virtual list of `entries`. `render` runs only for the rows in the mounted window and
/// must be a pure function of the state and the entry (its `memo`s keep unchanged rows).
pub fn list<S: 'static>(key: &'static str, entries: Rc<Vec<Entry>>, render: impl Fn(&S, &Entry) -> El + 'static) -> El {
    if entries.is_empty() { return col().key(key).w_full(); }
    let estimates: Rc<Vec<f32>> = Rc::new(entries.iter().map(|e| e.estimate).collect());
    let keys = entries.clone();
    let ests = estimates.clone();
    let build = Rc::new(render);
    let build_row = build.clone();
    let count = entries.len();
    col().key(key).w_full().growth(GrowthSpec::default())
        .virtual_rows_key_with(count, 96.0,
            move |_: &S, i, emit| { if let Some(e) = keys.get(i) { emit(&e.key); } },
            move |s: &S, i| item(s, &build_row, &entries[i]))
        .virtual_row_estimates(move |_: &S, i| ests.get(i).copied())
        .virtual_overscan(0.75, 0.35)
        .virtual_fill(VirtualFill::Budgeted)
        .virtual_keep_mounted_up_to(KEEP_MOUNTED)
}

fn item<S>(s: &S, render: &Rc<impl Fn(&S, &Entry) -> El + 'static>, entry: &Entry) -> El {
    let mut wrapper = col().w_full();
    if entry.space > 0.0 {
        wrapper = wrapper.child(el().key(format!("space:{}", entry.key)).w_full().h(entry.space));
    }
    wrapper.child(render(s, entry))
}
