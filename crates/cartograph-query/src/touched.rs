//! Hunks to symbols, and symbol-level reach (XS-26): `commit_symbols(sha)`.
//!
//! The index keeps a commit's hunks (IDX-29) and each blob's definitions (XS-25). This module joins
//! them on request, so nothing is added to the index and a sync pays nothing: for every file a
//! commit changed, a hunk's old lines are looked up in the definitions of the blob before the
//! commit and its new lines in the blob after it, so a deletion maps to the symbol it removed from.
//! Each changed line is given to the innermost symbol that holds it, so a class is credited with
//! the lines outside its methods and a line is never counted twice.
//!
//! A file with no stored hunks is `unknown`: it can be unchanged text, binary, over the size cap
//! or indexed before hunks were kept. It is never reported as "touched no symbols".
//!
//! Reach is the callers of the touched symbols, resolved as XS-25 resolves a call (on request),
//! walked up to three calls away. A path is as sure as its weakest call, and a guessed call is
//! listed but not walked through. The answer is the same for any order of the hunks.

use std::collections::{BTreeMap, BTreeSet};

use cartograph_api::types::{
    AffectedSymbol, CommitSymbols, FileHunks, HunkRange, HunkStatus, SymbolChange, SymbolTotals,
    TouchedSymbol,
};
use cartograph_core::NodeId;
use cartograph_facts::symbols::{Def, FileSymbols, Level, SymId, World};
use cartograph_store::rusqlite::{OptionalExtension, params};

use crate::resolve::node_id;
use crate::symbols::{Loader, file_row, kind_of, level_of, symbol_id};
use crate::{QueryError, Snapshot};

/// Changed lines (both sides) past which a file's hunks are listed but not mapped (XS-26 security).
pub(crate) const MAX_CHANGED_LINES: u64 = 5_000;
/// Files one commit lists.
const MAX_FILES: usize = 500;
/// Calls between a touched symbol and the farthest caller listed.
const REACH_DEPTH: u32 = 3;
/// Callers listed.
const MAX_REACH: usize = 300;

/// One hunk, in git's numbers (see `cartograph_index::hunks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RawHunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
}

/// Lines added and removed inside one symbol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Lines {
    pub added: u32,
    pub removed: u32,
}

/// What a file's hunks touch: the descriptors each hunk reaches, and the lines each symbol got.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub hunks: BTreeMap<RawHunk, BTreeSet<String>>,
    pub symbols: BTreeMap<String, Lines>,
}

/// 1-based inclusive lines of a definition. A span that ends at column 0 stops the line before.
fn lines_of(d: &Def) -> (u32, u32) {
    let end = if d.span[3] == 0 && d.span[2] > d.span[0] {
        d.span[2] - 1
    } else {
        d.span[2]
    };
    (d.span[0], end)
}

/// The lines `start..start + len` split between the innermost definitions that hold them. Lines in
/// no definition are dropped.
fn attribute(defs: &[Def], start: u32, len: u32) -> BTreeMap<&str, u32> {
    let mut out = BTreeMap::new();
    if len == 0 {
        return out;
    }
    let end = start.saturating_add(len - 1);
    let mut cuts = BTreeSet::from([start, end.saturating_add(1)]);
    for d in defs {
        let (s, e) = lines_of(d);
        if e < start || s > end {
            continue;
        }
        if s > start {
            cuts.insert(s);
        }
        if e < end {
            cuts.insert(e + 1);
        }
    }
    let cuts: Vec<u32> = cuts.into_iter().collect();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1] - 1);
        let owner = defs
            .iter()
            .filter(|d| {
                let (s, e) = lines_of(d);
                s <= a && b <= e
            })
            .min_by_key(|d| (lines_of(d).1 - lines_of(d).0, d.span, &d.descriptor));
        if let Some(d) = owner {
            *out.entry(d.descriptor.as_str()).or_default() += b - a + 1;
        }
    }
    out
}

/// Map hunks to the symbols they touch: old lines against `old`, new lines against `new`.
pub(crate) fn map_hunks(old: &[Def], new: &[Def], hunks: &[RawHunk]) -> Mapped {
    let mut m = Mapped::default();
    // A set: a hunk listed twice counts once, and the order it comes in does not matter.
    for &h in hunks.iter().collect::<BTreeSet<_>>() {
        let removed = attribute(old, h.old_start, h.old_len);
        let added = attribute(new, h.new_start, h.new_len);
        let touched = m.hunks.entry(h).or_default();
        for (d, n) in removed {
            touched.insert(d.to_owned());
            m.symbols.entry(d.to_owned()).or_default().removed += n;
        }
        for (d, n) in added {
            touched.insert(d.to_owned());
            m.symbols.entry(d.to_owned()).or_default().added += n;
        }
    }
    m
}

fn weaker(a: Level, b: Level) -> Level {
    a.max(b)
}

impl Snapshot<'_> {
    fn defs_at(&self, file: i64, seq: i64, old: bool) -> Result<Vec<Def>, QueryError> {
        let column = if old { "to_seq" } else { "from_seq" };
        let blob: Option<Vec<u8>> = self
            .conn()
            .prepare_cached(&format!(
                "SELECT blob FROM file_version WHERE file = ?1 AND {column} = ?2 LIMIT 1"
            ))?
            .query_row(params![file, seq], |r| r.get(0))
            .optional()?;
        let Some(blob) = blob else {
            return Ok(Vec::new());
        };
        let payload: Option<Vec<u8>> = self
            .conn()
            .prepare_cached("SELECT payload FROM symbol_blob WHERE blob = ?1")?
            .query_row([&blob], |r| r.get(0))
            .optional()?;
        Ok(payload
            .and_then(|p| FileSymbols::decode(&p))
            .map(|s| s.defs)
            .unwrap_or_default())
    }

    fn raw_hunks(&self, seq: i64, file: i64) -> Result<Vec<RawHunk>, QueryError> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT old_start, old_len, new_start, new_len FROM hunk
                 WHERE seq = ?1 AND file_id = ?2 ORDER BY new_start, old_start",
            )?
            .query_map(params![seq, file], |r| {
                Ok(RawHunk {
                    old_start: r.get(0)?,
                    old_len: r.get(1)?,
                    new_start: r.get(2)?,
                    new_len: r.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// `commit_symbols(sha)`: the symbols a commit's hunks touch, file by file with the lines added
    /// and removed in each, and what calls them (up to three calls away), as exact, likely and
    /// guessed. The query XS-21's commit impact reads.
    pub fn commit_symbols(&self, sha: &str) -> Result<CommitSymbols, QueryError> {
        let c = self.commit_at(sha)?;
        let seq = c.seq as i64;
        let commit = self.commit(c.seq as u32)?;
        let mut truncated = false;

        let mut changed: Vec<i64> = self
            .conn()
            .prepare_cached(
                "SELECT DISTINCT file FROM file_version WHERE from_seq = ?1 OR to_seq = ?1
                 ORDER BY file LIMIT ?2",
            )?
            .query_map(params![seq, MAX_FILES as i64 + 1], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if changed.len() > MAX_FILES {
            changed.truncate(MAX_FILES);
            truncated = true;
        }

        let mut files = Vec::new();
        let mut unknown_files = 0;
        // The touched symbols: whether each is still there after the commit.
        let mut touched: BTreeMap<SymId, bool> = BTreeMap::new();
        for file in changed {
            let row: Option<i64> = self
                .conn()
                .prepare_cached("SELECT id FROM node WHERE file = ?1 AND kind = 'file'")?
                .query_row([file], |r| r.get(0))
                .optional()?;
            let Some(row) = row else { continue };
            let path: String = self
                .conn()
                .prepare_cached(
                    "SELECT path FROM file_path WHERE file = ?1 AND from_seq <= ?2
                     ORDER BY from_seq DESC LIMIT 1",
                )?
                .query_row(params![file, seq], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            let hunks = self.raw_hunks(seq, file)?;
            let mut entry = FileHunks {
                file: NodeId(node_id(row)),
                path,
                status: HunkStatus::Unknown,
                hunks: Vec::new(),
                symbols: Vec::new(),
            };
            if hunks.is_empty() {
                unknown_files += 1;
                files.push(entry);
                continue;
            }
            let size: u64 = hunks
                .iter()
                .map(|h| u64::from(h.old_len) + u64::from(h.new_len))
                .sum();
            let (old, new) = if size > MAX_CHANGED_LINES {
                entry.status = HunkStatus::TooLarge;
                (Vec::new(), Vec::new())
            } else {
                entry.status = HunkStatus::Mapped;
                (
                    self.defs_at(file, seq, true)?,
                    self.defs_at(file, seq, false)?,
                )
            };
            let mapped = map_hunks(&old, &new, &hunks);
            let id = |d: &str| NodeId(symbol_id(file, d));
            entry.hunks = hunks
                .iter()
                .map(|h| HunkRange {
                    old_start: h.old_start,
                    old_len: h.old_len,
                    new_start: h.new_start,
                    new_len: h.new_len,
                    symbols: mapped
                        .hunks
                        .get(h)
                        .map(|s| s.iter().map(|d| id(d)).collect())
                        .unwrap_or_default(),
                })
                .collect();
            let mut syms: Vec<(&Def, bool, bool, Lines)> = Vec::new();
            for (d, n) in &mapped.symbols {
                let in_new = new.iter().find(|x| &x.descriptor == d);
                let in_old = old.iter().find(|x| &x.descriptor == d);
                if let Some(def) = in_new.or(in_old) {
                    syms.push((def, in_old.is_some(), in_new.is_some(), *n));
                }
            }
            syms.sort_by_key(|(d, ..)| (d.span, d.descriptor.clone()));
            for (d, was, is, n) in syms {
                entry.symbols.push(TouchedSymbol {
                    symbol: id(&d.descriptor),
                    name: d.name.clone(),
                    kind: kind_of(d.kind),
                    change: match (was, is) {
                        (false, _) => SymbolChange::Added,
                        (_, false) => SymbolChange::Removed,
                        _ => SymbolChange::Modified,
                    },
                    added: n.added,
                    removed: n.removed,
                });
                touched.insert(
                    SymId {
                        file,
                        descriptor: d.descriptor.clone(),
                    },
                    is,
                );
            }
            files.push(entry);
        }

        let now = Loader::new(self, seq);
        let before = Loader::new(self, seq.saturating_sub(1));
        let (best, cut) = self.symbol_callers(&touched, &now, &before)?;
        truncated |= cut;

        let package = |f: i64| {
            now.file(f)
                .or_else(|| before.file(f))
                .and_then(|c| c.package)
        };
        let totals = |syms: &mut dyn Iterator<Item = &SymId>| {
            let (mut n, mut fs, mut sv) = (0, BTreeSet::new(), BTreeSet::new());
            for s in syms {
                n += 1;
                if fs.insert(s.file)
                    && let Some(p) = package(s.file)
                {
                    sv.insert(p);
                }
            }
            SymbolTotals {
                symbols: n,
                files: fs.len() as u32,
                services: sv.len() as u32,
            }
        };
        let touched_totals = totals(&mut touched.keys());
        let total = totals(&mut touched.keys().chain(best.keys()));

        let mut reach = Vec::new();
        for (s, hit) in &best {
            let Some(ctx) = now.file(s.file).or_else(|| before.file(s.file)) else {
                continue;
            };
            let (symbol, name) = if s.descriptor.is_empty() {
                let name = ctx.path.rsplit('/').next().unwrap_or(&ctx.path).to_owned();
                (node_id(file_row(self, s.file)?), name)
            } else {
                let name = ctx
                    .syms
                    .def(&s.descriptor)
                    .map_or_else(|| s.descriptor.clone(), |d| d.name.clone());
                (symbol_id(s.file, &s.descriptor), name)
            };
            reach.push((
                (hit.level, hit.depth, ctx.path.clone(), s.descriptor.clone()),
                AffectedSymbol {
                    symbol: NodeId(symbol),
                    name,
                    path: ctx.path.clone(),
                    level: level_of(hit.level),
                    depth: hit.depth,
                    via: NodeId(symbol_id(hit.via.file, &hit.via.descriptor)),
                },
            ));
        }
        reach.sort_by(|a, b| a.0.cmp(&b.0));
        let reach: Vec<AffectedSymbol> = reach.into_iter().map(|r| r.1).collect();

        let in_files: BTreeSet<i64> = touched.keys().chain(best.keys()).map(|s| s.file).collect();
        let entrypoints = self.entrypoints_in_files(seq, &in_files)?;

        Ok(CommitSymbols {
            commit,
            files,
            unknown_files,
            touched: touched_totals,
            reach,
            total,
            entrypoints,
            truncated,
        })
    }

    /// The callers of `touched`, up to [`REACH_DEPTH`] calls away: the best path to each. A symbol
    /// the commit removed is read as it was before it, and the walk goes on from its callers as
    /// they are after.
    fn symbol_callers(
        &self,
        touched: &BTreeMap<SymId, bool>,
        now: &Loader<'_, '_>,
        before: &Loader<'_, '_>,
    ) -> Result<(BTreeMap<SymId, Hit>, bool), QueryError> {
        let mut best: BTreeMap<SymId, Hit> = BTreeMap::new();
        let mut truncated = false;
        let mut frontier: Vec<(SymId, Level, bool)> = touched
            .iter()
            .map(|(s, alive)| (s.clone(), Level::Exact, !alive))
            .collect();
        for depth in 1..=REACH_DEPTH {
            let mut next: BTreeMap<SymId, Level> = BTreeMap::new();
            for (sym, path, old) in &frontier {
                if sym.descriptor.is_empty() {
                    continue;
                }
                let loader = if *old { before } else { now };
                let Some(ctx) = loader.file(sym.file) else {
                    continue;
                };
                let calls = loader.calls(&ctx, std::slice::from_ref(sym))?;
                truncated |= calls.truncated;
                for e in calls.callers.get(sym).into_iter().flatten() {
                    if touched.contains_key(&e.from) {
                        continue;
                    }
                    let level = weaker(*path, e.level);
                    if best.get(&e.from).is_some_and(|h| h.level <= level) {
                        continue;
                    }
                    if best.len() >= MAX_REACH && !best.contains_key(&e.from) {
                        truncated = true;
                        continue;
                    }
                    best.insert(
                        e.from.clone(),
                        Hit {
                            level,
                            depth,
                            via: sym.clone(),
                        },
                    );
                    if level != Level::Guessed {
                        let l = next.entry(e.from.clone()).or_insert(level);
                        *l = (*l).min(level);
                    }
                }
            }
            frontier = next.into_iter().map(|(s, l)| (s, l, false)).collect();
        }
        Ok((best, truncated))
    }
}

/// The best way found to reach a caller.
pub(crate) struct Hit {
    level: Level,
    depth: u32,
    via: SymId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use cartograph_facts::symbols::DefKind;
    use proptest::prelude::*;

    fn def(descriptor: &str, s: u32, e: u32) -> Def {
        Def {
            name: descriptor.trim_end_matches(['.', '#', '(', ')']).to_owned(),
            kind: DefKind::Function,
            container: None,
            exported: false,
            span: [s, 0, e, 1],
            sig: String::new(),
            descriptor: descriptor.to_owned(),
        }
    }

    fn h(old_start: u32, old_len: u32, new_start: u32, new_len: u32) -> RawHunk {
        RawHunk {
            old_start,
            old_len,
            new_start,
            new_len,
        }
    }

    #[test]
    fn a_deletion_only_hunk_maps_to_the_symbol_it_removed_from() {
        // Before: a() at 1-3, b() at 5-9. After: b() deleted, so a() is all that is left.
        let old = [def("a().", 1, 3), def("b().", 5, 9)];
        let new = [def("a().", 1, 3)];
        // `@@ -5,5 +4,0 @@`: old lines 5-9 gone, nothing added.
        let m = map_hunks(&old, &new, &[h(5, 5, 4, 0)]);
        assert_eq!(m.symbols.len(), 1);
        assert_eq!(
            m.symbols["b()."],
            Lines {
                added: 0,
                removed: 5
            }
        );
        assert!(m.hunks[&h(5, 5, 4, 0)].contains("b()."));
        // One body line deleted from a function that stays is a removal inside it.
        let m = map_hunks(&old, &old, &[h(2, 1, 1, 0)]);
        assert_eq!(m.symbols["a()."].removed, 1);
    }

    #[test]
    fn lines_go_to_the_innermost_symbol() {
        // Class at 1-10 holding a method at 3-5.
        let defs = [def("C#", 1, 10), def("C#m().", 3, 5)];
        let m = map_hunks(&defs, &defs, &[h(1, 0, 2, 8)]);
        assert_eq!(m.symbols["C#m()."].added, 3);
        assert_eq!(m.symbols["C#"].added, 5);
        // A pure insertion between two functions touches neither.
        let two = [def("a().", 1, 3), def("b().", 5, 7)];
        assert!(map_hunks(&two, &two, &[h(3, 0, 4, 1)]).symbols.is_empty());
    }

    fn defs_strategy() -> impl Strategy<Value = Vec<Def>> {
        // Nested or disjoint spans on lines 1..60, with unique descriptors.
        proptest::collection::vec((1u32..60, 0u32..20), 0..8).prop_map(|v| {
            v.into_iter()
                .enumerate()
                .map(|(i, (s, n))| def(&format!("f{i}()."), s, s + n))
                .collect()
        })
    }

    fn hunks_strategy() -> impl Strategy<Value = Vec<RawHunk>> {
        proptest::collection::vec((0u32..60, 0u32..12, 0u32..60, 0u32..12), 0..10)
            .prop_map(|v| v.into_iter().map(|(a, b, c, d)| h(a, b, c, d)).collect())
    }

    proptest! {
        #[test]
        fn the_mapping_does_not_depend_on_the_order_of_the_hunks(
            old in defs_strategy(),
            new in defs_strategy(),
            hunks in hunks_strategy(),
            seed in any::<u64>(),
        ) {
            let mut shuffled = hunks.clone();
            // A deterministic shuffle from the seed.
            let mut x = seed | 1;
            for i in (1..shuffled.len()).rev() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                shuffled.swap(i, (x % (i as u64 + 1)) as usize);
            }
            let (mut old2, mut new2) = (old.clone(), new.clone());
            old2.reverse();
            new2.reverse();
            prop_assert_eq!(map_hunks(&old, &new, &hunks), map_hunks(&old2, &new2, &shuffled));
        }

        #[test]
        fn a_changed_line_is_given_to_at_most_one_symbol(
            defs in defs_strategy(),
            hunks in hunks_strategy(),
        ) {
            let m = map_hunks(&defs, &defs, &hunks);
            let set: BTreeSet<_> = hunks.iter().collect();
            let added: u32 = m.symbols.values().map(|l| l.added).sum();
            let removed: u32 = m.symbols.values().map(|l| l.removed).sum();
            prop_assert!(added <= set.iter().map(|h| h.new_len).sum::<u32>());
            prop_assert!(removed <= set.iter().map(|h| h.old_len).sum::<u32>());
        }
    }
}
