//! AI-16: the budget packer against the TypeScript `rank`, on the northwind fixture. The golden file
//! is written by `scripts/export-pack-golden.ts`: for each golden question, the evidence and every
//! node the TypeScript ranking scored above zero, best first, by path.

use std::sync::OnceLock;

use cartograph_query::{At, Limits, Store};
use cartograph_server::ask::budget;
use cartograph_server::ask::pack::{cost, pack};
use cartograph_server::ask::tools::{AskTools, HandleKind};
use cartograph_server::mcp::Tools;
use proptest::prelude::*;
use serde_json::Value;

struct World {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    tools: Tools,
    store: Store,
    ws: String,
}

fn world() -> &'static World {
    static W: OnceLock<World> = OnceLock::new();
    W.get_or_init(|| {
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
    })
}

fn golden() -> Value {
    serde_json::from_str(include_str!("pack_golden.json")).unwrap()
}

fn paths(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| {
            x.as_str()
                .unwrap_or_else(|| x["path"].as_str().unwrap())
                .to_owned()
        })
        .collect()
}

const NONCE: &str = "0123456789abcdef0123456789abcdef";

/// The cases whose evidence the index can resolve (the fixture has no `auth-service` node).
// (question, evidence as (id, path), the TypeScript ranking)
type Case = (String, Vec<(String, String)>, Vec<Value>);

fn cases(snap: &cartograph_query::Snapshot<'_>) -> Vec<Case> {
    let g = golden();
    let mut out = Vec::new();
    for c in g["cases"].as_array().unwrap() {
        let ev: Vec<_> = paths(&c["evidence"])
            .into_iter()
            .map(|p| {
                snap.node_detail(&p, &At::Now)
                    .ok()
                    .map(|d| (d.node.id.0, p))
            })
            .collect();
        if !ev.is_empty() && ev.iter().all(Option::is_some) {
            out.push((
                c["q"].as_str().unwrap().to_owned(),
                ev.into_iter().flatten().collect(),
                c["ranked"].as_array().unwrap().clone(),
            ));
        }
    }
    out
}

fn at() -> At {
    At::Time(golden()["now_ms"].as_i64().unwrap() / 1000)
}

#[test]
fn the_packed_set_is_the_typescript_rankings_best_first() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let found = cases(&snap);
    assert!(found.len() >= 3, "{} cases", found.len());
    for (q, evidence, ts) in found {
        let ts: Vec<(String, f64)> = ts
            .iter()
            .map(|r| {
                (
                    r["path"].as_str().unwrap().to_owned(),
                    r["score"].as_f64().unwrap(),
                )
            })
            .collect();
        // Everything: the same set, and the same order wherever the scores differ.
        let mut ours = Vec::new();
        let seeds: Vec<String> = evidence.iter().map(|e| e.0.clone()).collect();
        snap.personalised_rank(&seeds, &at(), |n, _| {
            ours.push(n.path);
            true
        })
        .unwrap();
        let (mut a, mut b) = (
            ours.clone(),
            ts.iter().map(|t| t.0.clone()).collect::<Vec<_>>(),
        );
        a.sort();
        b.sort();
        assert_eq!(a, b, "{q}: the nodes reached");
        let mut at_rank = 0;
        while at_rank < ts.len() {
            let mut end = at_rank + 1;
            while end < ts.len() && (ts[end].1 - ts[at_rank].1).abs() < 1e-12 {
                end += 1;
            }
            let mut mine = ours[at_rank..end].to_vec();
            let mut theirs: Vec<_> = ts[at_rank..end].iter().map(|t| t.0.clone()).collect();
            mine.sort();
            theirs.sort();
            assert_eq!(mine, theirs, "{q}: ranks {at_rank}..{end}");
            at_rank = end;
        }
        // Packed under a budget that holds a few rows: the first of the ranking, as a set.
        let mut tools = AskTools::new(&w.tools, &snap, &w.ws, fresh.clone(), None);
        for (id, p) in &evidence {
            tools.adopt_node(id, p);
        }
        let got = pack(&snap, &mut tools.table, &at(), NONCE, 4.0, 150);
        let k = got.added.len();
        assert!(k >= 2 && k < ts.len(), "{q}: {k} rows");
        let mut packed: Vec<String> = got
            .added
            .iter()
            .map(|h| tools.table.get(h).unwrap().label.clone())
            .collect();
        let tie = (ts[k - 1].1 - ts[k].1).abs() < 1e-12;
        if !tie {
            packed.sort();
            let mut want: Vec<_> = ts[..k].iter().map(|t| t.0.clone()).collect();
            want.sort();
            assert_eq!(packed, want, "{q}: the packed set");
        }
        assert_eq!(got.left_out as usize, ts.len() - k, "{q}");
        assert!(
            got.added
                .iter()
                .all(|h| tools.table.get(h).unwrap().reached_by.as_deref() == Some("pagerank"))
        );
    }
}

proptest! {
    #[test]
    fn the_budget_is_never_exceeded_and_the_seeds_stay_first(
        room in 0u32..3_000,
        factor in 1.0f64..8.0,
        which in 0usize..4,
    ) {
        let w = world();
        let snap = w.store.snapshot(Limits::default()).unwrap();
        let fresh = snap.freshness().unwrap();
        let found = cases(&snap);
        let (_, evidence, _) = &found[which % found.len()];
        let mut tools = AskTools::new(&w.tools, &snap, &w.ws, fresh, None);
        for (id, p) in evidence {
            tools.adopt_node(id, p);
        }
        let n = tools.table.rows().len();
        let got = pack(&snap, &mut tools.table, &at(), NONCE, factor, room);
        // The seeds are still the first rows, untouched, and the added rows are the ones after.
        prop_assert_eq!(tools.table.rows().len(), n + got.added.len());
        for (i, (id, _)) in evidence.iter().enumerate() {
            prop_assert_eq!(&tools.table.rows()[i].id, id);
            prop_assert_eq!(tools.table.rows()[i].kind, HandleKind::Node);
            prop_assert!(tools.table.rows()[i].reached_by.is_none());
        }
        let spent: u32 = tools.table.rows()[n..]
            .iter()
            .map(|h| cost(NONCE, &h.handle, &h.label, factor))
            .sum();
        prop_assert!(spent <= room, "{} > {}", spent, room);
        prop_assert!(budget::fit(&[spent], room) <= 1);
    }
}
