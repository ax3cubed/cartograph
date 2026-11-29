//! XS-21: commit impact and the `impact` query. The fixture's third commit swaps a direct read of
//! another service's table for an HTTP call (the XS-17 history, with two entrypoints in `web` that
//! reach the changed file): one link is removed, two are added (the HTTP link and an import of a
//! new helper), one of those joins two services, and the two entrypoints reach new nodes.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use cartograph_api::types::{EntrypointKind, FileChange, LinkKind};
use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::impact::{changes_of_ref, changes_of_working_tree, normalise_paths};
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{At, ImpactInput, Limits, Store};
use cartograph_store::Index;

const COMPOSE: &str = "services:\n  orders:\n    build: ./orders\n  web:\n    build: ./web\n";
const MIGRATION: &str = "CREATE TABLE orders (id int PRIMARY KEY, total int);\n";
const SERVER: &str = "import express from \"express\";\nconst app = express();\n\napp.get(\"/orders/:id\", (req, res) => res.json({}));\n";
const WEB_PKG: &str = r#"{"name":"web","bin":{"web-cli":"src/cli.ts"},"main":"src/index.ts"}"#;
const DIRECT: &str = "export const one = \"SELECT id, total FROM orders WHERE id = $1\";\n";
const VIA_HTTP: &str = "import { retry } from \"./retry\";\n\nexport function load(id: string) {\n  return retry(() => fetch(\"http://orders:8080/orders/\" + id));\n}\n";
const RETRY: &str = "export function retry(f: () => unknown) {\n  return f();\n}\n";
const CLI: &str = "import { load } from \"./report\";\n\nload(\"1\");\n";
const INDEX: &str = "export * from \"./report\";\n";

struct Rig {
    d: tempfile::TempDir,
    f: Fixture,
    w: Workspace,
    cache: PathBuf,
    shas: Vec<String>,
}

fn run(w: &Workspace, cache: &mut FactCache) {
    match sync(w, &SyncOptions::default(), cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
}

impl Rig {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let mut f = Fixture::init(&d.path().join("repo"));
        f.write("docker-compose.yml", COMPOSE);
        f.write("orders/package.json", r#"{"name":"orders"}"#);
        f.write("web/package.json", WEB_PKG);
        f.write("orders/db/migrations/001_init.sql", MIGRATION);
        f.write("orders/src/server.ts", SERVER);
        let mut shas = vec![f.commit("orders: schema and route")];
        f.write("web/src/report.ts", DIRECT);
        f.write("web/src/cli.ts", CLI);
        f.write("web/src/index.ts", INDEX);
        shas.push(f.commit("web: read the orders table"));
        f.write("web/src/report.ts", VIA_HTTP);
        f.write("web/src/retry.ts", RETRY);
        shas.push(f.commit("web: call the orders API"));
        let svc = |name: &str| ServiceSpec {
            name: name.into(),
            repo: "repo".into(),
            path: Some(name.into()),
        };
        let w = Workspace {
            dir: d.path().join("ws"),
            repos: vec![RepoSpec {
                name: "repo".into(),
                path: f.dir.clone(),
                branch: Some("main".into()),
                ..Default::default()
            }],
            services: vec![svc("orders"), svc("web")],
            ..Default::default()
        };
        let cache = d.path().join("facts.db");
        run(&w, &mut FactCache::open(&cache).unwrap());
        Self {
            d,
            f,
            w,
            cache,
            shas,
        }
    }

    fn store(&self) -> Store {
        Store::open_path(&self.w.index_path()).unwrap()
    }

    fn fact_hash(&self) -> String {
        cartograph_fixtures::fact_hash(&self.w.index_path())
    }
}

fn names(snap: &cartograph_query::Snapshot<'_>, ids: &[cartograph_core::NodeId]) -> Vec<String> {
    let mut v: Vec<String> = ids
        .iter()
        .map(|n| snap.node_detail(&n.0, &At::Now).unwrap().node.path)
        .collect();
    v.sort();
    v
}

#[test]
fn the_commit_that_swaps_a_table_read_for_an_http_call() {
    let r = Rig::new();
    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let t = Instant::now();
    let c = snap.commit_impact(&r.shas[2]).unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(50),
        "took {:?}",
        t.elapsed()
    );

    // One link removed, two added, one of them across services.
    assert_eq!(c.removed_links.len(), 1, "{:#?}", c.removed_links);
    assert_eq!(c.removed_links[0].kind, LinkKind::Db);
    assert_eq!(c.added_links.len(), 2, "{:#?}", c.added_links);
    let mut kinds: Vec<_> = c.added_links.iter().map(|l| l.kind).collect();
    kinds.sort_by_key(|k| format!("{k:?}"));
    assert_eq!(kinds, [LinkKind::Http, LinkKind::Imports]);
    assert_eq!(c.cross_service.added, 1);
    assert_eq!(c.cross_service.removed, 1);

    // Two entrypoints of web reach new nodes: the CLI and the package's export.
    let mut eps: Vec<_> = c
        .entrypoints
        .iter()
        .map(|e| (e.kind, e.gained > 0))
        .collect();
    eps.sort_by_key(|e| format!("{:?}", e.0));
    assert_eq!(
        eps,
        [(EntrypointKind::Cli, true), (EntrypointKind::Export, true)],
        "{:#?}",
        c.entrypoints
    );
    for e in &c.entrypoints {
        assert_eq!(e.lost, 1, "the table is no longer reached: {e:?}");
        assert_eq!(e.after + e.lost, e.before + e.gained);
    }

    // Files: report.ts rewritten (+5 -1), retry.ts new.
    let by = |p: &str| c.files.iter().find(|f| f.path == p).unwrap();
    assert_eq!(c.files.len(), 2, "{:#?}", c.files);
    let report = by("web/src/report.ts");
    assert_eq!(report.change, FileChange::Modified);
    assert_eq!((report.added, report.removed, report.counted), (5, 1, true));
    let retry = by("web/src/retry.ts");
    assert_eq!(retry.change, FileChange::Added);
    assert_eq!((retry.added, retry.removed), (3, 0));
    assert!(c.contracts.is_empty());

    // The first-parent line.
    assert_eq!(c.prev.as_deref(), Some(r.shas[1].as_str()));
    assert_eq!(c.next, None);
    assert_eq!(
        snap.commit_impact(&r.shas[1]).unwrap().next.as_deref(),
        Some(r.shas[2].as_str())
    );
    assert_eq!(c.commit.message, "web: call the orders API");
    assert!(c.overlay.is_none());
}

#[test]
fn added_and_removed_links_are_the_interval_boundaries_at_that_sha() {
    let r = Rig::new();
    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let ix = Index::open_read(&r.w.index_path()).unwrap();
    for sha in &r.shas {
        let c = snap.commit_impact(sha).unwrap();
        let seq = c.commit.seq as i64;
        let count = |col: &str| -> usize {
            ix.conn
                .query_row(
                    &format!("SELECT count(*) FROM interval WHERE {col} = ?1"),
                    [seq],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap() as usize
        };
        assert_eq!(c.added_links.len(), count("from_seq"), "added at {seq}");
        assert_eq!(c.removed_links.len(), count("to_seq"), "removed at {seq}");
    }
}

#[test]
fn the_impact_of_nothing_is_nothing() {
    let r = Rig::new();
    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let none = ImpactInput::Changed {
        files: Vec::new(),
        commits: Vec::new(),
    };
    let i = snap.impact(&none, &At::Now).unwrap();
    assert!(i.changed.is_empty() && i.exact.is_empty() && i.routes.is_empty());
    assert!(i.likely.is_empty() && i.guessed.is_empty() && i.unmatched.is_empty());
}

#[test]
fn impact_groups_what_is_affected_and_says_how_it_is_reached() {
    let r = Rig::new();
    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let i = snap
        .impact(
            &ImpactInput::Nodes(vec!["web/src/retry.ts".into()]),
            &At::Now,
        )
        .unwrap();
    // retry.ts <- report.ts <- cli.ts and index.ts, all parsed imports.
    assert_eq!(
        names(&snap, &i.exact),
        ["web/src/cli.ts", "web/src/index.ts", "web/src/report.ts"]
    );
    let route = |p: &str| -> Vec<String> {
        let r = i
            .routes
            .iter()
            .find(|r| snap.node_detail(&r.node.0, &At::Now).unwrap().node.path == p)
            .unwrap();
        r.path
            .iter()
            .map(|n| snap.node_detail(&n.0, &At::Now).unwrap().node.path)
            .collect()
    };
    assert_eq!(
        route("web/src/report.ts"),
        ["web/src/retry.ts", "web/src/report.ts"]
    );
    assert_eq!(
        route("web/src/cli.ts"),
        ["web/src/retry.ts", "web/src/report.ts", "web/src/cli.ts"]
    );
    assert_eq!(
        i.routes.len(),
        i.exact.len() + i.likely.len() + i.guessed.len()
    );

    // The same set through `since` the first commit, and through the commits named one by one.
    let since = snap
        .impact(&ImpactInput::Since(At::Sha(r.shas[0].clone())), &At::Now)
        .unwrap();
    let by_commits = snap
        .impact(
            &ImpactInput::Changed {
                files: Vec::new(),
                commits: vec![r.shas[1].clone(), r.shas[2].clone()],
            },
            &At::Now,
        )
        .unwrap();
    assert_eq!(
        names(&snap, &since.changed),
        names(&snap, &by_commits.changed)
    );
    assert!(names(&snap, &since.changed).contains(&"web/src/report.ts".to_owned()));

    // A path no file has is reported, not an error.
    let c = snap
        .impact(
            &ImpactInput::Changed {
                files: vec!["repo:web/src/new.ts".into(), "repo:web/src/retry.ts".into()],
                commits: Vec::new(),
            },
            &At::Now,
        )
        .unwrap();
    assert_eq!(c.unmatched, ["repo:web/src/new.ts"]);
    assert_eq!(names(&snap, &c.changed), ["web/src/retry.ts"]);
    assert_eq!(c.exact, i.exact);
}

#[test]
fn the_working_tree_reflects_an_edit_and_changes_nothing_on_disk() {
    let r = Rig::new();
    let before_hash = r.fact_hash();
    let before_bytes = std::fs::read(r.w.index_path()).unwrap();
    // An edit that isn't committed, and a file git doesn't know.
    r.f.write(
        "web/src/retry.ts",
        "export const retry = (f: () => unknown) => f();\n",
    );
    r.f.write("web/src/scratch.ts", "import { retry } from \"./retry\";\n");
    let cache = FactCache::open(&r.cache).unwrap();
    let files = changes_of_working_tree(&r.w, &cache).unwrap();
    assert_eq!(files, ["repo:web/src/retry.ts", "repo:web/src/scratch.ts"]);

    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let i = snap
        .impact(
            &ImpactInput::Changed {
                files,
                commits: Vec::new(),
            },
            &At::Now,
        )
        .unwrap();
    assert_eq!(names(&snap, &i.changed), ["web/src/retry.ts"]);
    assert_eq!(i.unmatched, ["repo:web/src/scratch.ts"]);
    assert_eq!(
        names(&snap, &i.exact),
        ["web/src/cli.ts", "web/src/index.ts", "web/src/report.ts"]
    );
    drop(snap);
    drop(store);
    assert_eq!(r.fact_hash(), before_hash);
    assert_eq!(std::fs::read(r.w.index_path()).unwrap(), before_bytes);
    let _ = r.d.path();
}

#[test]
fn a_branch_is_an_overlay_with_its_own_prev_and_next() {
    let mut r = Rig::new();
    r.f.git(&["checkout", "-q", "-b", "feature"]);
    r.f.write("web/src/util.ts", "export const u = 1;\n");
    r.f.write(
        "web/src/retry.ts",
        "import { u } from \"./util\";\nexport function retry(f: () => unknown) {\n  return u && f();\n}\n",
    );
    let c1 = r.f.commit("feature: retry uses a helper");
    r.f.write("web/src/util.ts", "export const u = 2;\n");
    let c2 = r.f.commit("feature: tune the helper");
    let mut cache = FactCache::open(&r.cache).unwrap();

    let ch = changes_of_ref(&r.w, "feature", &mut cache).unwrap();
    assert_eq!(ch.files, ["repo:web/src/retry.ts", "repo:web/src/util.ts"]);
    assert!(ch.commits.is_empty());
    assert_eq!(ch.overlays.len(), 1);

    let store = r.store();
    let snap = store.snapshot(Limits::default()).unwrap();
    let i = snap
        .impact(
            &ImpactInput::Changed {
                files: ch.files,
                commits: ch.commits,
            },
            &At::Now,
        )
        .unwrap();
    assert_eq!(i.unmatched, ["repo:web/src/util.ts"]);
    assert_eq!(names(&snap, &i.exact).len(), 3);

    let first = snap.commit_impact(&c1[..12]).unwrap();
    let o = first.overlay.as_ref().unwrap();
    assert_eq!((o.n, o.steps, o.reference.as_str()), (1, 2, "feature"));
    assert_eq!(first.prev.as_deref(), Some(r.shas[2].as_str()));
    assert_eq!(first.next.as_deref(), Some(c2.as_str()));
    assert_eq!(first.commit.message, "feature: retry uses a helper");
    assert!(
        first
            .overlay_links
            .iter()
            .any(|l| l.opened && l.src == "web/src/retry.ts" && l.dst == "web/src/util.ts"),
        "{:#?}",
        first.overlay_links
    );
    let second = snap.commit_impact(&c2).unwrap();
    assert_eq!(second.prev.as_deref(), Some(c1.as_str()));
    assert_eq!(second.next, None);
    assert!(second.overlay_links.is_empty());

    // A ref on the indexed branch is a commit, whose files the index knows.
    r.f.git(&["checkout", "-q", "main"]);
    let main = changes_of_ref(&r.w, "main~1", &mut cache).unwrap();
    assert_eq!(main.commits, [r.shas[1].clone()]);
    assert!(main.files.is_empty());
}

#[test]
fn refs_and_paths_are_checked() {
    let r = Rig::new();
    let mut cache = FactCache::open(&r.cache).unwrap();
    // Anything a shell or `rev-parse` could read into is refused before a repository sees it.
    for bad in [
        "--upload-pack=x",
        "a;b",
        "$(id)",
        "HEAD@{1}",
        ":/text",
        "main..feature",
        "-x",
        "a b",
        "",
    ] {
        assert!(changes_of_ref(&r.w, bad, &mut cache).is_err(), "{bad:?}");
    }
    assert!(changes_of_ref(&r.w, "no-such-branch", &mut cache).is_err());

    let n =
        |p: &[&str]| normalise_paths(&r.w, &p.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        n(&[
            "./web//src/../src/retry.ts",
            "n12",
            "repo:web/src/a.ts",
            "orders"
        ])
        .unwrap(),
        ["web/src/retry.ts", "n12", "repo:web/src/a.ts", "orders"]
    );
    assert!(n(&["../secret"]).is_err());
    assert!(n(&["web/../../secret"]).is_err());
    assert!(n(&["repo:../secret"]).is_err());
    assert!(n(&["a\u{0}b"]).is_err());
    assert!(n(&["/etc/passwd"]).is_err());
    // An absolute path inside the repository becomes `repo:relative`, even when the file is gone.
    let inside = r.f.dir.join("web/src/retry.ts");
    assert_eq!(
        n(&[inside.to_str().unwrap()]).unwrap(),
        ["repo:web/src/retry.ts"]
    );
    let gone = r.f.dir.join("web/src/gone.ts");
    assert_eq!(
        n(&[gone.to_str().unwrap()]).unwrap(),
        ["repo:web/src/gone.ts"]
    );
    let up = r.f.dir.join("web/../../elsewhere.ts");
    assert!(n(&[up.to_str().unwrap()]).is_err());
}
