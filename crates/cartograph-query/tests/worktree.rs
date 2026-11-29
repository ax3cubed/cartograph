//! IDX-24: the working tree's delta on a dirty fixture reports the links the uncommitted files open
//! and close, equals a commit of the same files, and leaves everything on disk as it was.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_index::worktree::{Delta, FileState, MAX_FILES, WorktreeError, working_tree_delta};
use cartograph_query::{Limits, Store};
use cartograph_store::Index;

struct Rig {
    d: tempfile::TempDir,
    f: Fixture,
    ws: Workspace,
    cache: PathBuf,
}

/// A cache opened by the caller: opening one rewrites the file's header (the cache's own pragmas),
/// so the byte comparison is of what the call does while the cache is open.
type Open = FactCache;

fn run(w: &Workspace, cache: &Path) {
    let mut c = FactCache::open(cache).unwrap();
    match sync(w, &SyncOptions::default(), &mut c).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
}

impl Rig {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let mut f = Fixture::init(&d.path().join("repo"));
        f.write("package.json", r#"{"name":"app"}"#);
        f.write(".gitignore", "out.ts\nignored_dir/\n*.log\n!keep.log\n");
        f.write("src/a.ts", "import './b';\nexport const a = 1;\n");
        f.write("src/b.ts", "export const b = 1;\n");
        f.write("src/c.ts", "import './b';\nexport const c = 1;\n");
        f.write("src/keep.ts", "import './c';\nexport const k = 1;\n");
        f.commit("m1");
        let ws = Workspace {
            dir: d.path().join("ws"),
            repos: vec![RepoSpec {
                name: "repo".into(),
                path: f.dir.clone(),
                branch: Some("main".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let cache = d.path().join("cache").join("facts.db");
        run(&ws, &cache);
        Self { d, f, ws, cache }
    }

    fn delta(&self) -> Delta {
        let cache = FactCache::open(&self.cache).unwrap();
        working_tree_delta(&self.ws, "repo", &cache).unwrap()
    }

    fn open(&self) -> Open {
        FactCache::open(&self.cache).unwrap()
    }

    /// Every file under the data and repository folders, by path.
    fn disk(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let e = e.unwrap();
                let p = e.path();
                let t = e.file_type().unwrap();
                if t.is_dir() {
                    walk(&p, out);
                } else if t.is_symlink() {
                    out.insert(
                        p.clone(),
                        format!("-> {:?}", std::fs::read_link(&p).unwrap()).into(),
                    );
                } else {
                    let name = p.file_name().unwrap().to_string_lossy().into_owned();
                    let bytes = std::fs::read(&p).unwrap();
                    // Shared memory for readers, and a log with nothing in it, aren't content.
                    if name.ends_with("-shm") || (name.ends_with("-wal") && bytes.is_empty()) {
                        continue;
                    }
                    out.insert(p, bytes);
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.d.path(), &mut out);
        out
    }
}

fn pairs(v: &[cartograph_index::worktree::DeltaLink]) -> Vec<(String, String)> {
    v.iter()
        .map(|l| {
            assert_eq!(l.kind, "import");
            (l.src.clone(), l.dst.clone())
        })
        .collect()
}

fn p(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

#[test]
fn a_dirty_tree_reports_the_links_it_opens_and_closes_and_writes_nothing() {
    let mut r = Rig::new();
    let outside = r.d.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.ts"), "import './a';\n").unwrap();
    // Modified, untracked, and deleted.
    r.f.write("src/a.ts", "import './c';\nexport const a = 1;\n");
    r.f.write("src/new.ts", "import './a';\n");
    r.f.remove("src/keep.ts");
    // Ignored by a rule, by a rule in a folder, by a negation that doesn't apply, and not source.
    r.f.write("out.ts", "import './a';\n");
    r.f.write("ignored_dir/x.ts", "import './a';\n");
    r.f.write("src/ignored_dir/y.ts", "import './a';\n");
    r.f.write("README.md", "import './a';\n");
    // Links out of the tree are not followed.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.ts"), r.f.dir.join("src/link.ts")).unwrap();
        std::os::unix::fs::symlink(&outside, r.f.dir.join("src/linkdir")).unwrap();
        // A loop back up the tree.
        std::os::unix::fs::symlink("..", r.f.dir.join("src/up")).unwrap();
    }

    let cache = r.open();
    let before = r.disk();
    let delta = working_tree_delta(&r.ws, "repo", &cache).unwrap();
    assert_eq!(r.disk(), before, "nothing on disk changed");
    drop(cache);

    assert_eq!(
        pairs(&delta.opened),
        [p("src/a.ts", "src/c.ts"), p("src/new.ts", "src/a.ts")]
    );
    assert_eq!(
        pairs(&delta.closed),
        [p("src/a.ts", "src/b.ts"), p("src/keep.ts", "src/c.ts")]
    );
    assert_eq!(
        delta.files,
        [
            ("src/a.ts".to_owned(), FileState::Modified),
            ("src/keep.ts".to_owned(), FileState::Deleted),
            ("src/new.ts".to_owned(), FileState::Untracked),
        ]
    );
    assert!(!delta.capped);

    // The same files committed give the same difference in a from-scratch index.
    let before_links = r.links(&r.ws, "main");
    r.f.git(&["checkout", "-q", "-b", "dirty"]);
    r.f.commit("the working tree");
    let after_links = r.links(&r.fresh("dirty"), "dirty");
    let opened: Vec<_> = after_links.difference(&before_links).cloned().collect();
    let closed: Vec<_> = before_links.difference(&after_links).cloned().collect();
    assert_eq!(opened, pairs(&delta.opened));
    assert_eq!(closed, pairs(&delta.closed));
}

impl Rig {
    fn fresh(&self, branch: &str) -> Workspace {
        let ws = Workspace {
            dir: self.d.path().join(format!("fresh-{branch}")),
            repos: vec![RepoSpec {
                name: "repo".into(),
                path: self.f.dir.clone(),
                branch: Some(branch.into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        run(&ws, &self.cache);
        ws
    }

    fn links(&self, ws: &Workspace, _branch: &str) -> std::collections::BTreeSet<(String, String)> {
        let seq: i64 = Index::open_read(&ws.index_path())
            .unwrap()
            .conn
            .query_row("SELECT max(seq) FROM commits", [], |r| r.get(0))
            .unwrap();
        let store = Store::open_path(&ws.index_path()).unwrap();
        let snap = store.snapshot(Limits::default()).unwrap();
        snap.path_links(seq)
            .unwrap()
            .into_iter()
            .map(|l| (l.src, l.dst))
            .collect()
    }
}

#[test]
fn a_clean_tree_has_no_delta_and_the_index_and_cache_are_byte_identical() {
    let r = Rig::new();
    let cache = r.open();
    let before = r.disk();
    let d = working_tree_delta(&r.ws, "repo", &cache).unwrap();
    assert!(d.opened.is_empty() && d.closed.is_empty() && d.files.is_empty());
    assert_eq!(r.disk(), before);
}

#[test]
fn the_files_the_walk_keeps_follow_the_workspace_excludes_and_gitignore_negations() {
    let mut r = Rig::new();
    r.ws.exclude = vec!["src/gen/**".into()];
    r.f.write("src/gen/g.ts", "import '../a';\n");
    r.f.write("src/ok.ts", "import './a';\n");
    // `.git/info/exclude`, and a .gitignore of a folder.
    std::fs::write(r.f.dir.join(".git/info/exclude"), "secret.ts\n").unwrap();
    r.f.write("secret.ts", "import './src/a';\n");
    r.f.write("src/sub/.gitignore", "hidden.ts\n");
    r.f.write("src/sub/hidden.ts", "import '../a';\n");
    r.f.write("src/sub/shown.ts", "import '../a';\n");
    let d = r.delta();
    let files: Vec<_> = d.files.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(files, ["src/ok.ts", "src/sub/shown.ts"]);
}

#[test]
fn a_tracked_file_replaced_by_a_symlink_counts_as_deleted_not_read() {
    let r = Rig::new();
    let outside = r.d.path().join("outside.ts");
    std::fs::write(&outside, "import './src/a';\n").unwrap();
    std::fs::remove_file(r.f.dir.join("src/keep.ts")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, r.f.dir.join("src/keep.ts")).unwrap();
    let d = r.delta();
    assert_eq!(d.files, [("src/keep.ts".to_owned(), FileState::Deleted)]);
    assert!(d.opened.is_empty());
}

#[test]
fn no_more_than_the_file_cap_is_read() {
    let r = Rig::new();
    for i in 0..MAX_FILES + 10 {
        r.f.write(&format!("gen/f{i:05}.ts"), "import '../src/a';\n");
    }
    let d = r.delta();
    assert!(d.capped);
    // The four tracked files take part of the budget, and the cap is on files read.
    assert_eq!(d.read, MAX_FILES);
    assert!(d.files.len() < MAX_FILES + 10);
}

#[test]
fn a_file_over_a_megabyte_is_not_read() {
    let r = Rig::new();
    let big = format!("import './a';\n{}", "// pad\n".repeat(200_000));
    assert!(big.len() > 1_000_000);
    r.f.write("src/big.ts", &big);
    let d = r.delta();
    assert!(d.files.is_empty() && d.opened.is_empty());
}

#[test]
fn the_index_must_be_at_head() {
    let mut r = Rig::new();
    r.f.write("src/z.ts", "import './a';\n");
    r.f.commit("unsynced");
    let cache = FactCache::open(&r.cache).unwrap();
    assert!(matches!(
        working_tree_delta(&r.ws, "repo", &cache),
        Err(WorktreeError::IndexBehind { .. })
    ));
    assert!(matches!(
        working_tree_delta(&r.ws, "nope", &cache),
        Err(WorktreeError::UnknownRepo(_))
    ));
}
