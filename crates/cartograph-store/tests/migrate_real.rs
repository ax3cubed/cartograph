//! The format 6 migration on a real index: size and time before and after, and the fact hash
//! (hash v2) the same before and after. Run on a copy of a format 5 index built by an older binary:
//!
//! ```text
//! CARTOGRAPH_V5_INDEX=<index.cartograph> cargo test --release -p cartograph-store \
//!   --test migrate_real -- --ignored --nocapture
//! ```

use cartograph_store::migrate;
use cartograph_store::writer::WriterLock;
use cartograph_store::{FORMAT_VERSION, Index, State, fact_hash};

#[test]
#[ignore = "needs CARTOGRAPH_V5_INDEX pointing at a format 5 index"]
fn a_real_format_5_index_migrates() {
    let src = std::env::var("CARTOGRAPH_V5_INDEX").expect("CARTOGRAPH_V5_INDEX");
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("index.cartograph");
    std::fs::copy(&src, &p).unwrap();
    let before_len = std::fs::metadata(&p).unwrap().len();
    let before = {
        let ix = Index::open_read(&p).unwrap();
        assert_eq!(ix.state, State::NeedsMigrate);
        let t = std::time::Instant::now();
        let h = fact_hash(&ix.conn).unwrap();
        println!("hash v2 of the format 5 file: {h} in {:?}", t.elapsed());
        h
    };
    let lock = WriterLock::try_acquire(d.path()).unwrap().unwrap();
    let t = std::time::Instant::now();
    assert!(migrate::migrate(&lock, &p).unwrap());
    println!("migrated in {:?}", t.elapsed());
    let after_len = std::fs::metadata(&p).unwrap().len();
    let ix = Index::open_read(&p).unwrap();
    assert_eq!(ix.state, State::Current);
    let t = std::time::Instant::now();
    let after = fact_hash(&ix.conn).unwrap();
    println!(
        "hash v2 of the format {FORMAT_VERSION} file: {after} in {:?}",
        t.elapsed()
    );
    assert_eq!(after, before);
    let stored: String = ix
        .conn
        .query_row("SELECT value FROM meta WHERE key = 'fact_hash'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        stored,
        after.to_string(),
        "the migration stores the new hash"
    );
    let (facts, payloads): (i64, i64) = ix
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM fact), (SELECT count(*) FROM fact_payload)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    println!(
        "size {before_len} -> {after_len} bytes ({:.1}%); {facts} facts, {payloads} payloads",
        100.0 * (after_len as f64 - before_len as f64) / before_len as f64
    );
}
