//! XS-25's storage decision, measured. Before building replay for calls, the doc asks: do call
//! intervals more than double the index? This indexes a real history, counts the definitions and
//! references the index keeps per blob, resolves every call at the tip, and estimates the rows call
//! intervals would take over the history (one link per distinct caller and callee, one interval per
//! stretch an edge lasts, bounded by one per file version that holds it).
//!
//! Run with `CARTOGRAPH_REMOTION=<clone> cargo test --release -p cartograph-query --test
//! symbols_remotion -- --ignored --nocapture`. It indexes the clone's HEAD history.

use std::path::PathBuf;
use std::time::Instant;

use cartograph_facts::FactCache;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{At, Limits, Store};
use cartograph_store::rusqlite::Connection;

/// Bytes a `link` row with its unique index takes, and an `interval` row with its two indexes: an
/// estimate from the columns of `schema.sql` (an integer is about 2 to 4 bytes in a record, an
/// index entry repeats its key and a rowid). Change them to refine the ratio, not the method.
const LINK_ROW: u64 = 64;
const INTERVAL_ROW: u64 = 36;

#[test]
#[ignore = "needs CARTOGRAPH_REMOTION pointing at a remotion clone"]
fn remotion_defs_refs_and_estimated_call_intervals_against_the_index() {
    let path = PathBuf::from(std::env::var("CARTOGRAPH_REMOTION").expect("CARTOGRAPH_REMOTION"));
    let d = tempfile::tempdir().unwrap();
    let w = Workspace {
        dir: d.path().join("ws"),
        repos: vec![RepoSpec {
            name: "remotion".into(),
            path,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut cache = FactCache::open(&d.path().join("facts.db")).unwrap();
    let t = Instant::now();
    match sync(&w, &SyncOptions::default(), &mut cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
    let sync_s = t.elapsed().as_secs_f64();

    let conn = Connection::open_with_flags(
        w.index_path(),
        cartograph_store::rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let one = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let index_bytes = one("SELECT page_count * page_size FROM pragma_page_count, pragma_page_size");
    let blobs = one("SELECT count(*) FROM symbol_blob WHERE defs > 0 OR refs > 0");
    let defs = one("SELECT coalesce(sum(defs), 0) FROM symbol_blob");
    let calls = one("SELECT coalesce(sum(refs), 0) FROM symbol_blob");
    let payload = one("SELECT coalesce(sum(length(payload)), 0) FROM symbol_blob");
    let names = one("SELECT count(*) FROM symbol_name");
    let name_bytes =
        one("SELECT coalesce(sum(length(name) + length(blob) + 4), 0) FROM symbol_name");
    let symbol_bytes = (payload + name_bytes) as u64;
    let links = one("SELECT count(*) FROM link") as u64;
    let intervals = one("SELECT count(*) FROM interval") as u64;
    let source_versions = one(
        "SELECT count(*) FROM (SELECT DISTINCT fv.blob FROM file_version fv
           WHERE EXISTS (SELECT 1 FROM symbol_blob s WHERE s.blob = fv.blob))",
    ) as u64;

    // Every call at the tip, resolved: the distinct (caller, callee) pairs, guesses left out.
    let store = Store::open_path(&w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();
    let files: Vec<String> = conn
        .prepare(
            "SELECT fp.path FROM file_path fp JOIN node n ON n.file = fp.file AND n.kind = 'file'
             WHERE fp.to_seq IS NULL ORDER BY fp.path",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|p: &String| cartograph_facts::symbols::applies(p))
        .collect();
    let t = Instant::now();
    let (mut pairs, mut listed) = (0u64, 0u64);
    for p in &files {
        // A file whose name matches several nodes is skipped: the measurement is of the rest.
        let Ok(rows) = snap.symbols_in(&format!("remotion:{p}"), &At::Now) else {
            continue;
        };
        listed += 1;
        pairs += rows.iter().map(|r| u64::from(r.callees)).sum::<u64>();
    }
    let resolve_s = t.elapsed().as_secs_f64();

    // One interval per stretch an edge lasts. An edge lasts as long as its caller's blob and its
    // callee's stay as they are, so it is bounded above by one stretch per version of the file
    // that makes the call, and below by one per edge.
    let per_file = pairs as f64 / listed.max(1) as f64;
    let upper_intervals = (per_file * source_versions as f64) as u64;
    let low = pairs * (LINK_ROW + INTERVAL_ROW);
    let high = pairs * LINK_ROW + upper_intervals * INTERVAL_ROW;
    let base = index_bytes as u64 - symbol_bytes;
    println!(
        "symbols: sync {sync_s:.1} s, resolving {listed} files took {resolve_s:.1} s\n\
         symbols: {blobs} blobs with symbols, {defs} defs, {calls} call refs, {names} names\n\
         symbols: defs and refs take {symbol_bytes} bytes ({:.1}% of the {index_bytes} byte index; \
         the index without them is {base})\n\
         symbols: {pairs} caller/callee pairs at the tip over {listed} files ({per_file:.1} a file), \
         {source_versions} source blob versions; the index has {links} links and {intervals} intervals\n\
         symbols: call intervals would add {low} to {high} bytes = {:.2}x to {:.2}x the index \
         (the doc's line: more than 2x means resolve on request)",
        100.0 * symbol_bytes as f64 / index_bytes as f64,
        low as f64 / base as f64,
        high as f64 / base as f64,
    );
    assert!(defs > 0 && calls > 0, "remotion has functions and calls");
}
