//! Secret hits (AI-19, with XS-10): every blob is read once by the shared scanner and what it found
//! is kept as the rule and a masked preview, never the value. This runs in the derive pass, before
//! any docstring or summary is written to FTS, so the S06 list and the outbound gate rest on the
//! same rules. Rows are keyed by blob (B6): a blob already scanned with these rules costs nothing.

use std::collections::HashMap;

use cartograph_core::secrets::{Scanner, preview};
use cartograph_git::{GitError, ObjectId, read_blob};
use cartograph_store::rusqlite::{self, Connection, params};
use rayon::prelude::*;

use crate::derive::Inputs;

/// Bump when the rules change.
const VERSION: &str = "secrets 1";
/// Blobs read between two writes.
const CHUNK: usize = 1000;
/// (rule, masked preview) pairs.
type Pairs = Vec<(String, String)>;

/// Reads the blobs with no scan row for these rules.
pub(crate) fn refresh<E: From<GitError> + From<rusqlite::Error>>(
    conn: &Connection,
    inputs: &Inputs<'_>,
) -> Result<usize, E> {
    let todo: Vec<(Vec<u8>, i64)> = conn
        .prepare_cached(
            "SELECT fv.blob, f.repo FROM file_version fv JOIN file f ON f.id = fv.file
             WHERE NOT EXISTS (SELECT 1 FROM secret_blob s WHERE s.blob = fv.blob AND s.version = ?1)
             GROUP BY fv.blob ORDER BY fv.blob",
        )?
        .query_map([VERSION], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let scanner = Scanner::builtin();
    for chunk in todo.chunks(CHUNK) {
        let found: Vec<(&Vec<u8>, Pairs)> = chunk
            .par_iter()
            .map_init(HashMap::new, |local, (blob, repo)| {
                let bytes = (|| {
                    let r = inputs.repos.iter().find(|r| r.id == *repo)?;
                    let oid = ObjectId::try_from(blob.as_slice()).ok()?;
                    let l = local.entry(*repo).or_insert_with(|| r.repo.local());
                    read_blob(l, oid, cartograph_parse::MAX_BLOB_BYTES).ok()
                })();
                (blob, scan(scanner, bytes))
            })
            .collect();
        for (blob, hits) in found {
            conn.prepare_cached("DELETE FROM secret_hit WHERE blob = ?1")?
                .execute([blob])?;
            for (rule, preview) in hits {
                conn.prepare_cached("INSERT OR IGNORE INTO secret_hit VALUES (?1, ?2, ?3)")?
                    .execute(params![blob, rule, preview])?;
            }
            conn.prepare_cached("INSERT OR REPLACE INTO secret_blob VALUES (?1, ?2)")?
                .execute(params![blob, VERSION])?;
        }
    }
    Ok(todo.len())
}

/// One blob's (rule, preview) pairs; a binary or oversized blob has none. A finding inside
/// another (an entropy hit in a key body) is not listed twice.
fn scan(scanner: &Scanner, bytes: Option<Vec<u8>>) -> Pairs {
    let Some(Ok(text)) = bytes.as_deref().map(std::str::from_utf8) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut end = 0;
    for h in scanner.scan(text) {
        if h.end <= end {
            continue;
        }
        end = h.end;
        out.push((h.rule.clone(), preview(&h, text)));
    }
    out
}

/// S06's rows: (path, rule, masked preview), by path. The path is the blob's latest.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    conn.prepare(
        "SELECT (SELECT path FROM file_path fp WHERE fp.file = fv.file ORDER BY fp.from_seq DESC
                 LIMIT 1) AS p, h.rule, h.preview
         FROM secret_hit h JOIN file_version fv ON fv.blob = h.blob
         GROUP BY h.blob, h.rule, h.preview ORDER BY p, h.rule",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
    .collect()
}
