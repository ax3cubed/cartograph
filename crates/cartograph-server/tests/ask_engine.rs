//! AI-03: the Rust engine against the TypeScript one, on the northwind fixture. The golden file is
//! written by `scripts/export-ask-golden.ts` from `lib/ask.ts`; each case must give the same plan,
//! the same nodes and links (compared by path, since Rust ids are opaque) and the same title.

use std::collections::BTreeSet;

use cartograph_query::{At, Limits, Snapshot, Store};
use cartograph_server::ask::engine::{Opts, Plan, ToolId, ask};
use cartograph_server::ask::tools::AskTools;
use cartograph_server::mcp::Tools;
use serde_json::Value;

struct World {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    tools: Tools,
    store: Store,
    ws: String,
}

fn world() -> World {
    let repo = cartograph_fixtures::northwind();
    let built = tempfile::tempdir().unwrap();
    let ix = cartograph_fixtures::index(&repo, built.path());
    let d = tempfile::tempdir().unwrap();
    let data = d.path().join("data");
    let ws = cartograph_index::workspace_id(&std::fs::canonicalize(&repo).unwrap());
    let dir = cartograph_core::paths::workspace_dir(&data, &ws);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&ix, dir.join("index.cartograph")).unwrap();
    let store = Store::open(&data, &ws).unwrap();
    let mut tools = Tools::new(data, repo);
    tools.ensure_fresh = false;
    World {
        _dirs: (built, d),
        tools,
        store,
        ws,
    }
}

fn path_of(snap: &Snapshot<'_>, id: &str) -> String {
    snap.node_detail(id, &At::Now).unwrap().node.path
}

fn golden() -> Value {
    serde_json::from_str(include_str!("ask_golden.json")).unwrap()
}

fn strs(v: &Value) -> BTreeSet<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn every_golden_question_gives_the_typescript_engines_plan_nodes_and_links() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let g = golden();
    let now = g["now_ms"].as_i64().unwrap();
    let mut failures = Vec::new();
    for c in g["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let ids: Vec<Option<String>> = c["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                snap.node_detail(p.as_str().unwrap(), &At::Now)
                    .ok()
                    .map(|d| d.node.id.0)
            })
            .collect();
        // The fixture index folds the Go and Python services into one (they have no package
        // manifest), so `auth-service` is a folder, not a node: the TypeScript engine's answer
        // about it has nothing to stand on here, and the Rust engine says so.
        let gap =
            ids.iter().any(Option::is_none) || c["q"].as_str().unwrap().contains("auth-service");
        let ids: Vec<String> = ids.into_iter().flatten().collect();
        let mut tools = AskTools::new(&w.tools, &snap, &w.ws, fresh.clone(), None);
        let a = ask(
            &mut tools,
            c["q"].as_str().unwrap(),
            &Opts {
                ids,
                tool: c["tool"].as_str().and_then(ToolId::parse),
                now_ms: now,
                t_ms: Some(now),
            },
            &mut |_| {},
        );
        if gap {
            assert!(a.nodes.is_empty(), "{name}: {:?}", a.nodes);
            assert_ne!(a.plan, Plan::Describe, "{name}");
            continue;
        }
        let plan = serde_json::to_value(a.plan).unwrap();
        let nodes: BTreeSet<String> = a.nodes.iter().map(|n| path_of(&snap, n)).collect();
        let links: BTreeSet<String> = a
            .links
            .iter()
            .map(|l| {
                let d = snap.link_detail(l, &At::Now).unwrap().link;
                format!("{}>{}", path_of(&snap, &d.from.0), path_of(&snap, &d.to.0))
            })
            .collect();
        let mut bad = Vec::new();
        if plan != c["plan"] {
            bad.push(format!("plan {plan} != {}", c["plan"]));
        }
        if a.title != c["title"].as_str().unwrap() {
            bad.push(format!("title {:?} != {}", a.title, c["title"]));
        }
        if nodes != strs(&c["nodes"]) {
            bad.push(format!(
                "nodes: only ours {:?}; only theirs {:?}",
                nodes.difference(&strs(&c["nodes"])).collect::<Vec<_>>(),
                strs(&c["nodes"]).difference(&nodes).collect::<Vec<_>>()
            ));
        }
        if links != strs(&c["links"]) {
            bad.push(format!(
                "links: only ours {:?}; only theirs {:?}",
                links.difference(&strs(&c["links"])).collect::<Vec<_>>(),
                strs(&c["links"]).difference(&links).collect::<Vec<_>>()
            ));
        }
        // Every sentence of an answer that found something names a handle the table holds.
        if a.plan != Plan::None {
            for s in &a.sentences {
                for h in &s.cites {
                    assert!(tools.table.get(h).is_some(), "{name}: {h}");
                }
            }
            assert!(
                a.sentences.iter().any(|s| !s.cites.is_empty()),
                "{name} cites nothing"
            );
        }
        if !bad.is_empty() {
            failures.push(format!("{name}: {}", bad.join("; ")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_link_of_a_path_answer_is_live_on_the_date_asked_about() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let id = |p: &str| snap.node_detail(p, &At::Now).unwrap().node.id.0;
    let (a, b) = (
        id("api-gateway/src/routes/checkout.ts"),
        id("billing-service/src/events/publisher.ts"),
    );
    let ms = |d: &str| cartograph_query::parse_instant(d).unwrap() * 1000;
    let all = cartograph_query::Page::parse(Some(1000), None).unwrap();
    let commits = snap.commits(&At::Now, all).unwrap().rows;
    let mut found = 0;
    for c in &commits {
        let t = ms(&c.date);
        let at = cartograph_server::ask::tools::at_arg(Some(t));
        let mut tools = AskTools::new(&w.tools, &snap, &w.ws, fresh.clone(), at);
        let ans = ask(
            &mut tools,
            "path",
            &Opts {
                ids: vec![a.clone(), b.clone()],
                tool: Some(ToolId::Path),
                now_ms: t,
                t_ms: Some(t),
            },
            &mut |_| {},
        );
        for l in &ans.links {
            found += 1;
            let l = snap.link_detail(l, &At::Now).unwrap().link;
            let added = ms(&snap.commit_by_sha(&l.added.sha).unwrap().date);
            assert!(added <= t, "{l:?} at {t}");
            if let Some(r) = &l.removed {
                assert!(
                    ms(&snap.commit_by_sha(&r.sha).unwrap().date) > t,
                    "{l:?} at {t}"
                );
            }
        }
    }
    assert!(found > 0, "some date has a path");
}
