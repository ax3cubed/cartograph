//! IDX-24: a branch overlay is main as of the merge base plus the overlay's rows, and equals a
//! from-scratch index of the branch head, at its head and at every commit on the way.

use std::collections::BTreeSet;
use std::path::Path;

use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::overlay::{MAX_OVERLAYS, OverlayError, overlay};
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{Limits, PathLink, Store};
use cartograph_store::Index;

type Links = BTreeSet<(String, String, String)>;

struct Rig {
    d: tempfile::TempDir,
    f: Fixture,
    ws: Workspace,
    cache: FactCache,
}

fn spec(path: &Path, branch: &str) -> RepoSpec {
    RepoSpec {
        name: "repo".into(),
        path: path.to_owned(),
        branch: Some(branch.into()),
        ..Default::default()
    }
}

fn run(w: &Workspace, cache: &mut FactCache) {
    match sync(w, &SyncOptions::default(), cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
}

impl Rig {
    /// main: a.ts and c.ts import b.ts, e.ts imports a.ts; then `feature` is cut from the second
    /// commit, so main has more to say after the base.
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let mut f = Fixture::init(&d.path().join("repo"));
        f.write("package.json", r#"{"name":"app"}"#);
        f.write("src/a.ts", "import './b';\nexport const a = 1;\n");
        f.write("src/b.ts", "export const b = 1;\n");
        f.write("src/c.ts", "import './b';\nexport const c = 1;\n");
        f.commit("m1");
        f.write("src/e.ts", "import './a';\nexport const e = 1;\n");
        f.commit("m2");
        f.git(&["branch", "feature"]);
        let ws = Workspace {
            dir: d.path().join("ws"),
            repos: vec![spec(&f.dir, "main")],
            ..Default::default()
        };
        let cache = FactCache::open(&d.path().join("facts.db")).unwrap();
        Self { d, f, ws, cache }
    }

    fn sync(&mut self) {
        run(&self.ws, &mut self.cache);
    }

    fn on(&self, branch: &str) {
        self.f.git(&["checkout", "-q", branch]);
    }

    /// Main moves on after the base.
    fn main_moves(&mut self) {
        self.on("main");
        self.f
            .write("src/f.ts", "import './e';\nexport const f = 1;\n");
        self.f.commit("m3");
        self.f.write("src/b.ts", "export const b = 2;\n");
        self.f.commit("m4");
        // A move since the base: the undo has to bring the old path back.
        self.f.remove("src/e.ts");
        self.f
            .write("src/e2.ts", "import './a';\nexport const e = 1;\n");
        self.f
            .write("src/f.ts", "import './e2';\nexport const f = 1;\n");
        self.f.commit("m5");
    }

    /// Five commits on `feature`: a new file, an import swapped, a file deleted, a rename.
    fn feature_work(&mut self) {
        self.on("feature");
        self.f.write(
            "src/d.ts",
            "import './a';\nimport './c';\nexport const d = 1;\n",
        );
        self.f.commit("f1");
        self.f
            .write("src/a.ts", "import './c';\nexport const a = 1;\n");
        self.f.commit("f2");
        self.f.remove("src/b.ts");
        self.f.commit("f3");
        self.f.remove("src/c.ts");
        self.f.write("src/c2.ts", "export const c = 1;\n");
        self.f
            .write("src/a.ts", "import './c2';\nexport const a = 1;\n");
        self.f.write(
            "src/d.ts",
            "import './a';\nimport './c2';\nexport const d = 1;\n",
        );
        self.f.commit("f4");
    }

    fn links_of(
        &self,
        ws: &Workspace,
        f: impl FnOnce(&cartograph_query::Snapshot) -> Vec<PathLink>,
    ) -> Links {
        let store = Store::open_path(&ws.index_path()).unwrap();
        let snap = store.snapshot(Limits::default()).unwrap();
        f(&snap)
            .into_iter()
            .map(|l| (l.kind, l.src, l.dst))
            .collect()
    }

    /// The links of a from-scratch index of `rev`.
    fn scratch(&mut self, rev: &str) -> Links {
        let name = format!("oracle-{}", &rev[..10.min(rev.len())]);
        self.f.git(&["branch", "-f", &name, rev]);
        let ws = Workspace {
            dir: self.d.path().join(format!("fresh-{name}")),
            repos: vec![spec(&self.f.dir, &name)],
            ..Default::default()
        };
        run(&ws, &mut self.cache);
        let seq: i64 = Index::open_read(&ws.index_path())
            .unwrap()
            .conn
            .query_row("SELECT max(seq) FROM commits", [], |r| r.get(0))
            .unwrap();
        self.links_of(&ws, |s| s.path_links(seq).unwrap())
    }

    fn overlay_links(&self, id: i64, step: Option<u32>) -> Links {
        self.links_of(&self.ws, |s| s.links_as_of_overlay(id, step).unwrap())
    }

    fn count(&self, sql: &str) -> i64 {
        Index::open_read(&self.ws.index_path())
            .unwrap()
            .conn
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    fn make(&mut self, rev: &str) -> i64 {
        overlay(&self.ws, "repo", rev, &mut self.cache).unwrap().0
    }

    /// The overlay at its head and at each of its commits equals a from-scratch index there.
    fn check_oracle(&mut self, id: i64, rev: &str) {
        let shas = self.f.git(&[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("main..{rev}"),
        ]);
        let first_parent: Vec<&str> = shas.lines().collect();
        // The overlay starts at the merge base on the ref's first-parent chain.
        let base = self.f.git(&["rev-parse", &format!("{}^", first_parent[0])]);
        let want = self.scratch(&base);
        assert_eq!(self.overlay_links(id, Some(0)), want, "at the base");
        for (i, sha) in first_parent.iter().enumerate() {
            let want = self.scratch(sha);
            assert_eq!(
                self.overlay_links(id, Some(i as u32 + 1)),
                want,
                "at commit {} of the overlay",
                i + 1
            );
        }
        assert_eq!(
            self.overlay_links(id, None),
            self.scratch(&self.f.git(&["rev-parse", rev])),
            "at the head"
        );
    }
}

fn l(kind: &str, src: &str, dst: &str) -> (String, String, String) {
    (kind.into(), src.into(), dst.into())
}

#[test]
fn main_as_of_the_base_plus_the_overlay_equals_a_from_scratch_index_of_the_head() {
    let mut r = Rig::new();
    r.main_moves();
    r.feature_work();
    r.on("main");
    r.sync();
    // The state at the base is the head's with the steps since undone (the snapshot is there).
    assert!(r.ws.snapshot_path().exists());
    let id = r.make("feature");
    r.check_oracle(id, "feature");
    // The overlay hid and opened links of its own.
    assert!(r.count("SELECT count(*) FROM overlay_interval WHERE mask = 1") > 0);
    assert!(r.count("SELECT count(*) FROM overlay_interval WHERE mask = 0") > 0);
    assert_eq!(r.count("SELECT steps FROM branch"), 4);
    assert_eq!(r.count("SELECT count(*) FROM overlay_commit"), 4);
    let head = r.overlay_links(id, None);
    assert!(head.contains(&l("import", "src/d.ts", "src/c2.ts")));
    assert!(!head.contains(&l("import", "src/a.ts", "src/b.ts")));
    // Main's own links are untouched by it.
    let main_now = r.links_of(&r.ws, |s| {
        let seq = s.path_links(i64::MAX).unwrap();
        assert!(seq.iter().any(|l| l.src == "src/f.ts"));
        seq
    });
    assert!(main_now.contains(&l("import", "src/a.ts", "src/b.ts")));
}

#[test]
fn the_base_read_from_the_index_by_range_gives_the_same_overlay() {
    let mut r = Rig::new();
    r.main_moves();
    r.feature_work();
    r.on("main");
    r.sync();
    // No snapshot: the tree as of the base is an as-of scan of file_version.
    std::fs::remove_file(r.ws.snapshot_path()).unwrap();
    let id = r.make("feature");
    r.check_oracle(id, "feature");
}

#[test]
fn a_ref_cut_at_the_tip_of_main_works_from_the_snapshot_without_undoing_anything() {
    let mut r = Rig::new();
    r.main_moves();
    r.sync();
    r.f.git(&["branch", "tip"]);
    r.on("tip");
    r.f.write("src/g.ts", "import './f';\n");
    r.f.commit("g1");
    r.f.write("src/f.ts", "export const f = 2;\n");
    r.f.commit("g2");
    r.on("main");
    let id = r.make("tip");
    r.check_oracle(id, "tip");
}

#[test]
fn an_overlay_is_created_moved_rebased_merged_and_deleted() {
    let mut r = Rig::new();
    r.on("feature");
    r.f.write("src/d.ts", "import './a';\n");
    r.f.commit("f1");
    r.on("main");
    r.sync();

    // Create.
    let id = r.make("feature");
    assert_eq!(r.count("SELECT count(*) FROM branch"), 1);
    r.check_oracle(id, "feature");
    // The same request again changes nothing.
    assert_eq!(r.make("feature"), id);
    assert_eq!(r.count("SELECT count(*) FROM overlay_interval"), 1);

    // Move: a commit on the branch appends. The rows of the first one are still there, and the
    // link it opened was closed by the new commit.
    r.on("feature");
    r.f.write("src/d.ts", "import './c';\n");
    r.f.commit("f2");
    r.on("main");
    assert_eq!(r.make("feature"), id);
    assert_eq!(r.count("SELECT steps FROM branch"), 2);
    assert_eq!(r.count("SELECT count(*) FROM overlay_commit"), 2);
    assert_eq!(
        r.count("SELECT to_n FROM overlay_interval WHERE dst = 'src/a.ts'"),
        2
    );
    r.check_oracle(id, "feature");

    // Rebase: the branch is cut again from a newer main, so its base moves and it is rebuilt.
    r.main_moves();
    r.sync();
    let old_base = r.count("SELECT base_seq FROM branch");
    r.f.git(&["checkout", "-q", "-B", "feature", "main"]);
    r.f.write("src/d.ts", "import './f';\n");
    r.f.commit("f1 again");
    r.on("main");
    assert_eq!(r.make("feature"), id);
    assert!(r.count("SELECT base_seq FROM branch") > old_base);
    assert_eq!(r.count("SELECT steps FROM branch"), 1);
    assert_eq!(r.count("SELECT count(*) FROM overlay_commit"), 1);
    r.check_oracle(id, "feature");

    // A rewrite on the same base (an amend) also rebuilds.
    r.on("feature");
    r.f.write("src/d.ts", "import './e2';\n");
    r.f.git(&["add", "-A"]);
    r.f.git(&["commit", "-q", "--amend", "-m", "f1 amended"]);
    r.on("main");
    assert_eq!(r.make("feature"), id);
    r.check_oracle(id, "feature");

    // Merge: main takes the branch, and the next sync drops the overlay.
    r.f.git(&["merge", "--no-ff", "-q", "-m", "merge feature", "feature"]);
    r.sync();
    assert_eq!(r.count("SELECT count(*) FROM branch"), 0);
    assert_eq!(r.count("SELECT count(*) FROM overlay_interval"), 0);
    assert_eq!(r.count("SELECT count(*) FROM overlay_commit"), 0);
    // Main holds the links.
    let main = r.links_of(&r.ws, |s| s.path_links(i64::MAX).unwrap());
    assert!(main.contains(&l("import", "src/d.ts", "src/e2.ts")));
    // And asking for it now is an error that says so.
    assert!(matches!(
        overlay(&r.ws, "repo", "feature", &mut r.cache),
        Err(OverlayError::Merged(_))
    ));
}

#[test]
fn a_deleted_ref_loses_its_overlay_at_the_next_sync_or_the_next_request() {
    let mut r = Rig::new();
    for b in ["one", "two"] {
        r.f.git(&["checkout", "-q", "-B", b, "main"]);
        r.f.write(&format!("src/{b}.ts"), "import './a';\n");
        r.f.commit(b);
    }
    r.on("main");
    r.sync();
    r.make("one");
    r.make("two");
    assert_eq!(r.count("SELECT count(*) FROM branch"), 2);
    r.f.git(&["branch", "-D", "one"]);
    r.sync();
    assert_eq!(r.count("SELECT count(*) FROM branch"), 1);
    assert_eq!(r.count("SELECT count(*) FROM branch WHERE ref = 'two'"), 1);
    r.f.git(&["branch", "-D", "two"]);
    assert!(matches!(
        overlay(&r.ws, "repo", "two", &mut r.cache),
        Err(OverlayError::NoRef(_))
    ));
    assert_eq!(r.count("SELECT count(*) FROM branch"), 0);
}

#[test]
fn at_most_twenty_overlays_are_kept_and_the_least_recently_used_goes() {
    let mut r = Rig::new();
    for i in 0..=MAX_OVERLAYS {
        r.f.git(&["checkout", "-q", "-B", &format!("b{i}"), "main"]);
        r.f.write(&format!("src/x{i}.ts"), "import './a';\n");
        r.f.commit(&format!("x{i}"));
    }
    r.on("main");
    r.sync();
    for i in 0..MAX_OVERLAYS {
        r.make(&format!("b{i}"));
    }
    assert_eq!(r.count("SELECT count(*) FROM branch"), MAX_OVERLAYS);
    // b0 is used again, so b1 is the one that has gone unused longest.
    r.make("b0");
    r.make(&format!("b{MAX_OVERLAYS}"));
    assert_eq!(r.count("SELECT count(*) FROM branch"), MAX_OVERLAYS);
    assert_eq!(r.count("SELECT count(*) FROM branch WHERE ref = 'b1'"), 0);
    assert_eq!(r.count("SELECT count(*) FROM branch WHERE ref = 'b0'"), 1);
    // The evicted overlay's rows went with it.
    assert_eq!(
        r.count(
            "SELECT count(*) FROM overlay_interval WHERE branch NOT IN (SELECT id FROM branch)"
        ),
        0
    );
}

#[test]
fn a_base_past_the_indexed_commit_syncs_first() {
    let mut r = Rig::new();
    r.sync();
    // Main moves on, unsynced, and the branch is cut from the new tip.
    r.main_moves();
    r.f.git(&["checkout", "-q", "-B", "late", "main"]);
    r.f.write("src/h.ts", "import './f';\nimport './b';\n");
    r.f.commit("h1");
    r.on("main");
    let behind = r.count("SELECT max(seq) FROM commits");
    let id = r.make("late");
    assert!(r.count("SELECT max(seq) FROM commits") > behind);
    r.check_oracle(id, "late");
}

#[test]
fn refs_that_could_reach_beyond_a_commit_are_refused_before_git_sees_them() {
    let mut r = Rig::new();
    r.sync();
    for bad in [
        "",
        "--upload-pack=x",
        "-h",
        "a b",
        ":/fix",
        "HEAD@{1}",
        "main:src/a.ts",
        "main..feature",
        "a;b",
        "$(id)",
        "x\0y",
        "/etc/passwd",
        &"a".repeat(300),
    ] {
        assert!(
            matches!(
                overlay(&r.ws, "repo", bad, &mut r.cache),
                Err(OverlayError::BadRef(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        overlay(&r.ws, "nope", "feature", &mut r.cache),
        Err(OverlayError::UnknownRepo(_))
    ));
    // A tag-like name with ~ and ^ is fine.
    r.on("feature");
    r.f.write("src/d.ts", "import './a';\n");
    r.f.commit("f1");
    r.on("main");
    r.make("feature");
    assert!(overlay(&r.ws, "repo", "feature~0", &mut r.cache).is_ok());
}

#[test]
fn a_sync_with_no_overlays_leaves_the_overlay_tables_empty() {
    let mut r = Rig::new();
    r.sync();
    r.main_moves();
    r.sync();
    for t in ["branch", "overlay_commit", "overlay_interval"] {
        assert_eq!(r.count(&format!("SELECT count(*) FROM {t}")), 0);
    }
}
