//! Symbols (XS-25): the definitions and references of every source blob.
//!
//! Each blob is read once, by the `symbols` adapters in one parse (the file's imports come out of
//! the same pass as its calls), and what they found is kept as the blob's own row (`symbol_blob`)
//! with a reverse index of the names (`symbol_name`). Both are keyed by blob, so a commit that
//! changes one file adds one row and every other file costs nothing.
//!
//! Calls are not stored. The decision rests on a measurement the ignored remotion test repeats:
//! call intervals would hold a row per (caller, callee) pair per stretch of history, several times
//! what the defs and refs of the same blobs take, so a call is resolved when a view or an impact
//! query asks (`cartograph_query`), from these rows and the import links at the date asked for.

use cartograph_facts::symbols::{self, FileSymbols, Role};
use cartograph_git::{GitError, ObjectId, read_blob};
use cartograph_store::derived::{changed, record};
use cartograph_store::rusqlite::{self, Connection, params};
use rayon::prelude::*;

use crate::derive::{Inputs, key};

/// Bump when what a row holds changes besides the adapters' own versions.
const VERSION: &str = "symbols 1";
/// Blobs read between two writes.
const CHUNK: usize = 1000;

fn stamp() -> String {
    format!("{VERSION} {}", symbols::version())
}

/// Reads the blobs that have no symbols row yet, or one from other adapters.
pub(crate) fn refresh<E: From<GitError> + From<rusqlite::Error>>(
    conn: &Connection,
    inputs: &Inputs<'_>,
) -> Result<usize, E> {
    let version = stamp();
    let counts: Vec<i64> = ["file_version", "symbol_blob"]
        .iter()
        .map(|t| conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)))
        .collect::<Result<_, _>>()?;
    let k = key(
        "symbols",
        VERSION,
        vec![
            format!("{counts:?}").into_bytes(),
            version.clone().into_bytes(),
        ],
        inputs.config_hash,
    );
    if !changed(conn, "symbols", "workspace", &k)? {
        return Ok(0);
    }
    let todo: Vec<(Vec<u8>, String, i64)> = conn
        .prepare_cached(
            "SELECT fv.blob,
                    (SELECT path FROM file_path fp WHERE fp.file = fv.file AND fp.from_seq <= fv.from_seq
                     ORDER BY fp.from_seq DESC LIMIT 1),
                    f.repo
             FROM file_version fv JOIN file f ON f.id = fv.file
             WHERE NOT EXISTS (SELECT 1 FROM symbol_blob s WHERE s.blob = fv.blob AND s.version = ?1)
             GROUP BY fv.blob ORDER BY fv.blob",
        )?
        .query_map([&version], |r| {
            Ok((r.get(0)?, r.get::<_, Option<String>>(1)?, r.get(2)?))
        })?
        .filter_map(|r| match r {
            Ok((b, Some(p), repo)) if symbols::applies(&p) => Some(Ok((b, p, repo))),
            Ok(_) => None,
            Err(e) => Some(Err(e)),
        })
        .collect::<Result<_, _>>()?;
    let mut done = 0;
    for chunk in todo.chunks(CHUNK) {
        let found: Vec<(&Vec<u8>, FileSymbols)> = chunk
            .par_iter()
            .map_init(
                std::collections::HashMap::new,
                |local, (blob, path, repo)| {
                    let syms = (|| {
                        let r = inputs.repos.iter().find(|r| r.id == *repo)?;
                        let oid = ObjectId::try_from(blob.as_slice()).ok()?;
                        let l = local.entry(*repo).or_insert_with(|| r.repo.local());
                        let bytes = read_blob(l, oid, cartograph_parse::MAX_BLOB_BYTES).ok()?;
                        symbols::extract(path, &bytes)
                    })();
                    (blob, syms.unwrap_or_default())
                },
            )
            .collect();
        for (blob, syms) in found {
            put(conn, blob, &version, &syms)?;
            done += 1;
        }
    }
    let after: Vec<i64> = ["file_version", "symbol_blob"]
        .iter()
        .map(|t| conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)))
        .collect::<Result<_, _>>()?;
    let k = key(
        "symbols",
        VERSION,
        vec![format!("{after:?}").into_bytes(), version.into_bytes()],
        inputs.config_hash,
    );
    record(conn, "symbols", "workspace", &k)?;
    Ok(done)
}

/// One blob's row and its names.
pub fn put(
    conn: &Connection,
    blob: &[u8],
    version: &str,
    syms: &FileSymbols,
) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM symbol_name WHERE blob = ?1")?
        .execute([blob])?;
    let calls = syms
        .refs
        .iter()
        .filter(|r| matches!(r.role, Role::Call | Role::New))
        .count();
    conn.prepare_cached(
        "INSERT OR REPLACE INTO symbol_blob (blob, version, defs, refs, payload)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        blob,
        version,
        syms.defs.len() as i64,
        calls as i64,
        syms.encode()
    ])?;
    let mut names: std::collections::BTreeMap<&str, (i64, i64)> = Default::default();
    for d in &syms.defs {
        names.entry(&d.name).or_default().0 += 1;
    }
    for r in syms
        .refs
        .iter()
        .filter(|r| matches!(r.role, Role::Call | Role::New))
    {
        names.entry(&r.name).or_default().1 += 1;
    }
    for (name, (defs, refs)) in names {
        // A name is an identifier: anything longer is minified code, not a symbol.
        if name.len() > 128 {
            continue;
        }
        conn.prepare_cached(
            "INSERT OR REPLACE INTO symbol_name (name, blob, defs, refs) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![name, blob, defs, refs])?;
    }
    Ok(())
}
