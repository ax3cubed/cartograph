//! Commit impact (XS-21): what one commit did to the links, the entrypoints, the contracts and the
//! files, and where it sits on its repo's first-parent line or on an open branch overlay.
//!
//! Nothing here is stored. A commit's links are the intervals that open or close at its step, read
//! off the generation's in-memory graph in one pass; its files are the `file_version` rows that
//! start or end at it, with line counts summed from the stored hunks (`hunk` is keyed by step, so
//! that is a range read). An entrypoint's reach is a walk over the links live at a step, so the
//! reach delta runs the same walk at the step and at the one before it, over the one shared graph;
//! only entrypoints that can reach the source of a link that changed are walked at all.
//!
//! The commit message and author are repo text: they are returned as text, never as markup.

use std::collections::{BTreeSet, HashMap};

use cartograph_api::types::{
    Commit, CommitContractVersion, CommitFile, CommitImpact, CrossServiceCounts,
    EntrypointReachDelta, FileChange, OverlayPosition, PathLinkChange,
};
use cartograph_core::{NodeId, RepoId};
use cartograph_store::rusqlite::{OptionalExtension, params};

use crate::adjacency::{Adjacency, Edge, NONE};
use crate::entrypoints::reached;
use crate::resolve::{hex, node_id};
use crate::{At, QueryError, Snapshot, rfc3339};

/// Files one commit lists.
const MAX_FILES: usize = 500;
/// Entrypoints one commit lists.
const MAX_ENTRYPOINTS: usize = 200;
/// Contract versions one commit lists.
const MAX_CONTRACTS: usize = 200;

/// Whether an edge joins two different services.
fn crosses(g: &Adjacency, e: &Edge) -> bool {
    let (a, b) = (g.service[e.src as usize], g.service[e.dst as usize]);
    a != NONE && b != NONE && a != b
}

/// Every node that can reach one of `targets` over edges live at `a` or at `b`, the targets
/// included: the only nodes whose own walk can differ between the two steps.
fn upstream(g: &Adjacency, targets: &[u32], a: Option<u32>, b: u32) -> Vec<bool> {
    let mut seen = vec![false; g.row.len()];
    let mut stack: Vec<u32> = Vec::new();
    for &t in targets {
        if !std::mem::replace(&mut seen[t as usize], true) {
            stack.push(t);
        }
    }
    while let Some(n) = stack.pop() {
        for e in g.inbound(n) {
            if (e.live(b) || a.is_some_and(|a| e.live(a)))
                && !std::mem::replace(&mut seen[e.src as usize], true)
            {
                stack.push(e.src);
            }
        }
    }
    seen
}

impl Snapshot<'_> {
    /// `GET …/commits/{sha}/impact`: the links the commit opened and closed (and how many join two
    /// services), the entrypoints whose reach differs from its first parent's with the size of the
    /// difference, the contract versions it created, the files it touched with their line counts,
    /// the commits either side of it on its repo's first-parent line, and what depends on the
    /// files whose links changed (over the links live just after it).
    ///
    /// A sha that belongs to an open branch overlay instead of the indexed branch answers with its
    /// place on the overlay and the links it opened and closed, by path.
    pub fn commit_impact(&self, sha: &str) -> Result<CommitImpact, QueryError> {
        let c = match self.commit_at(sha) {
            Ok(c) => c,
            Err(QueryError::NotFound { .. }) => {
                return match self.overlay_commit_impact(sha)? {
                    Some(o) => Ok(o),
                    None => Err(QueryError::NotFound {
                        what: "no indexed commit matches that sha".into(),
                        action: "pass a commit on the indexed branch or on an open overlay".into(),
                    }),
                };
            }
            Err(e) => return Err(e),
        };
        let seq = c.seq as u32;
        let commit = self.commit(seq)?;
        let g = self.adjacency()?;
        let repo = g.repo[seq as usize];
        let neighbour = |sql: &str| -> Result<Option<String>, QueryError> {
            Ok(self
                .conn()
                .prepare_cached(sql)?
                .query_row(params![repo, c.seq as i64], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
                .map(|s| hex(&s)))
        };
        let prev = neighbour(
            "SELECT sha FROM commits WHERE repo = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT 1",
        )?;
        let next =
            neighbour("SELECT sha FROM commits WHERE repo = ?1 AND seq > ?2 ORDER BY seq LIMIT 1")?;

        // Links: the intervals that open and close at this step.
        let added: Vec<&Edge> = g.edges.iter().filter(|e| e.from == seq).collect();
        let removed: Vec<&Edge> = g.edges.iter().filter(|e| e.to == seq).collect();
        let cross_service = CrossServiceCounts {
            added: added.iter().filter(|e| crosses(&g, e)).count() as u32,
            removed: removed.iter().filter(|e| crosses(&g, e)).count() as u32,
        };
        let mut touched: Vec<u32> = added.iter().chain(&removed).map(|e| e.src).collect();
        touched.sort_unstable();
        touched.dedup();

        let (mut entrypoints, mut truncated) = self.reach_deltas(&g, seq, &touched)?;
        let (files, cut) = self.commit_files(c.seq as i64)?;
        truncated |= cut;
        let walk = crate::traverse::dependents(&g, &touched, seq, 0.0);
        truncated |= walk.truncated;
        entrypoints.sort_by(|a, b| {
            (b.gained + b.lost, &a.label, &a.id).cmp(&(a.gained + a.lost, &b.label, &b.id))
        });
        if entrypoints.len() > MAX_ENTRYPOINTS {
            entrypoints.truncate(MAX_ENTRYPOINTS);
            truncated = true;
        }

        Ok(CommitImpact {
            commit,
            prev,
            next,
            overlay: None,
            added_links: added
                .iter()
                .map(|e| self.wire_link(&g, e))
                .collect::<Result<_, _>>()?,
            removed_links: removed
                .iter()
                .map(|e| self.wire_link(&g, e))
                .collect::<Result<_, _>>()?,
            cross_service,
            entrypoints,
            contracts: self.contracts_at(c.seq as i64)?,
            files,
            overlay_links: Vec::new(),
            affected: walk
                .nodes
                .iter()
                .map(|&n| NodeId(node_id(g.row[n as usize])))
                .collect(),
            truncated,
        })
    }

    /// The entrypoints whose reach at `seq` differs from the reach at the step before it, from two
    /// walks each over the shared graph. `touched` are the sources of the links that changed.
    fn reach_deltas(
        &self,
        g: &Adjacency,
        seq: u32,
        touched: &[u32],
    ) -> Result<(Vec<EntrypointReachDelta>, bool), QueryError> {
        let before = seq.checked_sub(1);
        let now = self.entry_rows(i64::from(seq), None)?;
        let was = match before {
            Some(b) => self.entry_rows(i64::from(b), None)?,
            None => Vec::new(),
        };
        let was_by_uid: HashMap<&str, &crate::entrypoints::Row> =
            was.iter().map(|r| (r.uid.as_str(), r)).collect();
        let now_uids: BTreeSet<&str> = now.iter().map(|r| r.uid.as_str()).collect();
        let can_differ = upstream(g, touched, before, seq);

        let mut out = Vec::new();
        let walk = |row: &crate::entrypoints::Row, at: u32| -> Vec<u32> {
            let Some(&i) = g.index.get(&row.node) else {
                return Vec::new();
            };
            let mut nodes = reached(g, i, at, 0).nodes;
            nodes.sort_unstable();
            nodes
        };
        let mut consider = |row: &crate::entrypoints::Row,
                            old: Option<&crate::entrypoints::Row>| {
            let new = now_uids.contains(row.uid.as_str()).then_some(row);
            // An entrypoint present at both steps and unable to reach a changed link stays put.
            let appeared_or_gone = old.is_none() || new.is_none();
            let near = g
                .index
                .get(&row.node)
                .is_some_and(|&i| can_differ[i as usize]);
            if !appeared_or_gone && !near {
                return;
            }
            let after = new.map(|r| walk(r, seq)).unwrap_or_default();
            let prior = match (old, before) {
                (Some(r), Some(b)) => walk(r, b),
                _ => Vec::new(),
            };
            let gained = sorted_minus(&after, &prior);
            let lost = sorted_minus(&prior, &after);
            if gained + lost == 0 {
                return;
            }
            out.push(EntrypointReachDelta {
                id: row.uid.clone(),
                kind: row.kind,
                label: row.name.clone(),
                node: NodeId(node_id(row.node)),
                before: prior.len() as u32,
                after: after.len() as u32,
                gained,
                lost,
            });
        };
        for row in &now {
            consider(row, was_by_uid.get(row.uid.as_str()).copied());
        }
        for row in &was {
            if !now_uids.contains(row.uid.as_str()) {
                consider(row, Some(row));
            }
        }
        Ok((out, false))
    }

    /// Contract versions created at step `seq`.
    fn contracts_at(&self, seq: i64) -> Result<Vec<CommitContractVersion>, QueryError> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT cv.contract, c.title, cv.n, cv.changes, cv.breaking_count, cv.summary
                 FROM contract_version cv JOIN contract c ON c.id = cv.contract
                 WHERE cv.seq = ?1 ORDER BY cv.contract, cv.n LIMIT ?2",
            )?
            .query_map(params![seq, MAX_CONTRACTS as i64], |r| {
                Ok(CommitContractVersion {
                    contract: format!("c{}", r.get::<_, i64>(0)?),
                    title: r.get(1)?,
                    n: r.get(2)?,
                    changes: r.get(3)?,
                    breaking_count: r.get(4)?,
                    summary: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The files a step touched, from the version rows that start or end at it, with the lines
    /// its hunks add and remove.
    fn commit_files(&self, seq: i64) -> Result<(Vec<CommitFile>, bool), QueryError> {
        let rows: Vec<(i64, bool, bool)> = self
            .conn()
            .prepare_cached(
                "SELECT file, coalesce(max(from_seq = ?1), 0), coalesce(max(to_seq = ?1), 0) FROM file_version
                 WHERE from_seq = ?1 OR to_seq = ?1 GROUP BY file ORDER BY file LIMIT ?2",
            )?
            .query_map(params![seq, MAX_FILES as i64 + 1], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let truncated = rows.len() > MAX_FILES;
        let mut files = Vec::new();
        for (file, opened, closed) in rows.into_iter().take(MAX_FILES) {
            let node: Option<i64> = self
                .conn()
                .prepare_cached("SELECT id FROM node WHERE file = ?1 AND kind = 'file'")?
                .query_row([file], |r| r.get(0))
                .optional()?;
            let Some(node) = node else { continue };
            let path: String = self
                .conn()
                .prepare_cached(
                    "SELECT path FROM file_path WHERE file = ?1 AND from_seq <= ?2
                     ORDER BY from_seq DESC LIMIT 1",
                )?
                .query_row(params![file, seq], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            let (added, removed, hunks): (i64, i64, i64) = self
                .conn()
                .prepare_cached(
                    "SELECT coalesce(sum(new_len), 0), coalesce(sum(old_len), 0), count(*)
                     FROM hunk WHERE seq = ?1 AND file_id = ?2",
                )?
                .query_row(params![seq, file], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            files.push(CommitFile {
                file: NodeId(node_id(node)),
                path,
                change: match (opened, closed) {
                    (true, false) => FileChange::Added,
                    (false, true) => FileChange::Deleted,
                    _ => FileChange::Modified,
                },
                added: added as u32,
                removed: removed as u32,
                counted: hunks > 0,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((files, truncated))
    }

    /// A commit of an open branch overlay: its place on the overlay and what it did to the links.
    fn overlay_commit_impact(&self, sha: &str) -> Result<Option<CommitImpact>, QueryError> {
        let At::Sha(prefix) = At::parse(sha)? else {
            return Ok(None);
        };
        // An overlay holds a pull request's commits: a scan of them is a few hundred rows.
        type Raw = (i64, i64, Vec<u8>, i64, String, String);
        let found: Option<Raw> = self
            .conn()
            .prepare_cached(
                "SELECT branch, n, sha, time, author, summary FROM overlay_commit
                 WHERE lower(hex(sha)) LIKE ?1 || '%' ORDER BY branch, n LIMIT 1",
            )?
            .query_row([&prefix], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .optional()?;
        let Some((branch, n, full, time, author, summary)) = found else {
            return Ok(None);
        };
        let (reference, base, base_seq, steps, repo): (String, Vec<u8>, i64, i64, String) = self
            .conn()
            .prepare_cached(
                "SELECT b.ref, b.base, b.base_seq, b.steps, r.name FROM branch b
                 JOIN repo r ON r.id = b.repo WHERE b.id = ?1",
            )?
            .query_row([branch], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        let at = |m: i64| -> Result<Option<String>, QueryError> {
            Ok(self
                .conn()
                .prepare_cached("SELECT sha FROM overlay_commit WHERE branch = ?1 AND n = ?2")?
                .query_row(params![branch, m], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
                .map(|s| hex(&s)))
        };
        let prev = if n <= 1 { Some(hex(&base)) } else { at(n - 1)? };
        let next = at(n + 1)?;
        // A link opens at step n when an opening row starts there or a hiding row ends there; it
        // closes when an opening row ends there or a hiding row starts there.
        let mut links = Vec::new();
        for (sql, opened) in [
            (
                "SELECT kind, src, dst FROM overlay_interval
                 WHERE branch = ?1 AND ((mask = 0 AND from_n = ?2) OR (mask = 1 AND to_n = ?2))",
                true,
            ),
            (
                "SELECT kind, src, dst FROM overlay_interval
                 WHERE branch = ?1 AND ((mask = 0 AND to_n = ?2) OR (mask = 1 AND from_n = ?2))",
                false,
            ),
        ] {
            let rows: Vec<PathLinkChange> = self
                .conn()
                .prepare_cached(sql)?
                .query_map(params![branch, n], |r| {
                    Ok(PathLinkChange {
                        kind: r.get(0)?,
                        src: r.get(1)?,
                        dst: r.get(2)?,
                        opened,
                    })
                })?
                .collect::<Result<_, _>>()?;
            links.extend(rows);
        }
        links.sort_by(|a, b| {
            (&a.src, &a.dst, &a.kind, !a.opened).cmp(&(&b.src, &b.dst, &b.kind, !b.opened))
        });
        links.truncate(2_000);
        Ok(Some(CommitImpact {
            commit: Commit {
                sha: hex(&full),
                // The step it would take after the base; it is not an indexed step.
                seq: (base_seq + n) as u64,
                date: rfc3339(time),
                author,
                repo: RepoId(repo),
                message: summary,
            },
            prev,
            next,
            overlay: Some(OverlayPosition {
                reference,
                n: n as u32,
                steps: steps as u32,
                base: hex(&base),
            }),
            added_links: Vec::new(),
            removed_links: Vec::new(),
            cross_service: CrossServiceCounts::default(),
            entrypoints: Vec::new(),
            contracts: Vec::new(),
            files: Vec::new(),
            overlay_links: links,
            affected: Vec::new(),
            truncated: false,
        }))
    }
}

/// How many of the sorted `a` are not in the sorted `b`.
fn sorted_minus(a: &[u32], b: &[u32]) -> u32 {
    let mut n = 0;
    let mut j = 0;
    for &x in a {
        while j < b.len() && b[j] < x {
            j += 1;
        }
        if j == b.len() || b[j] != x {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::sorted_minus;

    #[test]
    fn counts_what_is_in_one_sorted_list_and_not_the_other() {
        assert_eq!(sorted_minus(&[1, 2, 3, 7], &[2, 7, 9]), 2);
        assert_eq!(sorted_minus(&[], &[1]), 0);
        assert_eq!(sorted_minus(&[4, 5], &[]), 2);
    }
}
