//! XS-29 done-when, through the query layer: the A3 fixture's handler still returns a field the
//! spec's second version removed. The Entrypoints list counts the mismatch at HEAD, the entrypoint's
//! detail names it at level `likely`, and lists the callers that read it off the typed response of
//! the operation's client call (the one that never reads it isn't there). A past date says nothing.

use cartograph_api::types::{ConfidenceLevel, EntrypointKind, SchemaMismatchKind};
use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{At, Limits, Store};

const COMPOSE: &str = "services:\n  orders:\n    build: ./orders\n  web:\n    build: ./web\n";
const TYPES: &str =
    "export interface Order {\n  id: string;\n  status: string;\n  total: number;\n}\n";
const SERVER: &str = "import express, { Response } from \"express\";\nimport { Order } from \"./types\";\nconst app = express();\n\nfunction getOrder(req: express.Request, res: Response<Order>) {\n  res.json({ id: \"1\", status: \"paid\", total: 3 });\n}\n\napp.get(\"/orders/:id\", getOrder);\napp.get(\"/health\", (req, res) => res.send(\"ok\"));\n";
const STATUS: &str = "export async function loadStatus(id: string) {\n  const res = await fetch(\"http://orders:8080/orders/\" + id);\n  const order = await res.json();\n  return order.status;\n}\n";
const TOTAL: &str = "export async function total(id: string) {\n  const res = await fetch(\"http://orders:8080/orders/\" + id);\n  const order = await res.json();\n  return order.total;\n}\n";

fn spec(status: bool) -> String {
    let s = if status {
        "        status: {type: string}\n"
    } else {
        ""
    };
    format!(
        "openapi: 3.0.3\ninfo: {{title: Orders}}\npaths:\n  /orders/{{id}}:\n    get:\n      operationId: getOrder\n      responses:\n        '200':\n          description: ok\n          content:\n            application/json:\n              schema:\n                $ref: '#/components/schemas/Order'\ncomponents:\n  schemas:\n    Order:\n      required: [id]\n      properties:\n        id: {{type: string}}\n{s}        total: {{type: integer}}\n"
    )
}

#[test]
fn the_a3_handler_is_flagged_in_the_entrypoints_read_with_its_callers() {
    let d = tempfile::tempdir().unwrap();
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write("docker-compose.yml", COMPOSE);
    f.write("orders/package.json", r#"{"name":"orders"}"#);
    f.write("web/package.json", r#"{"name":"web"}"#);
    f.write("orders/src/types.ts", TYPES);
    f.write("orders/src/server.ts", SERVER);
    f.write("web/src/status.ts", STATUS);
    f.write("web/src/total.ts", TOTAL);
    f.write("orders/openapi.yaml", &spec(true));
    let v1 = f.commit("v1: the spec has status");
    f.write("orders/openapi.yaml", &spec(false));
    f.commit("v2: drop status from Order");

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
            ..Default::default()
        }],
        services: vec![svc("orders"), svc("web")],
        ..Default::default()
    };
    let mut cache = FactCache::open(&d.path().join("facts.db")).unwrap();
    match sync(&w, &SyncOptions::default(), &mut cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
    let store = Store::open_path(&w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();

    let list = snap.entrypoints(&At::Now).unwrap();
    let flagged: Vec<(&str, u32)> = list
        .iter()
        .filter(|e| e.kind == EntrypointKind::Http)
        .map(|e| (e.label.as_str(), e.schema_mismatch))
        .collect();
    assert_eq!(flagged, [("GET /health", 0), ("GET /orders/{}", 1)]);

    let one = list.iter().find(|e| e.label == "GET /orders/{}").unwrap();
    let detail = snap.entrypoint(&one.id, &At::Now, None).unwrap();
    assert_eq!(detail.entrypoint.schema_mismatch, 1);
    let [m] = &detail.mismatches[..] else {
        panic!("{:?}", detail.mismatches)
    };
    assert_eq!(
        (m.schema.as_str(), m.field.as_str(), m.kind, m.level),
        (
            "Order",
            "status",
            SchemaMismatchKind::Removed,
            ConfidenceLevel::Likely
        )
    );
    assert_eq!(m.handler, "getOrder");
    assert_eq!(m.node, one.node);
    // Only the file that reads `status` is a caller; the one that reads `total` is not.
    let symbols: Vec<(&str, u32)> = m
        .callers
        .iter()
        .map(|c| (c.symbol.as_str(), c.line))
        .collect();
    assert_eq!(symbols, [("loadStatus", 4)]);
    assert_ne!(m.callers[0].node, one.node);

    // The rows are the last run's; a date before the removal reports none.
    let past = snap.entrypoints(&At::Sha(v1.clone())).unwrap();
    assert!(past.iter().all(|e| e.schema_mismatch == 0));
    let past_one = past.iter().find(|e| e.label == "GET /orders/{}");
    if let Some(p) = past_one {
        assert!(
            snap.entrypoint(&p.id, &At::Sha(v1), None)
                .unwrap()
                .mismatches
                .is_empty()
        );
    }
}
