//! Symbols and their calls (XS-25): `symbols_in(file, at)` and `symbol_neighbors(id, at)`.
//!
//! The index keeps the definitions and references of every blob (`symbol_blob`), not the calls. A
//! call is resolved here, when a view asks, from the blob a file had at `at`, the import links live
//! at `at` and the reverse index of names, by [`cartograph_facts::symbols`]. The answer for a date
//! is therefore the answer the code of that date gives, with no replay of calls.
//!
//! A symbol's id is `s<file lineage>~<descriptor>`: the lineage survives a rename, so a moved file
//! keeps its symbols and their ids. The descriptor is percent-encoded where the path needs it, and
//! read leniently (a client that decoded it already is understood).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use cartograph_api::types::{
    CalledSymbol, ConfidenceLevel, FileGroup, Node, NodeKind, SearchKind, SearchResult,
    SymbolCalls, SymbolEntry, SymbolKind,
};
use cartograph_core::NodeId;
use cartograph_facts::symbols::{
    DefKind, Edge, FileCtx, FileSymbols, Level, MAX_GUESS, SymId, World, edges_of, manager, moniker,
};
use cartograph_store::rusqlite::{self, OptionalExtension, params};

use crate::detail::lang;
use crate::resolve::node_id;
use crate::{At, QueryError, Snapshot};

/// Files read to find the callers of a symbol. A name used in more files than this is cut, and the
/// answer says so.
const MAX_CALLER_FILES: usize = 500;
/// The files of each side that list their symbols.
const EXPANDED: usize = 3;

/// The id of a symbol.
pub fn symbol_id(file: i64, descriptor: &str) -> String {
    let mut out = format!("s{file}~");
    for b in descriptor.bytes() {
        if b.is_ascii_alphanumeric() || b"_.()+-$".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The lineage and descriptor an id names.
fn parse_id(id: &str) -> Option<(i64, String)> {
    let (file, enc) = id.strip_prefix('s')?.split_once('~')?;
    let file: i64 = file.parse().ok()?;
    let b = enc.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    let d = String::from_utf8(out).ok()?;
    (!d.is_empty() && d.len() <= 512).then_some((file, d))
}

pub(crate) fn kind_of(k: DefKind) -> SymbolKind {
    match k {
        DefKind::Function => SymbolKind::Function,
        DefKind::Method => SymbolKind::Method,
        DefKind::Class => SymbolKind::Class,
        DefKind::Type => SymbolKind::Type,
    }
}

pub(crate) fn level_of(l: Level) -> ConfidenceLevel {
    match l {
        Level::Exact => ConfidenceLevel::Exact,
        Level::Likely => ConfidenceLevel::Likely,
        Level::Guessed => ConfidenceLevel::Guessed,
    }
}

/// The index as the resolver's world at one step: each file read once per request.
pub(crate) struct Loader<'a, 's> {
    pub(crate) snap: &'a Snapshot<'s>,
    pub(crate) seq: i64,
    files: RefCell<HashMap<i64, Option<Rc<FileCtx>>>>,
    edges: RefCell<HashMap<i64, Rc<Vec<Edge>>>>,
}

impl<'a, 's> Loader<'a, 's> {
    pub(crate) fn new(snap: &'a Snapshot<'s>, seq: i64) -> Self {
        Self {
            snap,
            seq,
            files: RefCell::default(),
            edges: RefCell::default(),
        }
    }

    fn load(&self, id: i64) -> rusqlite::Result<Option<FileCtx>> {
        let c = self.snap.conn();
        let live = "from_seq <= ?2 AND (to_seq IS NULL OR to_seq > ?2)";
        let blob: Option<Vec<u8>> = c
            .prepare_cached(&format!(
                "SELECT blob FROM file_version WHERE file = ?1 AND {live} LIMIT 1"
            ))?
            .query_row(params![id, self.seq], |r| r.get(0))
            .optional()?;
        let Some(blob) = blob else { return Ok(None) };
        let path: Option<String> = c
            .prepare_cached(&format!(
                "SELECT path FROM file_path WHERE file = ?1 AND {live} LIMIT 1"
            ))?
            .query_row(params![id, self.seq], |r| r.get(0))
            .optional()?;
        let payload: Option<Vec<u8>> = c
            .prepare_cached("SELECT payload FROM symbol_blob WHERE blob = ?1")?
            .query_row([&blob], |r| r.get(0))
            .optional()?;
        let syms = payload
            .and_then(|p| FileSymbols::decode(&p))
            .unwrap_or_default();
        let package: Option<i64> = c
            .prepare_cached("SELECT service FROM node WHERE file = ?1 AND kind = 'file'")?
            .query_row([id], |r| r.get(0))
            .optional()?
            .flatten();
        let imports = c
            .prepare_cached(
                "SELECT DISTINCT d.file, fp.path
                 FROM node s JOIN link l ON l.src = s.id AND l.kind = 'import'
                   JOIN interval i ON i.link = l.id AND i.from_seq <= ?2
                        AND (i.to_seq IS NULL OR i.to_seq > ?2)
                   JOIN node d ON d.id = l.dst AND d.file IS NOT NULL
                   JOIN file_path fp ON fp.file = d.file AND fp.from_seq <= ?2
                        AND (fp.to_seq IS NULL OR fp.to_seq > ?2)
                 WHERE s.file = ?1 AND s.kind = 'file' ORDER BY d.file",
            )?
            .query_map(params![id, self.seq], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<(i64, String)>, _>>()?;
        Ok(Some(FileCtx {
            id,
            path: path.unwrap_or_default(),
            package,
            syms,
            imports,
        }))
    }

    /// Files (lineages) live at the step whose blob has `name` as defined (`defs`) or called.
    fn files_named(
        &self,
        name: &str,
        column: &str,
        package: Option<Option<i64>>,
        limit: usize,
    ) -> rusqlite::Result<Vec<i64>> {
        let sql = format!(
            "SELECT DISTINCT n.file FROM symbol_name sn
               JOIN file_version fv ON fv.blob = sn.blob AND fv.from_seq <= ?2
                    AND (fv.to_seq IS NULL OR fv.to_seq > ?2)
               JOIN node n ON n.file = fv.file AND n.kind = 'file'
             WHERE sn.name = ?1 AND sn.{column} > 0 AND (?3 = 0 OR n.service IS ?4)
             ORDER BY n.file LIMIT ?5"
        );
        let (scoped, service) = match package {
            Some(p) => (1, p),
            None => (0, None),
        };
        self.snap
            .conn()
            .prepare_cached(&sql)?
            .query_map(
                params![name, self.seq, scoped, service, limit as i64],
                |r| r.get(0),
            )?
            .collect()
    }

    /// The calls a file makes, resolved once. A call a SCIP index names the definition of (XS-27)
    /// is exact, whatever the tree-sitter resolution said.
    pub(crate) fn edges(&self, f: &FileCtx) -> Rc<Vec<Edge>> {
        if let Some(e) = self.edges.borrow().get(&f.id) {
            return e.clone();
        }
        let e = Rc::new(crate::scip::upgrade(self, f, edges_of(self, f)));
        self.edges.borrow_mut().insert(f.id, e.clone());
        e
    }
}

impl World for Loader<'_, '_> {
    fn file(&self, id: i64) -> Option<Rc<FileCtx>> {
        if let Some(f) = self.files.borrow().get(&id) {
            return f.clone();
        }
        let loaded = self.load(id).ok().flatten().map(Rc::new);
        self.files.borrow_mut().insert(id, loaded.clone());
        loaded
    }

    fn package_files(&self, package: Option<i64>, name: &str) -> Vec<i64> {
        match package {
            Some(_) => self
                .files_named(name, "defs", Some(package), 200)
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    fn all_files(&self, name: &str) -> Vec<i64> {
        self.files_named(name, "defs", None, MAX_GUESS + 1)
            .unwrap_or_default()
    }
}

/// Who calls what, for a set of symbols of one file.
pub(crate) struct Calls {
    pub(crate) callers: BTreeMap<SymId, Vec<Edge>>,
    callees: BTreeMap<SymId, Vec<Edge>>,
    pub(crate) truncated: bool,
}

impl Loader<'_, '_> {
    /// The calls into and out of `targets` (symbols of `file`).
    pub(crate) fn calls(&self, file: &FileCtx, targets: &[SymId]) -> Result<Calls, QueryError> {
        let mine: BTreeSet<&SymId> = targets.iter().collect();
        let mut callees: BTreeMap<SymId, Vec<Edge>> = BTreeMap::new();
        for e in self.edges(file).iter() {
            if mine.contains(&e.from) {
                callees.entry(e.from.clone()).or_default().push(e.clone());
            }
        }
        // Callers: the files that use any of the names, each resolved once.
        let names: BTreeSet<&str> = file
            .syms
            .defs
            .iter()
            .filter(|d| targets.iter().any(|t| t.descriptor == d.descriptor))
            .map(|d| d.name.as_str())
            .collect();
        let mut candidates = BTreeSet::new();
        let mut truncated = false;
        for n in names {
            let found = self.files_named(n, "refs", None, MAX_CALLER_FILES + 1)?;
            truncated |= found.len() > MAX_CALLER_FILES;
            candidates.extend(found.into_iter().take(MAX_CALLER_FILES));
        }
        let mut callers: BTreeMap<SymId, Vec<Edge>> = BTreeMap::new();
        for c in candidates {
            let Some(ctx) = self.file(c) else { continue };
            for e in self.edges(&ctx).iter() {
                if mine.contains(&e.to) {
                    callers.entry(e.to.clone()).or_default().push(e.clone());
                }
            }
        }
        Ok(Calls {
            callers,
            callees,
            truncated,
        })
    }
}

/// Calls grouped by the file on the other end: files with more distinct symbols first, then the
/// better level, then the path.
fn group(
    snap: &Snapshot<'_>,
    loader: &Loader<'_, '_>,
    edges: &[Edge],
    caller_side: bool,
    include_guessed: bool,
) -> Result<(Vec<FileGroup>, u32), QueryError> {
    type Peer = (Level, u32, u32);
    let mut by_file: BTreeMap<i64, BTreeMap<String, Peer>> = BTreeMap::new();
    let mut hidden: BTreeSet<(i64, String)> = BTreeSet::new();
    for e in edges {
        let peer = if caller_side { &e.from } else { &e.to };
        if e.level == Level::Guessed && !include_guessed {
            hidden.insert((peer.file, peer.descriptor.clone()));
            continue;
        }
        let p = by_file
            .entry(peer.file)
            .or_default()
            .entry(peer.descriptor.clone())
            .or_insert((e.level, e.at[0], 0));
        p.0 = p.0.min(e.level);
        p.1 = p.1.min(e.at[0]);
        p.2 += 1;
    }
    let mut groups = Vec::new();
    for (file, syms) in by_file {
        let Some(ctx) = loader.file(file) else {
            continue;
        };
        let row = file_row(snap, file)?;
        let level = syms.values().map(|p| p.0).min().unwrap_or(Level::Guessed);
        let calls = syms.values().map(|p| p.2).sum();
        let mut list: Vec<CalledSymbol> = syms
            .into_iter()
            .map(|(descriptor, (level, line, calls))| {
                let (id, name) = if descriptor.is_empty() {
                    (
                        node_id(row),
                        ctx.path.rsplit('/').next().unwrap_or(&ctx.path).to_owned(),
                    )
                } else {
                    let name = ctx
                        .syms
                        .def(&descriptor)
                        .map_or_else(|| descriptor.clone(), |d| d.name.clone());
                    (symbol_id(file, &descriptor), name)
                };
                CalledSymbol {
                    id: NodeId(id),
                    name,
                    level: level_of(level),
                    line,
                    calls,
                }
            })
            .collect();
        list.sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
        groups.push((
            level,
            FileGroup {
                file: NodeId(node_id(row)),
                path: ctx.path.clone(),
                count: list.len() as u32,
                calls,
                level: level_of(level),
                expanded: false,
                symbols: list,
            },
        ));
    }
    groups.sort_by(|a, b| {
        (a.0, std::cmp::Reverse(a.1.count), &a.1.path).cmp(&(
            b.0,
            std::cmp::Reverse(b.1.count),
            &b.1.path,
        ))
    });
    let mut out: Vec<FileGroup> = groups.into_iter().map(|g| g.1).collect();
    for (i, g) in out.iter_mut().enumerate() {
        g.expanded = i < EXPANDED;
        if !g.expanded {
            g.symbols.clear();
        }
    }
    Ok((out, hidden.len() as u32))
}

pub(crate) fn file_row(snap: &Snapshot<'_>, file: i64) -> Result<i64, QueryError> {
    Ok(snap
        .conn()
        .prepare_cached("SELECT id FROM node WHERE file = ?1 AND kind = 'file'")?
        .query_row([file], |r| r.get(0))?)
}

impl Snapshot<'_> {
    fn file_lineage(&self, row: i64) -> Result<i64, QueryError> {
        self.conn()
            .prepare_cached("SELECT file FROM node WHERE id = ?1 AND kind = 'file'")?
            .query_row([row], |r| r.get::<_, Option<i64>>(0))
            .optional()?
            .flatten()
            .ok_or_else(|| QueryError::NotFound {
                what: "that node is not a file".into(),
                action: "symbols are listed for a file: pass a file's id".into(),
            })
    }

    /// The service (or repo) a file's symbols are named under, and the file's first path.
    pub(crate) fn naming(&self, ctx: &FileCtx) -> Result<(String, String), QueryError> {
        let c = self.conn();
        let package: Option<String> = match ctx.package {
            Some(p) => c
                .prepare_cached("SELECT name FROM node WHERE id = ?1")?
                .query_row([p], |r| r.get(0))
                .optional()?
                .flatten(),
            None => None,
        };
        let package = match package {
            Some(p) => p,
            None => c
                .prepare_cached(
                    "SELECT r.name FROM file f JOIN repo r ON r.id = f.repo WHERE f.id = ?1",
                )?
                .query_row([ctx.id], |r| r.get(0))?,
        };
        let first: String = c
            .prepare_cached("SELECT path FROM file_path WHERE file = ?1 ORDER BY from_seq LIMIT 1")?
            .query_row([ctx.id], |r| r.get(0))?;
        Ok((package, first))
    }

    fn moniker_of(&self, ctx: &FileCtx, descriptor: &str) -> Result<String, QueryError> {
        let (package, first) = self.naming(ctx)?;
        Ok(moniker(
            manager(&ctx.path),
            &package,
            "",
            &first,
            descriptor,
        ))
    }

    fn symbol_entry(
        &self,
        ctx: &FileCtx,
        d: &cartograph_facts::symbols::Def,
        file_node: &Node,
        calls: Option<(u32, u32)>,
    ) -> Result<SymbolEntry, QueryError> {
        Ok(SymbolEntry {
            symbol: Node {
                id: NodeId(symbol_id(ctx.id, &d.descriptor)),
                name: d.name.clone(),
                kind: NodeKind::Symbol,
                parent: Some(file_node.id.clone()),
                service: file_node.service.clone(),
                path: ctx.path.clone(),
                summary: None,
                lang: Some(lang(&ctx.path)),
            },
            kind: kind_of(d.kind),
            container: d.container.clone(),
            exported: d.exported,
            start_line: d.span[0],
            end_line: d.span[2],
            signature: d.sig.clone(),
            moniker: self.moniker_of(ctx, &d.descriptor)?,
            callers: calls.map_or(0, |c| c.0),
            callees: calls.map_or(0, |c| c.1),
        })
    }

    /// `symbols_in(file, at)`: what a file defines at a date, each with how many symbols call it
    /// and how many it calls (guessed calls left out). A file nothing was read of is an empty list.
    pub fn symbols_in(&self, reference: &str, at: &At) -> Result<Vec<SymbolEntry>, QueryError> {
        let (c, _) = self.step(at)?;
        let row = self.resolve_row(reference, c.seq)?;
        let file = self.file_lineage(row)?;
        let loader = Loader::new(self, c.seq as i64);
        let Some(ctx) = loader.file(file) else {
            return Ok(Vec::new());
        };
        if ctx.syms.defs.is_empty() {
            return Ok(Vec::new());
        }
        let file_node = self.wire_node(row, c.seq)?;
        let targets: Vec<SymId> = ctx
            .syms
            .defs
            .iter()
            .map(|d| SymId {
                file,
                descriptor: d.descriptor.clone(),
            })
            .collect();
        let calls = loader.calls(&ctx, &targets)?;
        let distinct = |m: &BTreeMap<SymId, Vec<Edge>>, t: &SymId, from: bool| -> u32 {
            m.get(t).map_or(0, |es| {
                es.iter()
                    .filter(|e| e.level != Level::Guessed)
                    .map(|e| if from { &e.from } else { &e.to })
                    .collect::<BTreeSet<_>>()
                    .len() as u32
            })
        };
        ctx.syms
            .defs
            .iter()
            .zip(&targets)
            .map(|(d, t)| {
                let n = (
                    distinct(&calls.callers, t, true),
                    distinct(&calls.callees, t, false),
                );
                self.symbol_entry(&ctx, d, &file_node, Some(n))
            })
            .collect()
    }

    /// `symbol_neighbors(id, at)`: the callers and callees of one symbol, grouped by file with
    /// counts, the first three files of each side expanded. Guessed calls (the name matched and
    /// nothing else) are counted, and listed only when `include_guessed`.
    pub fn symbol_neighbors(
        &self,
        id: &str,
        at: &At,
        include_guessed: bool,
    ) -> Result<SymbolCalls, QueryError> {
        let (c, _) = self.step(at)?;
        let gone = || QueryError::NotFound {
            what: "no such symbol at that date".into(),
            action: "list the symbols of a file, then pass one's id".into(),
        };
        let (file, descriptor) = parse_id(id).ok_or_else(|| {
            QueryError::bad(
                "the symbol id is malformed",
                "a symbol id looks like s12~Class%23method().",
                "list the symbols of a file and pass one's id",
            )
        })?;
        let loader = Loader::new(self, c.seq as i64);
        let ctx = loader.file(file).ok_or_else(gone)?;
        let def = ctx.syms.def(&descriptor).ok_or_else(gone)?.clone();
        let target = SymId {
            file,
            descriptor: descriptor.clone(),
        };
        let calls = loader.calls(&ctx, std::slice::from_ref(&target))?;
        let callers = calls.callers.get(&target).cloned().unwrap_or_default();
        let callees = calls.callees.get(&target).cloned().unwrap_or_default();
        let (callers, hidden_in) = group(self, &loader, &callers, true, include_guessed)?;
        let (callees, hidden_out) = group(self, &loader, &callees, false, include_guessed)?;
        let row = file_row(self, file)?;
        let file_node = self.wire_node(row, c.seq)?;
        let n = |g: &[FileGroup]| g.iter().map(|x| x.count).sum::<u32>();
        let entry = self.symbol_entry(&ctx, &def, &file_node, Some((n(&callers), n(&callees))))?;
        Ok(SymbolCalls {
            symbol: entry,
            callers,
            callees,
            hidden_guessed: hidden_in + hidden_out,
            truncated: calls.truncated,
        })
    }

    /// Symbols by name, for `find`: the names live at `seq` that contain `q`, exact first, then
    /// prefixes, then the shorter. `scope` is a node row: only symbols of files in or below it.
    pub(crate) fn search_symbols(
        &self,
        q: &str,
        seq: u64,
        scope: Option<i64>,
        limit: usize,
    ) -> Result<Vec<SearchResult>, QueryError> {
        let q = q.trim();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let like = |s: &str, tail: bool, head: bool| {
            let esc: String = s
                .chars()
                .flat_map(|c| {
                    if matches!(c, '%' | '_' | '\\') {
                        vec!['\\', c]
                    } else {
                        vec![c]
                    }
                })
                .collect();
            format!(
                "{}{esc}{}",
                if head { "%" } else { "" },
                if tail { "%" } else { "" }
            )
        };
        let rows: Vec<(String, i64, Vec<u8>)> = self
            .conn()
            .prepare_cached(
                "SELECT sn.name, n.file, sn.blob FROM symbol_name sn
                   JOIN file_version fv ON fv.blob = sn.blob AND fv.from_seq <= ?1
                        AND (fv.to_seq IS NULL OR fv.to_seq > ?1)
                   JOIN node n ON n.file = fv.file AND n.kind = 'file'
                 WHERE sn.defs > 0 AND sn.name LIKE ?2 ESCAPE '\\'
                   AND (?4 IS NULL OR n.id = ?4 OR n.parent = ?4 OR n.service = ?4)
                 ORDER BY (sn.name = ?3) DESC, (sn.name LIKE ?5 ESCAPE '\\') DESC,
                          length(sn.name), sn.name, n.file
                 LIMIT ?6",
            )?
            .query_map(
                params![
                    seq as i64,
                    like(q, true, true),
                    q,
                    scope,
                    like(q, true, false),
                    (limit * 2) as i64
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        let loader = Loader::new(self, seq as i64);
        for (name, file, _) in rows {
            let Some(ctx) = loader.file(file) else {
                continue;
            };
            let service = ctx.package.map(|p| NodeId(node_id(p)));
            for d in ctx.syms.defs.iter().filter(|d| d.name == name) {
                if out.len() == limit {
                    return Ok(out);
                }
                out.push(SearchResult {
                    id: NodeId(symbol_id(file, &d.descriptor)),
                    kind: SearchKind::Symbol,
                    name: d.name.clone(),
                    path: ctx.path.clone(),
                    service: service.clone(),
                });
            }
        }
        Ok(out)
    }
}
