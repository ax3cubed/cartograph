//! Orchestration: sync, rebuild, overlays, layout and freshness (D1).

pub mod aliases;
pub mod build;
pub mod config;
pub mod contracts;
pub mod corrections;
pub mod coverage;
pub mod derive;
pub mod entrypoints;
pub mod events;
pub mod extract;
pub mod freshness;
pub mod http;
pub mod hunks;
pub mod ifaces;
pub mod impact;
pub mod layout;
pub mod links;
mod mismatch;
pub mod overlay;
pub mod owners;
mod rows;
pub mod rules;
pub mod scip;
pub mod secrets;
pub mod shape;
pub mod structure;
pub mod symbols;
pub mod sync;
mod tables;
pub mod timeline;
pub mod worktree;

use std::path::Path;

/// The interval writer, for the criterion benchmarks in `bench/micro` (SRV-31). Not an API: it
/// exists so the benchmark drives the same `Rows` a build drives, without a git repository.
#[doc(hidden)]
pub mod bench {
    use cartograph_git::CommitStep;
    use cartograph_store::rusqlite::{self, Connection, params};
    use cartograph_store::writer::Batches;

    use crate::extract::Facts;
    use crate::rows::Rows;

    /// Writes `steps` into the empty index on `conn` as a build of one repository would: facts,
    /// commits, file lineages and link intervals, in batches. Returns (links, intervals) written.
    pub fn write_history(
        conn: &Connection,
        steps: &[CommitStep],
        facts: &Facts,
    ) -> rusqlite::Result<(i64, i64)> {
        conn.execute(
            "INSERT INTO repo (id, name, path, head, shallow) VALUES (1, 'bench', '/bench', NULL, 0)",
            [],
        )?;
        let mut replay = cartograph_facts::Replay::default();
        let mut batches = Batches::begin(conn)?;
        let mut rows = Rows::load(conn, -1)?;
        rows.facts(facts.iter())?;
        let bare = |p: &str| p.to_owned();
        let mut seq = -1i64;
        for step in steps {
            seq += 1;
            rows.commit(seq, 1, step)?;
            let changes = crate::build::changes_of(step, facts);
            rows.step(seq, 1, step, &bare, &changes, &mut replay)?;
            if batches.step() {
                rows.flush(seq)?;
                batches.commit(conn)?;
            }
        }
        rows.flush(seq.max(0))?;
        batches.finish(conn)?;
        let count = |sql: &str| conn.query_row(sql, params![], |r| r.get::<_, i64>(0));
        Ok((
            count("SELECT count(*) FROM link")?,
            count("SELECT count(*) FROM interval")?,
        ))
    }
}

pub use build::{BuildError, Summary, build_single, default_workers};
use cartograph_discovery as _;
use cartograph_facts::FactCache;
use cartograph_store::writer::WriterLock;

/// Builds `repo` up to `to` (default HEAD) into a new file and renames it over `index` (IDX-16).
/// The old index stays readable until the rename; a failed or killed build leaves it untouched.
pub fn rebuild_single(
    lock: &WriterLock,
    repo: &Path,
    to: Option<&str>,
    index: &Path,
    cache: &mut FactCache,
    workers: usize,
) -> Result<Summary, BuildError> {
    // Positions carry over by node key, so a rebuilt index opens with the same layout (IDX-25).
    let carried = cartograph_store::Index::open_read(index)
        .ok()
        .and_then(|ix| layout::positions_by_key(&ix.conn).ok());
    cartograph_store::migrate::rebuild(lock, index, |tmp| {
        build::build_single_with(repo, to, tmp, cache, workers, carried)
    })
}

/// A workspace id for a repository folder, until the registry (IDX-11) assigns them: the folder's
/// name and a hash of its canonical path.
pub fn workspace_id(repo: &Path) -> String {
    let canon = repo.canonicalize().unwrap_or_else(|_| repo.to_owned());
    let name: String = canon
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    // FNV-1a: stable across runs and platforms, unlike std's hasher.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canon.to_string_lossy().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{name}-{:08x}", h as u32)
}

#[cfg(test)]
mod tests;
