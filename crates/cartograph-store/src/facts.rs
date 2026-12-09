//! Fact rows (format 6): a `fact` row says which payload an extractor produced for a blob, and
//! `fact_payload` holds each distinct payload once, keyed by its SHA-256.
//!
//! Through format 5 every (blob, extractor) row carried its own payload, so the versions of a
//! package.json whose resolution fields never changed, or of a file edited below its imports, each
//! stored the same bytes again. Readers join `fact_payload` on `fact.payload_id`; writers go
//! through [`put`], and whoever deletes `fact` rows calls [`sweep`] afterwards.

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// SHA-256 of a payload: its key in `fact_payload`, and what the fact hash (v2) reads.
pub fn digest(payload: &[u8]) -> [u8; 32] {
    Sha256::digest(payload).into()
}

/// The id of `payload` in `fact_payload`, inserted when no row has its content.
pub fn payload_id(conn: &Connection, payload: &[u8]) -> rusqlite::Result<i64> {
    let hash = digest(payload);
    if let Some(id) = conn
        .prepare_cached("SELECT id FROM fact_payload WHERE hash = ?1")?
        .query_row([&hash[..]], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    conn.prepare_cached("INSERT INTO fact_payload (hash, payload) VALUES (?1, ?2)")?
        .execute(params![&hash[..], payload])?;
    Ok(conn.last_insert_rowid())
}

/// Writes the fact of `blob` for extractor row `extractor`, unless it is there already.
pub fn put(conn: &Connection, blob: &[u8], extractor: i64, payload: &[u8]) -> rusqlite::Result<()> {
    let id = payload_id(conn, payload)?;
    conn.prepare_cached(
        "INSERT INTO fact (blob, extractor, payload_id) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?
    .execute(params![blob, extractor, id])?;
    Ok(())
}

/// Points an existing fact at a new extractor row and payload (a re-extraction).
pub fn replace(
    conn: &Connection,
    blob: &[u8],
    old_extractor: i64,
    new_extractor: i64,
    payload: &[u8],
) -> rusqlite::Result<()> {
    let id = payload_id(conn, payload)?;
    conn.prepare_cached(
        "UPDATE fact SET extractor = ?3, payload_id = ?4 WHERE blob = ?1 AND extractor = ?2",
    )?
    .execute(params![blob, old_extractor, new_extractor, id])?;
    Ok(())
}

/// Deletes the payloads no fact points at any more. They never reach the fact hash or a reader, so
/// a sweep only gives the space back; it reads `fact` once.
pub fn sweep(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM fact_payload WHERE id NOT IN (SELECT payload_id FROM fact)",
        [],
    )
}
