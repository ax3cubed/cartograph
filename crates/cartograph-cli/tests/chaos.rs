//! HD-08, crash and fault injection against the real binary. `cargo xtask chaos` runs this file
//! (with `--features failpoints`, which the fault tests at the end need) and the rebuild kill loop
//! in `cartograph-index/tests/writer.rs`.
//!
//! It builds on HD-06's kill test in `props.rs` (SIGKILL at random points, then `quick_check` and
//! the next sync's fact hash) and adds what that does not check: after each kill the index opens
//! and holds a whole commit prefix, and the writer lock is free. Then SIGINT and cancel, a failed
//! write at each write site, damaged index files, and two syncs at once.
//!
//! `CARTOGRAPH_CHAOS_KILLS` sets the kill count (25 here, 1,000 in the gate); `CARTOGRAPH_KILL_SEED`
//! replays a run. Windows can't send SIGKILL or SIGINT from std: its kills are `TerminateProcess`
//! and the SIGINT test is not built there.

#[path = "../../../fixtures/gen/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use cartograph_fixtures::fact_hash;
use cartograph_git::fixture::Fixture;
use cartograph_store::rusqlite::{Connection, OpenFlags};
use cartograph_store::writer::{WriterLock, request_cancel};
use cartograph_store::{Index, StoreError};
use support::{import, wide_history};

fn kills() -> u32 {
    std::env::var("CARTOGRAPH_CHAOS_KILLS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(25)
}

fn seed() -> u64 {
    std::env::var("CARTOGRAPH_KILL_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
}

/// A tiny seeded generator, so a failing point can be replayed from the printed seed.
fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn cartograph(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cartograph"));
    c.args(args)
        .env("CARTOGRAPH_HOME", home)
        .env_remove("FAILPOINTS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    c
}

fn run_ok(home: &Path, args: &[&str]) {
    let o = cartograph(home, args).output().unwrap();
    assert!(
        o.status.success(),
        "cartograph {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn ws_dir(home: &Path) -> PathBuf {
    let found: Vec<PathBuf> = std::fs::read_dir(home.join("workspaces"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("index.cartograph").is_file())
        .collect();
    assert_eq!(found.len(), 1, "one workspace in {}", home.display());
    found.into_iter().next().unwrap()
}

fn the_index(home: &Path) -> PathBuf {
    ws_dir(home).join("index.cartograph")
}

fn hash_of(home: &Path) -> String {
    fact_hash(&the_index(home))
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The index of `home`: opens (which runs `quick_check`), and returns its commit count.
fn commits_of(home: &Path, what: &str) -> i64 {
    let ix = Index::open_read(&the_index(home)).unwrap_or_else(|e| panic!("{what}: {e:?}"));
    scalar(&ix.conn, "SELECT count(*) FROM commits")
}

fn fact_cache_ok(home: &Path) -> i64 {
    let p = home.join("cache/facts.db");
    let c = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let check: String = c
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .unwrap_or_else(|e| e.to_string());
    assert_eq!(check, "ok", "the fact cache");
    scalar(&c, "SELECT count(*) FROM fact")
}

/// The B2 lock is free: another writer takes it at once (the kernel released a dead one's).
fn assert_lock_free(home: &Path, what: &str) {
    let lock = WriterLock::try_acquire(&ws_dir(home)).unwrap();
    assert!(lock.is_some(), "{what}: the writer lock is still held");
}

/// A workspace with an index of main~100 (`base`), the repo at its tip, and the fact hash of a
/// clean sync of the whole history (`want`).
struct Setup {
    _dir: tempfile::TempDir,
    repo: String,
    base: PathBuf,
    base_commits: i64,
    full_commits: i64,
    base_hash: String,
    want: String,
}

impl Setup {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        import(&repo, &wide_history(150, 120));
        let f = Fixture::init(&repo);
        let tip = f.git(&["rev-parse", "main"]);
        let old = f.git(&["rev-parse", "main~100"]);
        let repo_s = repo.to_str().unwrap().to_owned();
        let clean = d.path().join("clean");
        run_ok(&clean, &["init", &repo_s]);
        run_ok(&clean, &["sync", &repo_s]);
        let want = hash_of(&clean);
        let full_commits = commits_of(&clean, "the clean run");
        let base = d.path().join("base");
        f.git(&["update-ref", "refs/heads/main", &old]);
        run_ok(&base, &["init", &repo_s]);
        run_ok(&base, &["sync", &repo_s]);
        f.git(&["update-ref", "refs/heads/main", &tip]);
        let base_hash = hash_of(&base);
        let base_commits = commits_of(&base, "the base");
        assert!(base_commits < full_commits);
        Self {
            _dir: d,
            repo: repo_s,
            base,
            base_commits,
            full_commits,
            base_hash,
            want,
        }
    }

    /// A fresh copy of the base workspace, with the data folder at its own path.
    fn home(&self, name: &str) -> PathBuf {
        let home = self._dir.path().join(name);
        let _ = std::fs::remove_dir_all(&home);
        copy_dir(&self.base, &home);
        home
    }

    fn sync(&self, home: &Path) -> Command {
        cartograph(home, &["sync", &self.repo])
    }

    /// What every interrupted or failed run must leave: the index opens and holds a whole prefix of
    /// the history, the lock is free and the fact cache is sound; the next sync ends with the hash
    /// of a clean run. Returns the commit count the index was left with.
    fn assert_recovers(&self, home: &Path, what: &str) -> i64 {
        let n = commits_of(home, what);
        assert!(
            (self.base_commits..=self.full_commits).contains(&n),
            "{what}: {n} commits is not a prefix of {}..{}",
            self.base_commits,
            self.full_commits
        );
        // The last committed batch is shown whole: nothing past it, and the rows agree on it.
        let ix = Index::open_read(&the_index(home)).unwrap();
        assert_eq!(
            scalar(
                &ix.conn,
                "SELECT count(*) FROM commits WHERE seq >= (SELECT max(seq) + 1 FROM commits)"
            ),
            0
        );
        if n == self.base_commits {
            assert_eq!(
                hash_of(home),
                self.base_hash,
                "{what}: the old index changed"
            );
        } else if n == self.full_commits {
            assert_eq!(
                hash_of(home),
                self.want,
                "{what}: the finished index differs"
            );
        }
        drop(ix);
        assert_lock_free(home, what);
        fact_cache_ok(home);
        run_ok(home, &["sync", &self.repo]);
        assert_eq!(hash_of(home), self.want, "{what}: the sync after it");
        n
    }
}

/// Runs `cmd` for `at`, then ends it. SIGKILL on Unix, `TerminateProcess` on Windows. True if it
/// was still running.
fn kill_after(mut child: Child, at: Duration) -> bool {
    std::thread::sleep(at);
    let running = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    running
}

fn full_duration(s: &Setup) -> Duration {
    let home = s.home("timing");
    let t = Instant::now();
    run_ok(&home, &["sync", &s.repo]);
    t.elapsed()
}

#[test]
fn kill_loop_sigkill_at_random_points_of_a_sync() {
    let s = Setup::new();
    let full = full_duration(&s);
    let mut rng = seed();
    eprintln!("kill seed {rng} (CARTOGRAPH_KILL_SEED), full sync {full:?}");
    let home = s.home("home");
    let (mut cut, mut partial) = (0, 0);
    for i in 0..kills() {
        let _ = std::fs::remove_dir_all(&home);
        copy_dir(&s.base, &home);
        let at = Duration::from_micros(next(&mut rng) % full.as_micros().max(1) as u64);
        let child = s.sync(&home).stderr(Stdio::null()).spawn().unwrap();
        cut += u32::from(kill_after(child, at));
        let n = s.assert_recovers(&home, &format!("kill {i} after {at:?}"));
        partial += u32::from(n != s.base_commits && n != s.full_commits);
    }
    eprintln!(
        "{} kills: {cut} cut a sync short, {partial} left a partial batch",
        kills()
    );
    assert!(
        cut > 0,
        "no sync was cut short; the kill points are too late"
    );
}

/// SIGINT is a crash to the writer (it has no handler): the WAL makes that safe. The previous index
/// stays readable, and what the run parsed stays in the fact cache (E5).
#[cfg(unix)]
#[test]
fn kill_loop_sigint_keeps_the_index_and_the_cache() {
    let s = Setup::new();
    let full = full_duration(&s);
    let mut rng = seed() ^ 0x51_6e_17;
    let home = s.home("home");
    let cached_before = fact_cache_ok(&home);
    for i in 0..(kills() / 10).max(10) {
        let _ = std::fs::remove_dir_all(&home);
        copy_dir(&s.base, &home);
        let at = Duration::from_micros(next(&mut rng) % full.as_micros().max(1) as u64);
        let mut child = s.sync(&home).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(at);
        let _ = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status();
        let _ = child.wait();
        assert!(
            fact_cache_ok(&home) >= cached_before,
            "SIGINT {i} after {at:?} lost cached facts"
        );
        s.assert_recovers(&home, &format!("SIGINT {i} after {at:?}"));
    }
}

/// A cancel (the cancel file `cartograph sync --cancel` and the app write) stops the run after its
/// current batch and leaves a readable index; the next sync finishes the work.
#[test]
fn cancel_keeps_the_index_readable_and_the_next_sync_finishes() {
    let s = Setup::new();
    let full = full_duration(&s);
    let mut rng = seed() ^ 0xca_9ce1;
    let home = s.home("home");
    for i in 0..10 {
        let _ = std::fs::remove_dir_all(&home);
        copy_dir(&s.base, &home);
        let at = Duration::from_micros(next(&mut rng) % full.as_micros().max(1) as u64);
        let mut child = s.sync(&home).stderr(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(at);
        request_cancel(&ws_dir(&home)).unwrap();
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "cancel {i}: the run did not stop"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = child.wait().unwrap();
        assert!(
            matches!(status.code(), Some(0 | 1)),
            "cancel {i} after {at:?}: {status}"
        );
        s.assert_recovers(&home, &format!("cancel {i} after {at:?}"));
    }
}

/// D2: the second of two syncs sets the dirty flag and exits 0; the first runs one more round
/// before it lets go, so no request is lost and no flag is left set.
#[test]
fn two_syncs_at_once_the_second_exits_0_and_the_first_covers_it() {
    let s = Setup::new();
    for round in 0..5 {
        let home = s.home("home");
        let mut first = s.sync(&home).stderr(Stdio::piped()).spawn().unwrap();
        let dir = ws_dir(&home);
        // The second starts once the first holds the lock.
        let t = Instant::now();
        while WriterLock::try_acquire(&dir).unwrap().is_some() {
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "the first sync never took the lock"
            );
            if first.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let second = s.sync(&home).output().unwrap();
        assert!(
            second.status.success(),
            "round {round}: the second sync failed: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        let out = first.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "round {round}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !dir.join("dirty").exists(),
            "round {round}: a dirty flag was left set"
        );
        assert_lock_free(&home, "two syncs");
        assert_eq!(hash_of(&home), s.want, "round {round}");
    }
}

/// The index file under `home`, damaged by `f`; then every command that reads it must fail with the
/// rebuild command, or succeed, and never panic.
fn damaged_run(s: &Setup, name: &str, f: impl FnOnce(&mut Vec<u8>)) -> (PathBuf, Vec<u8>) {
    let home = s.home(name);
    let ix = the_index(&home);
    let mut bytes = std::fs::read(&ix).unwrap();
    f(&mut bytes);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", ix.display()));
    }
    std::fs::write(&ix, &bytes).unwrap();
    (home, bytes)
}

fn assert_no_panic(o: &std::process::Output, what: &str) {
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        matches!(o.status.code(), Some(0..=3)),
        "{what}: ended with {} ({err})",
        o.status
    );
    assert!(!err.contains("panicked"), "{what}: panicked: {err}");
}

#[test]
fn corrupt_truncated_index_is_cant_be_read_with_the_rebuild_command() {
    let s = Setup::new();
    let len = std::fs::metadata(the_index(&s.base)).unwrap().len() as usize;
    for keep in [
        0,
        1,
        16,
        99,
        100,
        4096,
        8192,
        len / 3,
        len / 2,
        len - 4096,
        len - 1,
    ] {
        let (home, _) = damaged_run(&s, "trunc", |b| b.truncate(keep));
        // The library: an error, not a panic, and not a file that opens.
        let e = Index::open_read(&the_index(&home))
            .err()
            .unwrap_or_else(|| panic!("a file cut to {keep} of {len} bytes opened"));
        assert!(
            matches!(
                e,
                StoreError::NotAnIndex { .. } | StoreError::Damaged { .. }
            ),
            "cut to {keep}: {e:?}"
        );
        // The binary: the message names the rebuild command.
        let o = cartograph(&home, &["sync", &s.repo]).output().unwrap();
        assert_no_panic(&o, &format!("sync, cut to {keep}"));
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "sync, cut to {keep}: {err}");
        // Under 16 bytes there is no SQLite magic left to tell a cut index from any other file
        // (an empty file is "not an index" by the open rules), so only the longer cuts get the
        // rebuild command.
        if keep >= 16 {
            assert!(
                err.contains("cartograph index --rebuild"),
                "cut to {keep}: {err}"
            );
        }
        let o = cartograph(&home, &["status"]).output().unwrap();
        assert_no_panic(&o, &format!("status, cut to {keep}"));
    }
}

#[test]
fn corrupt_bit_flips_never_panic_and_a_flip_in_the_header_is_cant_be_read() {
    let s = Setup::new();
    // The header and the schema page: SQLite or the open rules must refuse these.
    for off in [0usize, 5, 15, 16, 18, 21, 28, 44, 56, 60, 68, 72] {
        let (home, _) = damaged_run(&s, "flip", |b| b[off] ^= 0x01);
        let r = Index::open_read(&the_index(&home));
        let o = cartograph(&home, &["sync", &s.repo]).output().unwrap();
        assert_no_panic(&o, &format!("sync, bit flipped at {off}"));
        if let Err(e) = r {
            // An error from the open rules, with the rebuild command in the report.
            assert!(
                matches!(
                    e,
                    StoreError::NotAnIndex { .. }
                        | StoreError::Damaged { .. }
                        | StoreError::TooNew { .. }
                        | StoreError::Sqlite { .. }
                ),
                "flip at {off}: {e:?}"
            );
            assert_eq!(o.status.code(), Some(1), "flip at {off}");
        }
    }
    // Anywhere in the file: some flips land in free pages or payload bytes that quick_check can't
    // judge, so those may open; none may panic, and the ones that fail name the rebuild command.
    let len = std::fs::metadata(the_index(&s.base)).unwrap().len() as usize;
    let mut rng = seed() ^ 0xf11b;
    let (mut refused, mut opened) = (0, 0);
    for i in 0..60 {
        let off = (next(&mut rng) as usize) % len;
        let bit = 1u8 << (next(&mut rng) % 8);
        let (home, _) = damaged_run(&s, "flip", |b| b[off] ^= bit);
        let o = cartograph(&home, &["sync", &s.repo]).output().unwrap();
        assert_no_panic(&o, &format!("flip {i} at {off}"));
        let err = String::from_utf8_lossy(&o.stderr);
        if o.status.code() == Some(1) && err.contains("damaged") {
            assert!(
                err.contains("cartograph index --rebuild"),
                "flip {i} at {off}: {err}"
            );
            refused += 1;
        } else {
            opened += 1;
        }
        let o = cartograph(&home, &["status"]).output().unwrap();
        assert_no_panic(&o, &format!("status, flip {i} at {off}"));
    }
    eprintln!("60 flips: {refused} refused as damaged, {opened} did not trip quick_check");
}

#[cfg(unix)]
#[test]
fn fault_read_only_workspace_folder_fails_cleanly() {
    use std::os::unix::fs::PermissionsExt;
    let s = Setup::new();
    let home = s.home("home");
    let dir = ws_dir(&home);
    let set = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    // The index file itself read-only too: a sync must not get around either.
    let ix = the_index(&home);
    std::fs::set_permissions(&ix, std::fs::Permissions::from_mode(0o400)).unwrap();
    set(0o500);
    let o = s.sync(&home).output().unwrap();
    set(0o700);
    std::fs::set_permissions(&ix, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_no_panic(&o, "a read-only workspace folder");
    if o.status.code() == Some(1) {
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!err.is_empty());
    }
    // Whatever happened, the old index is intact and the next sync (writable again) finishes.
    s.assert_recovers(&home, "a read-only workspace folder");
}

/// A failed write at each write site (needs `--features failpoints`, as `cargo xtask chaos` builds
/// it). For every site and every kind of fault (disk full, read-only file system, failed fsync):
/// the command ends with a report, not a panic; the old index opens whole; the lock is free; and
/// the next sync, with the fault gone, ends with a clean run's fact hash.
#[cfg(feature = "failpoints")]
mod faults {
    use super::*;

    const KINDS: [&str; 3] = ["diskfull", "readonly", "fsync"];

    fn with_fault(home: &Path, args: &[&str], site: &str, kind: &str) -> std::process::Output {
        cartograph(home, args)
            .env("FAILPOINTS", format!("{site}=return({kind})"))
            .output()
            .unwrap()
    }

    fn report_is_clean(o: &std::process::Output, what: &str) {
        assert_no_panic(o, what);
        let err = String::from_utf8_lossy(&o.stderr);
        if o.status.code() == Some(1) {
            assert!(
                err.lines().count() >= 2,
                "{what}: no what/why/try report: {err}"
            );
            assert!(
                err.to_lowercase().contains("injected")
                    || err.contains("No space")
                    || err.contains("Read-only")
                    || err.contains("fsync")
                    || err.contains("disk")
                    || err.contains("full")
                    || err.contains("readonly")
                    || err.contains("I/O"),
                "{what}: the report does not say what failed: {err}"
            );
        }
    }

    /// Sync sites: each one that fails the sync leaves the old index; one that only costs a cache
    /// or a snapshot (a cache is safe to lose) lets the sync finish.
    #[test]
    fn fault_at_each_sync_write_site() {
        let s = Setup::new();
        for site in [
            "store::batch_commit",
            "store::batch_finish",
            "store::progress_write",
            "facts::cache_put",
            "index::snapshot_write",
        ] {
            for kind in KINDS {
                let what = format!("{site}={kind}");
                let home = s.home("home");
                let o = with_fault(&home, &["sync", &s.repo], site, kind);
                report_is_clean(&o, &what);
                let n = commits_of(&home, &what);
                if o.status.success() {
                    // A tolerated fault (a cache or snapshot): the sync's own result is whole.
                    assert_eq!(n, s.full_commits, "{what}");
                    assert_eq!(hash_of(&home), s.want, "{what}");
                } else {
                    assert_eq!(n, s.base_commits, "{what}: a failed batch left rows");
                    assert_eq!(hash_of(&home), s.base_hash, "{what}");
                }
                s.assert_recovers(&home, &what);
            }
        }
    }

    /// The rebuild's rename into place (B2): a failed fsync or rename leaves the old index.
    #[test]
    fn fault_at_each_rebuild_write_site() {
        let s = Setup::new();
        for site in ["store::install_fsync", "store::install_rename"] {
            for kind in KINDS {
                let what = format!("rebuild {site}={kind}");
                let home = s.home("home");
                let ix = the_index(&home);
                let args = [
                    "index",
                    "--rebuild",
                    "--yes",
                    "--out",
                    ix.to_str().unwrap(),
                    &s.repo,
                ];
                let o = with_fault(&home, &args, site, kind);
                report_is_clean(&o, &what);
                assert_ne!(
                    o.status.code(),
                    Some(0),
                    "{what}: a failed rename reported success"
                );
                assert_eq!(commits_of(&home, &what), s.base_commits, "{what}");
                assert_eq!(hash_of(&home), s.base_hash, "{what}: the old index changed");
                assert!(
                    !ws_dir(&home).join("index.cartograph.new").exists()
                        || Index::open_read(&the_index(&home)).is_ok(),
                    "{what}"
                );
                s.assert_recovers(&home, &what);
            }
        }
    }

    /// The registry (C4) is written by `init` through `write_private`: a failed fsync or rename
    /// leaves the registry as it was, parseable, and `init` works once the fault is gone.
    #[test]
    fn fault_at_each_registry_write_site() {
        let s = Setup::new();
        for site in ["core::write_private_fsync", "core::write_private_rename"] {
            for kind in KINDS {
                let what = format!("init {site}={kind}");
                let home = s.home("home");
                let registry = home.join("registry.toml");
                let before = std::fs::read(&registry).ok();
                // A second folder to register, so the registry has something to write.
                let other = s._dir.path().join("other");
                let mut f = Fixture::init(&other);
                f.write("a.ts", "export const a = 1;\n");
                f.commit("one");
                let o = with_fault(&home, &["init", other.to_str().unwrap()], site, kind);
                report_is_clean(&o, &what);
                assert_ne!(
                    o.status.code(),
                    Some(0),
                    "{what}: a failed write reported success"
                );
                assert_eq!(
                    std::fs::read(&registry).ok(),
                    before,
                    "{what}: the registry changed"
                );
                run_ok(&home, &["init", other.to_str().unwrap()]);
                assert!(registry.exists(), "{what}");
                let _ = std::fs::remove_dir_all(&other);
            }
        }
    }
}
