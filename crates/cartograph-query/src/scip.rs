//! SCIP out, and SCIP in the call resolution (XS-27).
//!
//! `export` writes the index as a SCIP file, one document at a time: the definitions the symbols
//! adapters found, the calls the resolver ties to a definition for certain, and whatever imported
//! SCIP facts the files carry. `upgrade` is the other direction: a call whose reference an
//! imported SCIP index resolves to a definition is exact, whatever the tree-sitter resolution
//! said. `call_edges` is the resolver's side of the agreement check against scip-typescript.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::time::Duration;

use cartograph_facts::scip::{
    self, CallKey, DEFINITION, DocFacts, IMPORT, Occ, last_descriptor, short_name, within,
    zero_based,
};
use cartograph_facts::symbols::{Edge, FileCtx, Level, Role, SymId, World, manager};
use cartograph_store::rusqlite::{self, OptionalExtension, params};

use crate::symbols::Loader;
use crate::{At, Limits, QueryError, Snapshot, Store};

/// Files per snapshot: a snapshot has a deadline, and a big repo takes many of them.
const BATCH: usize = 250;

fn live(col: &str) -> String {
    format!("{col}from_seq <= ?2 AND ({col}to_seq IS NULL OR {col}to_seq > ?2)")
}

/// The SCIP facts a blob carries from every imported tool, as one set.
fn scip_facts(c: &rusqlite::Connection, blob: &[u8]) -> rusqlite::Result<DocFacts> {
    let mut st = c.prepare_cached(
        "SELECT pl.payload FROM fact f JOIN extractor e ON e.id = f.extractor
         JOIN fact_payload pl ON pl.id = f.payload_id
         WHERE f.blob = ?1 AND e.name LIKE 'scip:%' ORDER BY e.name",
    )?;
    let mut all = DocFacts::default();
    for p in st.query_map([blob], |r| r.get::<_, Vec<u8>>(0))? {
        if let Some(d) = DocFacts::decode(&p?) {
            all.occs.extend(d.occs);
            all.infos.extend(d.infos);
        }
    }
    Ok(DocFacts::new(all.occs, all.infos))
}

fn blob_of(c: &rusqlite::Connection, file: i64, seq: i64) -> rusqlite::Result<Option<Vec<u8>>> {
    c.prepare_cached(&format!(
        "SELECT blob FROM file_version WHERE file = ?1 AND {} LIMIT 1",
        live("")
    ))?
    .query_row(params![file, seq], |r| r.get(0))
    .optional()
}

/// The calls of a file with the ones an imported SCIP index resolves made exact: the occurrence
/// that references the called name inside the call's span names a symbol, `scip_def` says where
/// that symbol is defined, and the definition of the resolver that holds that place is the target.
pub(crate) fn upgrade(loader: &Loader<'_, '_>, f: &FileCtx, edges: Vec<Edge>) -> Vec<Edge> {
    if edges.iter().all(|e| e.level == Level::Exact) {
        return edges;
    }
    let found = (|| -> rusqlite::Result<BTreeMap<(SymId, [u32; 4]), SymId>> {
        let c = loader.snap.conn();
        let mut out = BTreeMap::new();
        let Some(blob) = blob_of(c, f.id, loader.seq)? else {
            return Ok(out);
        };
        let facts = scip_facts(c, &blob)?;
        if facts.occs.is_empty() {
            return Ok(out);
        }
        for e in edges.iter().filter(|e| e.level != Level::Exact) {
            let Some(r) = f
                .syms
                .refs
                .iter()
                .find(|r| r.span == e.at && matches!(r.role, Role::Call | Role::New))
            else {
                continue;
            };
            let at = zero_based(e.at);
            let hit = facts
                .occs
                .iter()
                .filter(|o| o.roles & (DEFINITION | IMPORT) == 0 && within(at, o.range))
                .filter(|o| last_descriptor(&o.symbol).is_some_and(|(n, _)| n == r.name))
                .min_by_key(|o| o.range);
            let Some(hit) = hit else { continue };
            let defs: Vec<(Vec<u8>, u32, u32)> = c
                .prepare_cached(
                    "SELECT blob, line, col FROM scip_def WHERE symbol = ?1 ORDER BY blob LIMIT 4",
                )?
                .query_map([&hit.symbol], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<_, _>>()?;
            'defs: for (dblob, line, col) in defs {
                let files: Vec<i64> = c
                    .prepare_cached(&format!(
                        "SELECT file FROM file_version WHERE blob = ?1 AND {} ORDER BY file LIMIT 4",
                        live("")
                    ))?
                    .query_map(params![dblob, loader.seq], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for file in files {
                    let Some(ctx) = loader.file(file) else {
                        continue;
                    };
                    let place = [line, col, line, col];
                    let def = ctx
                        .syms
                        .defs
                        .iter()
                        .filter(|d| within(zero_based(d.span), place))
                        .min_by_key(|d| {
                            let s = zero_based(d.span);
                            (s[2] - s[0], s[3] as i64 - s[1] as i64)
                        });
                    if let Some(d) = def {
                        out.insert(
                            (e.from.clone(), e.at),
                            SymId {
                                file,
                                descriptor: d.descriptor.clone(),
                            },
                        );
                        break 'defs;
                    }
                }
            }
        }
        Ok(out)
    })()
    .unwrap_or_default();
    if found.is_empty() {
        return edges;
    }
    let mut out: BTreeSet<Edge> = BTreeSet::new();
    for e in edges {
        match found.get(&(e.from.clone(), e.at)) {
            Some(to) => out.insert(Edge {
                to: to.clone(),
                level: Level::Exact,
                ..e
            }),
            None => out.insert(e),
        };
    }
    out.into_iter().collect()
}

/// The size of an export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exported {
    pub documents: u64,
    pub occurrences: u64,
    pub bytes: u64,
}

/// What `export` needs of a file: where it is and what it holds.
struct Item {
    file: i64,
    path: String,
    blob: Vec<u8>,
}

impl Store {
    fn export_snapshot(&self, deadline: Duration) -> Result<Snapshot<'_>, QueryError> {
        self.snapshot(Limits {
            deadline,
            ..Limits::default()
        })
    }

    /// The live files of a repo at `at`, by path.
    fn files_at(&self, repo: &str, at: &At) -> Result<(i64, Vec<Item>), QueryError> {
        let snap = self.export_snapshot(Duration::from_secs(25))?;
        let (c, _) = snap.step(at)?;
        let seq = c.seq as i64;
        let conn = snap.conn();
        let repo_id: i64 = conn
            .query_row(
                "SELECT id FROM repo WHERE name = ?1 AND removed = 0",
                [repo],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| QueryError::NotFound {
                what: format!("no repo named {repo}"),
                action: "run `cartograph status` to see the repos of this workspace".into(),
            })?;
        let mut st = conn.prepare(&format!(
            "SELECT f.id, fp.path, fv.blob FROM file f
               JOIN file_path fp ON fp.file = f.id AND {}
               JOIN file_version fv ON fv.file = f.id AND {}
             WHERE f.repo = ?1 ORDER BY fp.path",
            live("fp."),
            live("fv.")
        ))?;
        let items = st
            .query_map(params![repo_id, seq], |r| {
                Ok(Item {
                    file: r.get(0)?,
                    path: r.get(1)?,
                    blob: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok((seq, items))
    }

    /// Writes the repo's index at `at` as a SCIP file, a document at a time.
    pub fn scip_export(
        &self,
        repo: &str,
        at: &At,
        out: &mut dyn Write,
    ) -> Result<Exported, QueryError> {
        let io = |e: std::io::Error| QueryError::Unavailable {
            why: format!("writing the file failed: {e}"),
            action: "check the output path and the free space".into(),
        };
        let (seq, items) = self.files_at(repo, at)?;
        let mut total = Exported::default();
        let head = scip::field(1, &scip::metadata());
        out.write_all(&head).map_err(io)?;
        total.bytes += head.len() as u64;
        for batch in items.chunks(BATCH) {
            let snap = self.export_snapshot(Duration::from_secs(25))?;
            let loader = Loader::new(&snap, seq);
            for item in batch {
                let Some(facts) = snap.file_facts(&loader, item)? else {
                    continue;
                };
                let doc = scip::document(&item.path, &facts);
                let bytes = scip::field(2, &doc);
                out.write_all(&bytes).map_err(io)?;
                total.documents += 1;
                total.occurrences += facts.occs.len() as u64;
                total.bytes += bytes.len() as u64;
            }
        }
        out.flush().map_err(io)?;
        Ok(total)
    }

    /// The calls between the live files of a repo at `at` as the resolver finds them (with
    /// imported SCIP applied), restricted to calls of functions and methods, which is what
    /// [`scip::scip_call_edges`] counts. Guessed calls are left out unless asked for.
    pub fn scip_call_edges(
        &self,
        repo: &str,
        at: &At,
        guessed: bool,
    ) -> Result<BTreeSet<CallKey>, QueryError> {
        let (seq, items) = self.files_at(repo, at)?;
        let mut out = BTreeSet::new();
        for batch in items.chunks(BATCH) {
            let snap = self.export_snapshot(Duration::from_secs(25))?;
            let loader = Loader::new(&snap, seq);
            for item in batch {
                let Some(ctx) = loader.file(item.file) else {
                    continue;
                };
                for e in loader.edges(&ctx).iter() {
                    if e.level == Level::Guessed && !guessed {
                        continue;
                    }
                    if !e.to.descriptor.ends_with(").") {
                        continue;
                    }
                    let Some(to) = loader.file(e.to.file) else {
                        continue;
                    };
                    out.insert(CallKey {
                        from_path: ctx.path.clone(),
                        from: short_name(&e.from.descriptor),
                        to_path: to.path.clone(),
                        to: short_name(&e.to.descriptor),
                    });
                }
            }
        }
        Ok(out)
    }
}

impl Snapshot<'_> {
    /// A file's document: the definitions of its own symbols, the calls resolved exactly, and the
    /// imported SCIP facts. None when it holds nothing.
    fn file_facts(
        &self,
        loader: &Loader<'_, '_>,
        item: &Item,
    ) -> Result<Option<DocFacts>, QueryError> {
        let imported = scip_facts(self.conn(), &item.blob)?;
        let Some(ctx) = loader.file(item.file) else {
            return Ok(non_empty(imported));
        };
        let (package, first) = self.naming(&ctx)?;
        let mgr = manager(&ctx.path);
        let name = |descriptor: &str| scip::symbol(mgr, &package, &first, descriptor);
        let mut facts = scip::own_definitions(&ctx.syms, &name);
        let mut occs: Vec<Occ> = std::mem::take(&mut facts.occs);
        // A call tied to a definition for certain is a reference to that definition's symbol.
        for e in loader
            .edges(&ctx)
            .iter()
            .filter(|e| e.level == Level::Exact)
        {
            let Some(to) = loader.file(e.to.file) else {
                continue;
            };
            let (tp, tf) = self.naming(&to)?;
            let Some(symbol) = scip::symbol(manager(&to.path), &tp, &tf, &e.to.descriptor) else {
                continue;
            };
            let z = zero_based(e.at);
            let len = short_name(&e.to.descriptor).chars().count() as u32;
            occs.push(Occ {
                symbol,
                range: [z[0], z[1], z[0], z[1] + len],
                roles: 0,
                enclosing: None,
            });
        }
        occs.extend(imported.occs);
        let mut infos = facts.infos;
        infos.extend(imported.infos);
        Ok(non_empty(DocFacts::new(occs, infos)))
    }
}

fn non_empty(d: DocFacts) -> Option<DocFacts> {
    (!d.is_empty()).then_some(d)
}
