//! Schema mismatch and field-level callers (XS-29).
//!
//! For each operation bound to a handler (`handled_by`), where the handler's response type is
//! declared and can be read (a TypeScript return type, a Pydantic model, a Go struct with `json`
//! tags), its fields are compared with the fields of the spec's response schema (see
//! [`crate::shape`]). A difference is a `schema_mismatch` row at level `likely`: the type is read
//! from text, never executed. Where the type can't be resolved, nothing is reported.
//!
//! When the difference is a field the spec's history removed (a breaking `field_removed` in
//! `contract_version`) the row also lists the callers that still read it: the code around each of
//! the operation's `consumes` bindings, following the response of that call.
//!
//! One `schema_check` row per checked operation keeps the inputs it was made from: the spec hash,
//! the handler's blob, the blobs of the consuming files and of the files its types came from. The
//! row is made again only when one of them changed, and an index without a `handled_by` binding
//! costs one probe.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use cartograph_facts::symbols::{DefKind, FileSymbols};
use cartograph_git::{GitError, ObjectId, read_blob};
use cartograph_parse::MAX_BLOB_BYTES;
use cartograph_parse::openapi::{self, SchemaField};
use cartograph_parse::openapi_diff::{Change, ChangeKind};
use cartograph_store::rusqlite::{self, Connection, OptionalExtension, params};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::derive::Inputs;
use crate::rows::cut;
use crate::shape::{self, Decl, Kind, Lang};

/// Bump when what a row holds, or how it is found, changes.
const VERSION: &str = "mismatch 1";
/// Blobs read to check one operation.
const MAX_READS: usize = 64;
/// Lines of a caller read after its call.
const WINDOW: usize = 200;
/// Callers kept for one field.
const MAX_CALLERS: usize = 50;

/// A caller as stored: the file, the line of the read, and the function around it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub file: i64,
    pub line: u32,
    pub symbol: String,
}

struct Candidate {
    contract: i64,
    contract_file: i64,
    contract_repo: i64,
    method: String,
    path: String,
    template: String,
    file: i64,
    line: u32,
    route: String,
    spec_hash: Vec<u8>,
    spec_blob: Vec<u8>,
    blob: Vec<u8>,
}

struct Consumer {
    file: i64,
    line: u32,
    repo: i64,
    blob: Vec<u8>,
}

struct Old {
    inputs: Vec<u8>,
    deps: Vec<i64>,
}

/// Languages a caller can be written in: TypeScript and JavaScript are read alike.
fn caller_lang(path: &str) -> Option<Lang> {
    match path.rsplit_once('.').map(|x| x.1)? {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::Ts),
        "py" => Some(Lang::Py),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

struct Reader<'a> {
    conn: &'a Connection,
    inputs: &'a Inputs<'a>,
    blobs: HashMap<Vec<u8>, Option<Rc<String>>>,
    syms: HashMap<Vec<u8>, Option<Rc<FileSymbols>>>,
    decls: HashMap<(i64, String), Option<Decl>>,
    /// Blob reads made for the operation at hand.
    reads: usize,
    /// Files whose text the operation's types came from.
    deps: BTreeSet<i64>,
}

impl Reader<'_> {
    fn source(&mut self, repo: i64, blob: &[u8]) -> Option<Rc<String>> {
        if let Some(s) = self.blobs.get(blob) {
            return s.clone();
        }
        if self.reads >= MAX_READS {
            return None;
        }
        self.reads += 1;
        let text = (|| {
            let r = self.inputs.repos.iter().find(|r| r.id == repo)?;
            let oid = ObjectId::try_from(blob).ok()?;
            let bytes = read_blob(&r.repo.local(), oid, MAX_BLOB_BYTES).ok()?;
            Some(Rc::new(String::from_utf8_lossy(&bytes).into_owned()))
        })();
        if self.blobs.len() > 512 {
            self.blobs.clear();
        }
        self.blobs.insert(blob.to_vec(), text.clone());
        text
    }

    fn symbols(&mut self, blob: &[u8]) -> Option<Rc<FileSymbols>> {
        if let Some(s) = self.syms.get(blob) {
            return s.clone();
        }
        let s = self
            .conn
            .prepare_cached("SELECT payload FROM symbol_blob WHERE blob = ?1")
            .ok()?
            .query_row([blob], |r| r.get::<_, Vec<u8>>(0))
            .optional()
            .ok()
            .flatten()
            .and_then(|p| FileSymbols::decode(&p))
            .map(Rc::new);
        if self.syms.len() > 512 {
            self.syms.clear();
        }
        self.syms.insert(blob.to_vec(), s.clone());
        s
    }

    /// A file's live blob, repository and path.
    fn file(&self, file: i64) -> Option<(Vec<u8>, i64, String)> {
        self.conn
            .prepare_cached(
                "SELECT fv.blob, f.repo,
                        (SELECT path FROM file_path p WHERE p.file = f.id AND p.to_seq IS NULL LIMIT 1)
                 FROM file f JOIN file_version fv ON fv.file = f.id AND fv.to_seq IS NULL
                 WHERE f.id = ?1",
            )
            .ok()?
            .query_row([file], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?))
            })
            .optional()
            .ok()
            .flatten()
            .and_then(|(b, r, p)| Some((b, r, p?)))
    }

    /// The declaration of `name` as `file` sees it: the file itself, else the one other live file
    /// of its repository that defines the name. Two files that define it are not guessed between.
    fn decl(&mut self, file: i64, name: &str) -> Option<(i64, Decl)> {
        let (blob, repo, path) = self.file(file)?;
        let lang = shape::lang(&path)?;
        if let Some(d) = self.decl_in(file, &blob, repo, lang, name) {
            return Some((file, d));
        }
        let others: Vec<i64> = self
            .conn
            .prepare_cached(
                "SELECT fv.file FROM symbol_name sn
                   JOIN file_version fv ON fv.blob = sn.blob AND fv.to_seq IS NULL
                   JOIN file f ON f.id = fv.file AND f.repo = ?2
                 WHERE sn.name = ?1 AND sn.defs > 0 AND fv.file != ?3
                 ORDER BY fv.file LIMIT 6",
            )
            .ok()?
            .query_map(params![name, repo, file], |r| r.get(0))
            .ok()?
            .filter_map(Result::ok)
            .collect();
        let mut hit = None;
        for o in others {
            let Some((b, r, p)) = self.file(o) else {
                continue;
            };
            if shape::lang(&p) != Some(lang) {
                continue;
            }
            if let Some(d) = self.decl_in(o, &b, r, lang, name) {
                if hit.is_some() {
                    return None;
                }
                hit = Some((o, d));
            }
        }
        hit
    }

    fn decl_in(
        &mut self,
        file: i64,
        blob: &[u8],
        repo: i64,
        lang: Lang,
        name: &str,
    ) -> Option<Decl> {
        let key = (file, name.to_owned());
        if let Some(d) = self.decls.get(&key) {
            return d.clone();
        }
        let d = self
            .source(repo, blob)
            .and_then(|s| shape::find_decl(lang, &s, name));
        if d.is_some() {
            self.deps.insert(file);
        }
        if self.decls.len() > 4096 {
            self.decls.clear();
        }
        self.decls.insert(key, d.clone());
        d
    }
}

/// The function that holds a line: the smallest one whose span has it.
fn enclosing(syms: &FileSymbols, line: u32) -> Option<(&str, u32, u32)> {
    syms.defs
        .iter()
        .filter(|d| matches!(d.kind, DefKind::Function | DefKind::Method))
        .filter(|d| d.span[0] <= line && line <= d.span[2])
        .min_by_key(|d| d.span[2] - d.span[0])
        .map(|d| (d.name.as_str(), d.span[0], d.span[2]))
}

/// The handler of a route in a file, and the response type it declares.
struct Handler {
    symbol: String,
    line: u32,
    declared: (String, bool),
}

fn locate(lang: Lang, src: &str, syms: &FileSymbols, route: u32) -> Option<Handler> {
    let lines: Vec<&str> = src.lines().collect();
    let first = route.checked_sub(1)? as usize;
    let route_text = lines
        .get(first..)?
        .iter()
        .take(8)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let decorated = lines.get(first)?.trim_start().starts_with('@');
    let funcs = || {
        syms.defs
            .iter()
            .filter(|d| matches!(d.kind, DefKind::Function | DefKind::Method))
    };
    let def = if decorated {
        funcs()
            .filter(|d| d.span[0] <= route && route <= d.span[2])
            .min_by_key(|d| d.span[2] - d.span[0])
            .or_else(|| {
                funcs()
                    .filter(|d| d.span[0] > route && d.span[0] <= route + 8)
                    .min_by_key(|d| d.span[0])
            })
    } else {
        // The handler is the last argument that names a function of this file.
        let args: Vec<&str> = route_text
            .find('(')
            .and_then(|o| {
                Some(shape::split_top(
                    &route_text[o + 1..shape::balanced(&route_text, o)?],
                    ',',
                ))
            })
            .unwrap_or_default();
        args.iter()
            .skip(1)
            .filter_map(|a| {
                let a = a.trim().trim_end_matches([')', ';']).trim();
                let ok = !a.is_empty()
                    && a.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
                ok.then(|| a.rsplit('.').next().unwrap_or(a))
            })
            .filter_map(|n| funcs().find(|d| d.name == n))
            .next_back()
    };
    let text = |from: usize, to: usize| {
        lines
            .get(from..lines.len().min(to))
            .unwrap_or_default()
            .join("\n")
    };
    let Some(def) = def else {
        // The symbols adapters leave a decorated function out: its name is the first one after
        // the decorators. An inline handler has none, and only a typed `Response<T>` says anything.
        if decorated && lang != Lang::Go {
            let header = text(first, first + 25);
            let after = if lang == Lang::Ts {
                shape::strip_decorators(&header).to_owned()
            } else {
                header.clone()
            };
            let name = Regex::new(r"(?m)^[ \t]*(?:(?:public|private|protected|static|async|export|def)\s+)*(?:function\s+)?([A-Za-z_$][\w$]*)\s*[(<]")
                .ok()
                .and_then(|re| re.captures(&after).map(|c| c[1].to_owned()))?;
            let declared = match lang {
                Lang::Ts => shape::ts_response(&header),
                _ => shape::py_response(&header),
            }?;
            return Some(Handler {
                symbol: name,
                line: route,
                declared,
            });
        }
        let declared = (lang == Lang::Ts)
            .then(|| shape::response_param(&route_text))
            .flatten()?;
        return Some(Handler {
            symbol: String::new(),
            line: route,
            declared,
        });
    };
    let start = def.span[0].saturating_sub(1) as usize;
    let body_end = def.span[2] as usize;
    let header = match lang {
        Lang::Py => {
            let from = if decorated {
                start.min(first)
            } else {
                // `add_api_route(..., response_model=Order)` says it at the route.
                start
            };
            let mut h = text(from, start + 25);
            if !decorated {
                h = format!("{route_text}\n{h}");
            }
            h
        }
        _ => text(start, start + 25),
    };
    let declared = match lang {
        Lang::Ts => shape::ts_response(&header).or_else(|| shape::response_param(&header)),
        Lang::Py => shape::py_response(&header),
        Lang::Go => shape::go_response(&header)
            .or_else(|| shape::go_encoded(&text(start, body_end.min(start + 400)))),
    }?;
    Some(Handler {
        symbol: def.name.clone(),
        line: def.span[0],
        declared,
    })
}

fn live_blob(conn: &Connection, file: i64) -> rusqlite::Result<Vec<u8>> {
    Ok(conn
        .prepare_cached("SELECT blob FROM file_version WHERE file = ?1 AND to_seq IS NULL LIMIT 1")?
        .query_row([file], |r| r.get(0))
        .optional()?
        .unwrap_or_default())
}

fn key_of(base: &[u8], conn: &Connection, deps: &[i64]) -> rusqlite::Result<Vec<u8>> {
    let mut h = Sha256::new();
    h.update(base);
    for d in deps {
        h.update(d.to_le_bytes());
        h.update(live_blob(conn, *d)?);
    }
    Ok(h.finalize().to_vec())
}

/// What a finding of a field says, as a sentence (untrusted text, cut).
fn detail(kind: &str, symbol: &str, schema: &str, field: &str) -> String {
    let who = if symbol.is_empty() {
        "The handler"
    } else {
        symbol
    };
    cut(&match kind {
        "removed" => {
            format!("{who} still returns `{field}`, which {schema} no longer has in the spec")
        }
        "extra" => format!("{who} returns `{field}`, which {schema} does not have in the spec"),
        _ => format!(
            "{schema} requires `{field}` in the spec, and the handler's type has no such field"
        ),
    })
}

/// Rebuilds the `schema_check` and `schema_mismatch` rows of the operations whose inputs changed.
/// Returns how many operations were checked again.
pub(crate) fn refresh<E: From<GitError> + From<rusqlite::Error>>(
    conn: &Connection,
    inputs: &Inputs<'_>,
) -> Result<usize, E> {
    let any: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM binding WHERE kind = 'handled_by' AND to_seq IS NULL)",
        [],
        |r| r.get(0),
    )?;
    if !any {
        let had: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM schema_check)", [], |r| {
            r.get(0)
        })?;
        if had {
            conn.execute_batch("DELETE FROM schema_mismatch; DELETE FROM schema_check;")?;
        }
        return Ok(0);
    }

    let cands: Vec<Candidate> = conn
        .prepare_cached(
            "SELECT o.contract, c.file, cf.repo, o.method, o.path, o.template, b.file, b.line,
                    b.template, cv.spec_hash, cv.blob, hv.blob
             FROM binding b
               JOIN operation o ON o.id = b.operation AND o.to_seq IS NULL
               JOIN contract c ON c.id = o.contract AND c.kind = 'openapi'
               JOIN file cf ON cf.id = c.file
               JOIN contract_version cv ON cv.contract = c.id
                 AND cv.n = (SELECT max(n) FROM contract_version WHERE contract = c.id)
               JOIN file_version hv ON hv.file = b.file AND hv.to_seq IS NULL
             WHERE b.kind = 'handled_by' AND b.to_seq IS NULL
             ORDER BY c.file, o.template, b.file, b.line",
        )?
        .query_map([], |r| {
            Ok(Candidate {
                contract: r.get(0)?,
                contract_file: r.get(1)?,
                contract_repo: r.get(2)?,
                method: r.get(3)?,
                path: r.get(4)?,
                template: r.get(5)?,
                file: r.get(6)?,
                line: r.get(7)?,
                route: r.get(8)?,
                spec_hash: r.get(9)?,
                spec_blob: r.get(10)?,
                blob: r.get(11)?,
            })
        })?
        .collect::<Result<_, _>>()?;

    let mut consumers: HashMap<(i64, String), Vec<Consumer>> = HashMap::new();
    {
        let mut st = conn.prepare_cached(
            "SELECT c.file, o.template, b.file, b.line, f.repo, fv.blob
             FROM binding b JOIN operation o ON o.id = b.operation AND o.to_seq IS NULL
               JOIN contract c ON c.id = o.contract
               JOIN file f ON f.id = b.file
               JOIN file_version fv ON fv.file = b.file AND fv.to_seq IS NULL
             WHERE b.kind = 'consumes' AND b.to_seq IS NULL
             ORDER BY c.file, o.template, b.file, b.line",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            consumers
                .entry((r.get(0)?, r.get(1)?))
                .or_default()
                .push(Consumer {
                    file: r.get(2)?,
                    line: r.get(3)?,
                    repo: r.get(4)?,
                    blob: r.get(5)?,
                });
        }
    }

    let mut old: BTreeMap<(i64, String), Old> = BTreeMap::new();
    {
        let mut st =
            conn.prepare_cached("SELECT contract_file, template, inputs, deps FROM schema_check")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            old.insert(
                (r.get(0)?, r.get(1)?),
                Old {
                    inputs: r.get(2)?,
                    deps: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                },
            );
        }
    }

    let mut rd = Reader {
        conn,
        inputs,
        blobs: HashMap::new(),
        syms: HashMap::new(),
        decls: HashMap::new(),
        reads: 0,
        deps: BTreeSet::new(),
    };
    let mut specs: HashMap<Vec<u8>, Vec<openapi::ResponseSchema>> = HashMap::new();
    let mut schemas: HashMap<i64, HashMap<String, Vec<SchemaField>>> = HashMap::new();
    let mut removed: HashMap<i64, BTreeSet<String>> = HashMap::new();
    let mut seen: BTreeSet<(i64, String)> = BTreeSet::new();
    let mut done = 0;
    for c in &cands {
        let id = (c.contract_file, c.template.clone());
        if !seen.insert(id.clone()) {
            continue;
        }
        let none = Vec::new();
        let have = consumers.get(&id).unwrap_or(&none);
        let mut h = Sha256::new();
        h.update(VERSION);
        h.update(&c.spec_hash);
        h.update(&c.blob);
        h.update(c.file.to_le_bytes());
        h.update(c.line.to_le_bytes());
        for k in have {
            h.update(k.file.to_le_bytes());
            h.update(k.line.to_le_bytes());
            h.update(&k.blob);
        }
        let base = h.finalize().to_vec();
        if let Some(o) = old.remove(&id)
            && key_of(&base, conn, &o.deps)? == o.inputs
        {
            continue;
        }
        rd.reads = 0;
        rd.deps.clear();

        let mut rows: Vec<(String, String, &'static str, String, Vec<Caller>)> = Vec::new();
        let mut symbol = String::new();
        let mut line = c.line;
        'check: {
            // The spec's side: the response schema of the operation, and its fields.
            if !specs.contains_key(&c.spec_blob) {
                let found = inputs
                    .repos
                    .iter()
                    .find(|r| r.id == c.contract_repo)
                    .zip(ObjectId::try_from(c.spec_blob.as_slice()).ok())
                    .and_then(|(r, oid)| {
                        read_blob(&r.repo.local(), oid, openapi::MAX_SPEC_BYTES).ok()
                    })
                    .map(|b| openapi::response_schemas(&b))
                    .unwrap_or_default();
                specs.insert(c.spec_blob.clone(), found);
            }
            let Some(resp) = specs[&c.spec_blob]
                .iter()
                .find(|r| r.method == c.method && r.path == c.path)
            else {
                break 'check;
            };
            if let std::collections::hash_map::Entry::Vacant(slot) = schemas.entry(c.contract) {
                let mut map: HashMap<String, Vec<SchemaField>> = HashMap::new();
                let mut st = conn.prepare_cached(
                    "SELECT name, fields FROM contract_schema WHERE contract = ?1 AND to_seq IS NULL",
                )?;
                let mut q = st.query([c.contract])?;
                while let Some(r) = q.next()? {
                    map.insert(
                        r.get(0)?,
                        serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
                    );
                }
                slot.insert(map);
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = removed.entry(c.contract) {
                let mut set = BTreeSet::new();
                let mut st = conn
                    .prepare_cached("SELECT breaking FROM contract_version WHERE contract = ?1")?;
                let mut q = st.query([c.contract])?;
                while let Some(r) = q.next()? {
                    let list: Vec<Change> =
                        serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or_default();
                    set.extend(
                        list.into_iter()
                            .filter(|x| x.kind == ChangeKind::FieldRemoved)
                            .map(|x| x.subject),
                    );
                }
                slot.insert(set);
            }

            // The handler's side: its response type, from its text.
            let Some((blob, repo, path)) = rd.file(c.file) else {
                break 'check;
            };
            let (Some(lang), Some(src), Some(syms)) = (
                shape::lang(&path),
                rd.source(repo, &blob),
                rd.symbols(&blob),
            ) else {
                break 'check;
            };
            let Some(handler) = locate(lang, &src, &syms, c.line) else {
                break 'check;
            };
            symbol = handler.symbol.clone();
            line = handler.line;
            // A list answered where the spec says one, or the reverse, is the spec's to settle.
            if handler.declared.1 != resp.many {
                break 'check;
            }
            let spec_map = &schemas[&c.contract];
            let spec = |n: &str| spec_map.get(n).cloned();
            let mut types = |f: &i64, n: &str| rd.decl(*f, n);
            let report = shape::compare(
                &spec,
                &mut types,
                &c.file,
                &handler.declared.0,
                &resp.schema,
            );
            let was = &removed[&c.contract];
            let mut want: Vec<String> = Vec::new();
            for f in &report.findings {
                let leaf = f.field.rsplit('.').next().unwrap_or(&f.field);
                let kind = match f.kind {
                    Kind::Missing => "missing",
                    Kind::Extra if was.contains(&format!("{}.{leaf}", f.schema)) => "removed",
                    Kind::Extra => "extra",
                };
                if kind == "removed" && !f.field.contains('.') {
                    want.push(f.field.clone());
                }
                rows.push((
                    cut(&f.schema),
                    cut(&f.field),
                    kind,
                    detail(kind, &symbol, &f.schema, &f.field),
                    Vec::new(),
                ));
            }
            if !want.is_empty() {
                let mut found = callers_of(&mut rd, have, &want);
                for r in rows.iter_mut().filter(|r| r.2 == "removed") {
                    r.4 = found.remove(&r.1).unwrap_or_default();
                }
            }
        }
        done += 1;
        conn.prepare_cached(
            "DELETE FROM schema_mismatch WHERE contract_file = ?1 AND template = ?2",
        )?
        .execute(params![c.contract_file, c.template])?;
        let deps: Vec<i64> = rd.deps.iter().copied().collect();
        conn.prepare_cached(
            "INSERT OR REPLACE INTO schema_check (contract_file, template, spec_hash, handler_blob,
               inputs, deps, file, route, symbol, line) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?
        .execute(params![
            c.contract_file,
            c.template,
            c.spec_hash,
            c.blob,
            key_of(&base, conn, &deps)?,
            serde_json::to_string(&deps).unwrap_or_default(),
            c.file,
            cut(&c.route),
            cut(&symbol),
            line
        ])?;
        for (schema, field, kind, text, callers) in rows {
            conn.prepare_cached(
                "INSERT OR REPLACE INTO schema_mismatch (contract_file, template, schema, field, kind,
                   level, detail, callers) VALUES (?1, ?2, ?3, ?4, ?5, 'likely', ?6, ?7)",
            )?
            .execute(params![
                c.contract_file,
                c.template,
                schema,
                field,
                kind,
                text,
                serde_json::to_string(&callers).unwrap_or_else(|_| "[]".into())
            ])?;
        }
    }
    // Operations that are gone, or no longer bound to a handler.
    for (file, template) in old.into_keys() {
        for t in ["schema_mismatch", "schema_check"] {
            conn.prepare_cached(&format!(
                "DELETE FROM {t} WHERE contract_file = ?1 AND template = ?2"
            ))?
            .execute(params![file, template])?;
        }
    }
    Ok(done)
}

/// The callers that read each of `fields` off the response of one of the operation's calls.
fn callers_of(
    rd: &mut Reader<'_>,
    calls: &[Consumer],
    fields: &[String],
) -> BTreeMap<String, Vec<Caller>> {
    let mut out: BTreeMap<String, Vec<Caller>> = BTreeMap::new();
    for k in calls {
        let Some((_, _, path)) = rd.file(k.file) else {
            continue;
        };
        let (Some(lang), Some(src), Some(syms)) = (
            caller_lang(&path),
            rd.source(k.repo, &k.blob),
            rd.symbols(&k.blob),
        ) else {
            continue;
        };
        let lines: Vec<&str> = src.lines().collect();
        let call = k.line.saturating_sub(1) as usize;
        if call >= lines.len() {
            continue;
        }
        let start = call.saturating_sub(1);
        let end = match enclosing(&syms, k.line) {
            Some((_, _, e)) => (e as usize).max(call + 1),
            None => call + 60,
        }
        .min(start + WINDOW)
        .min(lines.len());
        let window = &lines[start..end];
        for (i, field) in shape::reads(lang, window, call - start, fields) {
            let at = (start + i + 1) as u32;
            let symbol = enclosing(&syms, at).map_or(String::new(), |e| cut(e.0));
            let list = out.entry(field).or_default();
            if list.len() < MAX_CALLERS
                && !list.iter().any(|c| c.file == k.file && c.symbol == symbol)
            {
                list.push(Caller {
                    file: k.file,
                    line: at,
                    symbol,
                });
            }
        }
    }
    out
}
