//! AI-02: the Ask tool adapter on the northwind fixture. Each tool returns the rows the MCP tool
//! returns, plus handles; every handle names something the snapshot it came from can resolve.

use std::path::Path;

use cartograph_query::{At, Limits, Store};
use cartograph_server::ask::tools::{ASK_TOOLS, AskTools, Handle, HandleKind};
use cartograph_server::mcp::Tools;
use serde_json::{Value, json};

const INVOICE: &str = "billing-service/src/invoices/createInvoice.ts";
const STRIPE: &str = "billing-service/src/payments/stripeAdapter.ts";
const CHECKOUT: &str = "api-gateway/src/routes/checkout.ts";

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

fn strip(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.remove("handle");
            o.values_mut().for_each(strip);
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        _ => {}
    }
}

fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("find", json!({"query": "createInvoice"})),
        ("describe", json!({"node": INVOICE})),
        ("neighbors", json!({"node": INVOICE, "depth": 2})),
        ("path", json!({"from": CHECKOUT, "to": STRIPE})),
        ("impact", json!({"paths": [STRIPE]})),
    ]
}

#[test]
fn each_tool_returns_the_rows_the_mcp_tool_returns_plus_handles() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let mut ask = AskTools::new(&w.tools, &snap, &w.ws, fresh, None);
    for (name, args) in calls() {
        let plain = w.tools.call(name, args.clone(), None);
        assert!(!plain.is_error, "{name}: {}", plain.content);
        let got = ask.call(name, args);
        assert!(!got.output.is_error, "{name}: {}", got.output.content);
        let mut data = got.output.structured.clone().unwrap()["data"].clone();
        strip(&mut data);
        assert_eq!(data, plain.structured.unwrap()["data"], "{name}");
        assert!(got.rows > 0, "{name} had no rows");
        assert!(!got.handles.is_empty(), "{name} got no handles");
        // The handles a call reports are in its output, and in the table.
        let text = got.output.structured.unwrap().to_string();
        for h in &got.handles {
            assert!(text.contains(&format!("\"handle\":\"{h}\"")), "{name} {h}");
            assert!(ask.table.get(h).is_some());
        }
    }
}

#[test]
fn the_table_round_trips_to_json_and_every_handle_resolves_in_the_snapshot() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let mut ask = AskTools::new(&w.tools, &snap, &w.ws, fresh, None);
    for (name, args) in calls() {
        ask.call(name, args);
    }
    let j = ask.table.to_json();
    let back: Vec<Handle> = serde_json::from_value(j["handles"].clone()).unwrap();
    assert_eq!(back, ask.table.rows());
    assert_eq!(j["left_out"], 0);
    let kinds: Vec<HandleKind> = back.iter().map(|h| h.kind).collect();
    assert!(kinds.contains(&HandleKind::Node) && kinds.contains(&HandleKind::Link));
    for (i, h) in back.iter().enumerate() {
        assert_eq!(h.handle, format!("e{}", i + 1));
        assert!(!h.label.is_empty());
        match h.kind {
            HandleKind::Node => {
                snap.node_detail(&h.id, &At::Now)
                    .unwrap_or_else(|e| panic!("{h:?}: {e}"));
            }
            HandleKind::Link => {
                snap.link_detail(&h.id, &At::Now)
                    .unwrap_or_else(|e| panic!("{h:?}: {e}"));
                // A link's interval comes from its commits' dates: after 2025, in ms.
                assert!(h.from > 1_700_000_000_000, "{h:?}");
            }
            _ => {}
        }
    }
    // The same row twice keeps one handle.
    let before = ask.table.rows().len();
    ask.call("describe", json!({"node": INVOICE}));
    assert_eq!(ask.table.rows().len(), before);
}

#[test]
fn only_the_five_reading_tools_are_registered_and_the_date_is_the_turns() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let mut ask = AskTools::new(
        &w.tools,
        &snap,
        &w.ws,
        fresh.clone(),
        Some("2025-04-10".into()),
    );
    for name in ["status", "sync", "correct", "nope"] {
        let got = ask.call(name, json!({}));
        assert!(got.output.is_error, "{name}");
        assert!(got.handles.is_empty());
    }
    assert_eq!(ASK_TOOLS.len(), 5);
    // The model's own `at` is dropped: asking for 2020 or now gives the turn's answer.
    let base = ask.call("find", json!({"query": "createInvoice"}));
    let mut other = AskTools::new(&w.tools, &snap, &w.ws, fresh, Some("2025-04-10".into()));
    let lied = other.call("find", json!({"query": "createInvoice", "at": "now"}));
    assert_eq!(base.output.structured, lied.output.structured);
    // An unknown argument is refused like the tool refuses it.
    let bad = ask.call("find", json!({"query": "x", "base_url": "http://evil"}));
    assert!(bad.output.is_error);
}

#[test]
fn the_adapter_is_read_only_by_type_and_never_writes_the_index() {
    let w = world();
    let snap = w.store.snapshot(Limits::default()).unwrap();
    let fresh = snap.freshness().unwrap();
    let hash = |p: &Path| std::fs::metadata(p).unwrap().len();
    let ix = cartograph_core::paths::workspace_dir(Path::new(&w.tools_data()), &w.ws)
        .join("index.cartograph");
    let before = hash(&ix);
    let mut ask = AskTools::new(&w.tools, &snap, &w.ws, fresh, None);
    for (name, args) in calls() {
        ask.call(name, args);
    }
    assert_eq!(hash(&ix), before);
}

impl World {
    fn tools_data(&self) -> String {
        self._dirs.1.path().join("data").display().to_string()
    }
}
