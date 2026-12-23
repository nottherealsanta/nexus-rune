//! Git history and blame-adjacent model: commit log rows, a stable graph lane layout over
//! `(sha, parents)` and the History tab's data. The lane layout is pure so paging and merges are
//! tested without a Core.

use std::collections::HashMap;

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
