//! `cartograph scip import` (XS-27): a SCIP index as facts of the blobs it describes.
//!
//! Each document is attached to the blob its path has in the tree at the commit, as one fact of the
//! extractor `scip:<tool name>` (the tool's version is the extractor's version). The fact belongs
//! to the blob, so it stays valid wherever that blob persists: a file that doesn't change keeps it
//! across every later commit, and a file that does change simply has another blob without one.
//! `scip_def` is the reverse index that lets a reference find its definition, and the query layer
//! ranks what the fact says (`scip_precise`, exact) above the tree-sitter resolution.
//!
//! The file is untrusted. It is read as a stream under the caps of [`cartograph_facts::scip`];
//! a document whose path is not a tree path at the commit is dropped and counted; occurrences
//! of this tool's own symbols (what an export holds) and everything the index already knows from
//! another extractor are left out, so importing an export again changes nothing: the fact hash is
//! the same before and after.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;

use cartograph_facts::scip::{self, DocFacts, DocIn, Limits, ScipError};
use cartograph_store::hash::store_fact_hash;
use cartograph_store::rusqlite::{self, Connection, OptionalExtension, params};
use cartograph_store::writer::bump_generation;

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub tool: String,
    pub version: String,
    /// The step the documents were matched against.
    pub seq: i64,
    pub documents: u64,
    /// Documents now held as a fact of the blob.
    pub imported: u64,
    /// Documents with nothing the index didn't already know.
    pub known: u64,
    /// Documents whose path is not a file of the tree at the commit.
    pub unknown_paths: u64,
    /// Documents whose path is not a tree path at all (absolute, `..`).
    pub bad_paths: u64,
    pub occurrences: u64,
    /// Occurrences, symbols and documents left out as malformed or over a cap.
    pub dropped: u64,
}

#[derive(Debug)]
pub enum ImportError {
    /// The file is refused: unreadable, not SCIP, or over a cap.
    File(ScipError),
    /// No such repo, commit or step.
    Target(String),
    Sql(rusqlite::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(e) => write!(f, "{e}"),
            Self::Target(m) => f.write_str(m),
            Self::Sql(e) => write!(f, "the index can't be written: {e}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<rusqlite::Error> for ImportError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}

impl From<ScipError> for ImportError {
    fn from(e: ScipError) -> Self {
        Self::File(e)
    }
}

/// The symbols of this tool's own exports: they say nothing the tree-sitter facts don't.
const OWN: &str = "cartograph ";

/// The step to import at: the commit's, or the indexed one.
fn step(conn: &Connection, repo: &str, commit: Option<&str>) -> Result<(i64, i64), ImportError> {
    let (id, indexed): (i64, Option<i64>) = conn
        .query_row(
            "SELECT id, indexed_seq FROM repo WHERE name = ?1 AND removed = 0",
            [repo],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| ImportError::Target(format!("no repo named {repo} in this workspace")))?;
    let Some(sha) = commit else {
        let seq = indexed
            .ok_or_else(|| ImportError::Target(format!("{repo} has no indexed commit yet")))?;
        return Ok((id, seq));
    };
    let sha = sha.trim().to_ascii_lowercase();
    if sha.len() < 4 || sha.len() > 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ImportError::Target(
            "a commit is a sha of at least 4 hex digits".into(),
        ));
    }
    let hits: Vec<i64> = conn
        .prepare("SELECT seq FROM commits WHERE repo = ?1 AND lower(hex(sha)) LIKE ?2 LIMIT 2")?
        .query_map(params![id, format!("{sha}%")], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    match hits.as_slice() {
        [seq] => Ok((id, *seq)),
        [] => Err(ImportError::Target(format!(
            "{repo} has no indexed commit {sha}"
        ))),
        _ => Err(ImportError::Target(format!(
            "{sha} names more than one commit"
        ))),
    }
}

/// The files of the tree at a step: path to blob.
pub fn tree(conn: &Connection, repo: i64, seq: i64) -> rusqlite::Result<HashMap<String, Vec<u8>>> {
    conn.prepare_cached(
        "SELECT fp.path, fv.blob FROM file f
           JOIN file_path fp ON fp.file = f.id AND fp.from_seq <= ?2
                AND (fp.to_seq IS NULL OR fp.to_seq > ?2)
           JOIN file_version fv ON fv.file = f.id AND fv.from_seq <= ?2
                AND (fv.to_seq IS NULL OR fv.to_seq > ?2)
         WHERE f.repo = ?1",
    )?
    .query_map(params![repo, seq], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// The facts of every other SCIP extractor for a blob, as one set.
fn known(conn: &Connection, blob: &[u8], not: &str) -> rusqlite::Result<DocFacts> {
    let mut st = conn.prepare_cached(
        "SELECT pl.payload FROM fact f JOIN extractor e ON e.id = f.extractor
         JOIN fact_payload pl ON pl.id = f.payload_id
         WHERE f.blob = ?1 AND e.name LIKE 'scip:%' AND e.name != ?2",
    )?;
    let mut all = DocFacts::default();
    for p in st.query_map(params![blob, not], |r| r.get::<_, Vec<u8>>(0))? {
        if let Some(d) = DocFacts::decode(&p?) {
            all.occs.extend(d.occs);
            all.infos.extend(d.infos);
        }
    }
    Ok(all)
}

fn extractor_id(conn: &Connection, name: &str, version: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO extractor (name, version) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![name, version],
    )?;
    conn.query_row(
        "SELECT id FROM extractor WHERE name = ?1 AND version = ?2",
        params![name, version],
        |r| r.get(0),
    )
}

/// `scip_def` for a blob, from every SCIP fact it has.
fn reindex_defs(conn: &Connection, blob: &[u8]) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM scip_def WHERE blob = ?1")?
        .execute([blob])?;
    let mut st = conn.prepare_cached(
        "SELECT pl.payload FROM fact f JOIN extractor e ON e.id = f.extractor
         JOIN fact_payload pl ON pl.id = f.payload_id WHERE f.blob = ?1 AND e.name LIKE 'scip:%'",
    )?;
    let payloads: Vec<Vec<u8>> = st
        .query_map([blob], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for p in payloads {
        let Some(d) = DocFacts::decode(&p) else {
            continue;
        };
        for o in d
            .occs
            .iter()
            .filter(|o| o.roles & scip::DEFINITION != 0 && !o.symbol.starts_with("local "))
        {
            conn.prepare_cached(
                "INSERT OR IGNORE INTO scip_def (symbol, blob, line, col) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![o.symbol, blob, o.range[0], o.range[1]])?;
        }
    }
    Ok(())
}

/// Stores one document's facts for a blob, replacing this tool's earlier ones. Returns whether
/// the blob holds a fact of the tool afterwards.
fn put(
    conn: &Connection,
    blob: &[u8],
    name: &str,
    version: &str,
    doc: &DocIn,
    again: bool,
) -> rusqlite::Result<bool> {
    let theirs = known(conn, blob, name)?;
    let mut mine = doc.facts.clone();
    // Two paths with one content are one blob: the second document adds to the first.
    if again {
        let earlier: Option<Vec<u8>> = conn
            .prepare_cached(
                "SELECT pl.payload FROM fact f JOIN extractor e ON e.id = f.extractor
                 JOIN fact_payload pl ON pl.id = f.payload_id WHERE f.blob = ?1 AND e.name = ?2",
            )?
            .query_row(params![blob, name], |r| r.get(0))
            .optional()?;
        if let Some(d) = earlier.as_deref().and_then(DocFacts::decode) {
            mine = DocFacts::new(
                mine.occs.into_iter().chain(d.occs).collect(),
                mine.infos.into_iter().chain(d.infos).collect(),
            );
        }
    }
    mine.occs.retain(|o| !o.symbol.starts_with(OWN));
    mine.infos.retain(|i| !i.symbol.starts_with(OWN));
    let mine = mine.minus(&theirs);
    // This tool's earlier row, whatever its version, goes either way: an import replaces.
    conn.prepare_cached(
        "DELETE FROM fact WHERE blob = ?1
           AND extractor IN (SELECT id FROM extractor WHERE name = ?2)",
    )?
    .execute(params![blob, name])?;
    let held = !mine.is_empty();
    if held {
        let ex = extractor_id(conn, name, version)?;
        let payload = cartograph_store::facts::payload_id(conn, &mine.encode())?;
        conn.prepare_cached(
            "INSERT INTO fact (blob, extractor, payload_id) VALUES (?1, ?2, ?3)
             ON CONFLICT (blob, extractor) DO UPDATE SET payload_id = excluded.payload_id",
        )?
        .execute(params![blob, ex, payload])?;
    }
    reindex_defs(conn, blob)?;
    Ok(held)
}

/// Imports a SCIP file into `repo` at `commit` (default: its indexed commit), in one transaction
/// of the caller's: nothing is kept when this returns an error. Takes the new fact hash, as a sync
/// does.
pub fn import(
    conn: &Connection,
    repo: &str,
    commit: Option<&str>,
    file: impl Read,
    limits: &Limits,
) -> Result<Report, ImportError> {
    let (repo_id, seq) = step(conn, repo, commit)?;
    let tree = tree(conn, repo_id, seq)?;
    let mut rep = Report {
        seq,
        ..Report::default()
    };
    let mut touched: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    let mut failed: Option<rusqlite::Error> = None;
    let (meta, totals) = scip::read(file, limits, |m, doc| {
        rep.documents += 1;
        let Some(blob) = tree.get(&doc.path) else {
            rep.unknown_paths += 1;
            return Ok(());
        };
        let again = !touched.insert(blob.clone());
        match put(conn, blob, &m.extractor(), &m.version, &doc, again) {
            Ok(true) => rep.imported += 1,
            Ok(false) => rep.known += 1,
            Err(e) => {
                failed = Some(e);
                return Err(ScipError::Io(std::io::Error::other(
                    "the index write failed",
                )));
            }
        }
        Ok(())
    })
    .map_err(|e| match failed.take() {
        Some(sql) => ImportError::Sql(sql),
        None => ImportError::File(e),
    })?;
    // Extractors no fact uses any more (an older version of this tool's) go.
    conn.execute(
        "DELETE FROM extractor WHERE name LIKE 'scip:%' AND id NOT IN (SELECT extractor FROM fact)",
        [],
    )?;
    // The payloads the replaced rows pointed at, when nothing else shares them.
    cartograph_store::facts::sweep(conn)?;
    rep.tool = meta.tool;
    rep.version = meta.version;
    rep.bad_paths = totals.bad_paths;
    rep.occurrences = totals.occurrences;
    rep.dropped = totals.dropped;
    store_fact_hash(conn)?;
    bump_generation(conn)?;
    Ok(rep)
}
