//! XS-29: where a handler's declared response type disagrees with the spec's response schema, the
//! operation is flagged at level `likely`; a field the spec's history removed lists the callers
//! that still read it; and a type that can't be read reports nothing. One golden per language.

use std::path::Path;

use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_store::Index;

const COMPOSE: &str = "services:\n  orders:\n    build: ./orders\n  web:\n    build: ./web\n";

/// A spec whose `Order` has `status` or not, answered by `get /orders/{id}`.
pub fn spec(status: bool) -> String {
    let s = if status {
        "        status: {type: string}\n"
    } else {
        ""
    };
    format!(
        "openapi: 3.0.3
info: {{title: Orders}}
paths:
  /orders/{{id}}:
    get:
      operationId: getOrder
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/Order'
components:
  schemas:
    Order:
      required: [id]
      properties:
        id: {{type: string}}
{s}        total: {{type: integer}}
"
    )
}

fn workspace(f: &Fixture, dir: &Path) -> Workspace {
    let svc = |name: &str| ServiceSpec {
        name: name.into(),
        repo: "repo".into(),
        path: Some(name.into()),
    };
    Workspace {
        dir: dir.to_owned(),
        repos: vec![RepoSpec {
            name: "repo".into(),
            path: f.dir.clone(),
            ..Default::default()
        }],
        services: vec![svc("orders"), svc("web")],
        ..Default::default()
    }
}

fn run(w: &Workspace, cache: &mut FactCache) {
    match sync(w, &SyncOptions::default(), cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
}

/// `template schema.field kind level handler [callers]`, one per finding.
fn findings(w: &Workspace) -> Vec<String> {
    let ix = Index::open_read(&w.index_path()).unwrap();
    let mut st = ix
        .conn
        .prepare(
            "SELECT m.template, m.schema, m.field, m.kind, m.level, c.symbol, m.callers
             FROM schema_mismatch m JOIN schema_check c
               ON c.contract_file = m.contract_file AND c.template = m.template
             ORDER BY m.template, m.schema, m.field",
        )
        .unwrap();
    let rows: Vec<(String, String, String, String, String, String, String)> = st
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    rows.into_iter()
        .map(|(t, s, f, k, l, h, c)| {
            let callers: Vec<serde_json::Value> = serde_json::from_str(&c).unwrap();
            let who: Vec<String> = callers
                .iter()
                .map(|c| {
                    let file: i64 = c["file"].as_i64().unwrap();
                    let path: String = ix
                        .conn
                        .query_row(
                            "SELECT path FROM file_path WHERE file = ?1 ORDER BY from_seq DESC LIMIT 1",
                            [file],
                            |r| r.get(0),
                        )
                        .unwrap();
                    format!("{path}:{}:{}", c["line"], c["symbol"].as_str().unwrap())
                })
                .collect();
            format!("{t} {s}.{f} {k} {l} {h} [{}]", who.join(", "))
        })
        .collect()
}

fn checks(w: &Workspace) -> i64 {
    Index::open_read(&w.index_path())
        .unwrap()
        .conn
        .query_row("SELECT count(*) FROM schema_check", [], |r| r.get(0))
        .unwrap()
}

fn sync_repo(d: &Path, f: &Fixture) -> (Workspace, FactCache) {
    let w = workspace(f, &d.join("ws"));
    let mut cache = FactCache::open(&d.join("facts.db")).unwrap();
    run(&w, &mut cache);
    (w, cache)
}

fn base(d: &Path) -> Fixture {
    let f = Fixture::init(&d.join("repo"));
    f.write("docker-compose.yml", COMPOSE);
    f.write("orders/package.json", r#"{"name":"orders"}"#);
    f.write("web/package.json", r#"{"name":"web"}"#);
    f
}

const TYPES: &str =
    "export interface Order {\n  id: string;\n  status: string;\n  total: number;\n}\n";
const SERVER: &str = "import express, { Response } from \"express\";\nimport { Order } from \"./types\";\nconst app = express();\n\nfunction getOrder(req: express.Request, res: Response<Order>) {\n  res.json({ id: \"1\", status: \"paid\", total: 3 });\n}\n\napp.get(\"/orders/:id\", getOrder);\n";
const API: &str = "export async function loadStatus(id: string) {\n  const res = await fetch(\"http://orders:8080/orders/\" + id);\n  const order = await res.json();\n  return order.status;\n}\n";
const TITLE: &str = "export async function title(id: string) {\n  const { status } = await (await fetch(\"http://orders:8080/orders/\" + id)).json();\n  return status;\n}\n";
const TOTAL: &str = "export async function total(id: string) {\n  const res = await fetch(\"http://orders:8080/orders/\" + id);\n  const order = await res.json();\n  return order.total;\n}\n";

/// The A3 fixture: the handler's `Order` still has `status` after the spec dropped it, and two
/// callers read it off the client call's response (a third reads another field).
#[test]
fn a3_the_handler_that_still_returns_a_removed_field_is_flagged_with_its_callers() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    f.write("orders/src/types.ts", TYPES);
    f.write("orders/src/server.ts", SERVER);
    f.write("web/src/api.ts", API);
    f.write("web/src/title.ts", TITLE);
    f.write("web/src/total.ts", TOTAL);
    f.write("orders/openapi.yaml", &spec(true));
    f.commit("v1: the spec has status");
    let (w, mut cache) = sync_repo(d.path(), &f);
    // The handler and the spec agree: a check was made, and it found nothing.
    assert_eq!(findings(&w), Vec::<String>::new());
    assert_eq!(checks(&w), 1);

    f.write("orders/openapi.yaml", &spec(false));
    f.commit("v2: drop status from Order");
    run(&w, &mut cache);
    assert_eq!(
        findings(&w),
        ["get /orders/{} Order.status removed likely getOrder \
             [web/src/api.ts:4:loadStatus, web/src/title.ts:2:title]"]
    );

    // The handler stops returning it: the row goes with the next sync.
    f.write(
        "orders/src/types.ts",
        "export interface Order {\n  id: string;\n  total: number;\n}\n",
    );
    f.commit("the handler's type drops status");
    run(&w, &mut cache);
    assert_eq!(findings(&w), Vec::<String>::new());
    assert_eq!(checks(&w), 1);
}

#[test]
fn a_field_the_spec_never_had_and_a_required_one_the_type_lacks_are_reported_without_callers() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    f.write(
        "orders/src/server.ts",
        "import express, { Response } from \"express\";\nconst app = express();\n\ninterface Order {\n  secret: string;\n  total: number;\n}\n\nfunction getOrder(req: express.Request, res: Response<Order>) {\n  res.json({});\n}\n\napp.get(\"/orders/:id\", getOrder);\n",
    );
    f.write("orders/openapi.yaml", &spec(true));
    f.commit("one commit");
    let (w, _) = sync_repo(d.path(), &f);
    assert_eq!(
        findings(&w),
        [
            "get /orders/{} Order.id missing likely getOrder []",
            "get /orders/{} Order.secret extra likely getOrder []",
        ]
    );
}

#[test]
fn a_type_that_cannot_be_resolved_reports_nothing() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    // The type is imported from a file the index doesn't have; and a second handler is untyped.
    f.write(
        "orders/src/server.ts",
        "import express, { Response } from \"express\";\nimport { Order } from \"@vendor/models\";\nconst app = express();\n\nfunction getOrder(req: express.Request, res: Response<Order>) {\n  res.json({});\n}\n\napp.get(\"/orders/:id\", getOrder);\n",
    );
    f.write("orders/openapi.yaml", &spec(true));
    f.commit("one commit");
    let (w, _) = sync_repo(d.path(), &f);
    assert_eq!(findings(&w), Vec::<String>::new());
    assert_eq!(checks(&w), 1);
}

#[test]
fn an_index_with_no_contracts_makes_no_rows() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    f.write("orders/src/server.ts", SERVER);
    f.write("orders/src/types.ts", TYPES);
    f.commit("no spec");
    let (w, _) = sync_repo(d.path(), &f);
    assert_eq!(checks(&w), 0);
}

#[test]
fn python_pydantic_golden() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    f.write(
        "orders/main.py",
        "from fastapi import FastAPI\nfrom pydantic import BaseModel\n\napp = FastAPI()\n\n\nclass Order(BaseModel):\n    id: str\n    status: str\n    total: int\n\n\n@app.get(\"/orders/{id}\", response_model=Order)\ndef get_order(id: str):\n    return {\"id\": id, \"status\": \"paid\", \"total\": 1}\n",
    );
    f.write(
        "web/client.py",
        "import requests\n\n\ndef status_of(id):\n    r = requests.get(\"http://orders:8080/orders/\" + id)\n    return r.json()[\"status\"]\n",
    );
    f.write("orders/openapi.yaml", &spec(true));
    f.commit("python: v1");
    let (w, mut cache) = sync_repo(d.path(), &f);
    assert_eq!(findings(&w), Vec::<String>::new());
    f.write("orders/openapi.yaml", &spec(false));
    f.commit("python: v2 drops status");
    run(&w, &mut cache);
    assert_eq!(
        findings(&w),
        ["get /orders/{} Order.status removed likely get_order [web/client.py:6:status_of]"]
    );
}

#[test]
fn go_struct_golden() {
    let d = tempfile::tempdir().unwrap();
    let mut f = base(d.path());
    f.write("orders/go.mod", "module orders\n\ngo 1.22\n");
    f.write(
        "orders/main.go",
        "package main\n\nimport \"github.com/gin-gonic/gin\"\n\ntype Order struct {\n\tID     string `json:\"id\"`\n\tStatus string `json:\"status\"`\n\tTotal  int    `json:\"total\"`\n}\n\nfunc getOrder(c *gin.Context) {\n\tc.JSON(200, Order{ID: \"1\"})\n}\n\nfunc main() {\n\tr := gin.Default()\n\tr.GET(\"/orders/:id\", getOrder)\n\tr.Run()\n}\n",
    );
    f.write(
        "web/client.go",
        "package main\n\nimport (\n\t\"encoding/json\"\n\t\"net/http\"\n)\n\nfunc statusOf() string {\n\tresp, _ := http.Get(\"http://orders:8080/orders/1\")\n\tvar o Order\n\tjson.NewDecoder(resp.Body).Decode(&o)\n\treturn o.Status\n}\n",
    );
    f.write("orders/openapi.yaml", &spec(true));
    f.commit("v1");
    let (w, mut cache) = sync_repo(d.path(), &f);
    assert_eq!(findings(&w), Vec::<String>::new());
    f.write("orders/openapi.yaml", &spec(false));
    f.commit("v2: drop status");
    run(&w, &mut cache);
    assert_eq!(
        findings(&w),
        ["get /orders/{} Order.status removed likely getOrder [web/client.go:12:statusOf]"]
    );
}
