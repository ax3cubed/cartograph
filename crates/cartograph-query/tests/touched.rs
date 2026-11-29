//! XS-26: a commit's hunks mapped to the symbols they touch, and what calls them. A hand check of a
//! small fixture: one function edited, one deleted outright (a deletion-only hunk), a caller that
//! is reached, a text file with hunks and no symbols, and a file whose hunks are gone from the
//! index, which is unknown and not "touched nothing".

use cartograph_api::types::{CommitSymbols, HunkStatus};
use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{Limits, Snapshot, Store};

const LIB1: &str = "export function a(x: number) {
  return x + 1;
}

export function b(x: number) {
  return a(x);
}

export function c() {
  return b(1);
}
";

const LIB2: &str = "export function a(x: number) {
  const y = x + 1;
  return y;
}

export function c() {
  return 1;
}
";

const MAIN: &str = "import { c } from \"./lib\";

export function main() {
  c();
}
";

fn setup() -> (tempfile::TempDir, Workspace, String) {
    let d = tempfile::tempdir().unwrap();
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write("app/package.json", r#"{"name":"app"}"#);
    f.write("app/src/lib.ts", LIB1);
    f.write("app/src/main.ts", MAIN);
    f.write("app/src/consts.ts", "export const X = 1;\n");
    f.commit("first");
    f.write("app/src/lib.ts", LIB2);
    f.write("app/src/consts.ts", "export const X = 2;\n");
    let second = f.commit("second");
    let w = Workspace {
        dir: d.path().join("ws"),
        repos: vec![RepoSpec {
            name: "repo".into(),
            path: f.dir.clone(),
            ..Default::default()
        }],
        services: vec![ServiceSpec {
            name: "app".into(),
            repo: "repo".into(),
            path: Some("app".into()),
        }],
        ..Default::default()
    };
    let mut cache = FactCache::open(&d.path().join("facts.db")).unwrap();
    match sync(&w, &SyncOptions::default(), &mut cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
    (d, w, second)
}

fn render(r: &CommitSymbols) -> String {
    let mut out = String::new();
    for f in &r.files {
        out += &format!("{} [{:?}]\n", f.path, f.status);
        for h in &f.hunks {
            out += &format!(
                "  @@ -{},{} +{},{} @@ {}\n",
                h.old_start,
                h.old_len,
                h.new_start,
                h.new_len,
                h.symbols
                    .iter()
                    .map(|s| s.0.split_once('~').unwrap().1)
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        for s in &f.symbols {
            out += &format!("  {} {:?} +{} -{}\n", s.name, s.change, s.added, s.removed);
        }
    }
    out += &format!(
        "unknown {}; touched {:?}; total {:?}\n",
        r.unknown_files, r.touched, r.total
    );
    for a in &r.reach {
        out += &format!(
            "reach {} {} {:?} depth {}\n",
            a.name, a.path, a.level, a.depth
        );
    }
    out
}

#[test]
fn a_commit_lists_the_symbols_its_hunks_touch_and_who_calls_them() {
    let (_d, w, second) = setup();
    let store = Store::open_path(&w.index_path()).unwrap();
    let snap: Snapshot<'_> = store.snapshot(Limits::default()).unwrap();
    let r = snap.commit_symbols(&second[..12]).unwrap();
    insta::assert_snapshot!(render(&r));

    // b() was deleted outright: git's hunk `-2,5 +2,2` covers a()'s body, the blank line and b()'s
    // first two lines, and the old side of it is what names b() (it is gone after the commit).
    let lib = r.files.iter().find(|f| f.path.ends_with("lib.ts")).unwrap();
    let b = lib.symbols.iter().find(|s| s.name == "b").unwrap();
    assert_eq!((b.added, b.removed), (0, 2));
    // The caller of the edited c() is reached.
    assert!(r.reach.iter().any(|a| a.name == "main" && a.depth == 1));
    // A text file with hunks and no symbols is mapped, not unknown.
    let notes = r
        .files
        .iter()
        .find(|f| f.path.ends_with("consts.ts"))
        .unwrap();
    assert_eq!(notes.status, HunkStatus::Mapped);
    assert!(notes.symbols.is_empty());
}

#[test]
fn a_file_with_no_hunk_rows_is_unknown_not_untouched() {
    let (_d, w, second) = setup();
    {
        let c = cartograph_store::rusqlite::Connection::open(w.index_path()).unwrap();
        c.execute(
            "DELETE FROM hunk WHERE file_id IN
               (SELECT file FROM file_path WHERE path LIKE '%lib.ts')",
            [],
        )
        .unwrap();
    }
    let store = Store::open_path(&w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();
    let r = snap.commit_symbols(&second[..12]).unwrap();
    let lib = r.files.iter().find(|f| f.path.ends_with("lib.ts")).unwrap();
    assert_eq!(lib.status, HunkStatus::Unknown);
    assert!(lib.hunks.is_empty() && lib.symbols.is_empty());
    assert_eq!(r.unknown_files, 1);
    assert_eq!(r.touched.symbols, 0);
}
