//! XS-25's done-when on a real-looking TypeScript file: the focus view of `service.ts` lists its
//! functions with the callers and callees a hand count of the fixture gives; the same file, moved,
//! keeps its symbols; a date in the past answers from the code of that date; `find` finds symbols;
//! and a call that only the name ties together is hidden until asked for.

use cartograph_api::types::{ConfidenceLevel, SearchKind, SymbolCalls, SymbolEntry};
use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{At, Limits, SearchQuery, Snapshot, Store};

const VALIDATE: &str = r#"export interface Order { id: string }
export function validate(o: Order): void {
  check(o.id);
}
function check(id: string) {
  if (!id) throw new Error("no id");
}
"#;

const AUDIT: &str = r#"export function record(kind: string, id: string) {
  write(kind + id);
}
function write(line: string) {
  console.log(line);
}
"#;

const SERVICE: &str = r#"import { validate, type Order } from "./validate";
import * as audit from "./audit";
import { notify } from "./events";

export class OrderService {
  async create(input: Order) {
    validate(input);
    const id = await this.persist(input);
    audit.record("create", id);
    notify(id);
    return id;
  }
  private async persist(o: Order) {
    return store(o);
  }
}

export function cancel(id: string) {
  helper(id);
  audit.record("cancel", id);
}

function helper(id: string) {
  notify(id);
}

function store(o: Order) {
  return o;
}
"#;

const API: &str = r#"import { OrderService, cancel } from "./service";

const svc = new OrderService();

export function post(req: { body: Order }) {
  return svc.create(req.body);
}

export function del(req: { id: string }) {
  cancel(req.id);
}
"#;

const JOB: &str = "export function run(queue: Queue) {\n  queue.create({});\n}\n";

fn counts(rows: &[SymbolEntry]) -> Vec<(String, u32, u32)> {
    rows.iter()
        .map(|r| (r.symbol.name.clone(), r.callers, r.callees))
        .collect()
}

fn files(g: &[cartograph_api::types::FileGroup]) -> Vec<(String, u32)> {
    g.iter().map(|f| (f.path.clone(), f.count)).collect()
}

#[test]
fn the_focus_view_of_a_file_matches_a_hand_count() {
    let d = tempfile::tempdir().unwrap();
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write("orders/package.json", r#"{"name":"orders"}"#);
    f.write("jobs/package.json", r#"{"name":"jobs"}"#);
    f.write("orders/src/service.ts", SERVICE);
    f.write("orders/src/validate.ts", VALIDATE);
    f.write("orders/src/audit.ts", AUDIT);
    f.write(
        "orders/src/events/index.ts",
        "export { notify } from \"./notify\";\n",
    );
    f.write(
        "orders/src/events/notify.ts",
        "export function notify(id: string) {\n  send(id);\n}\nfunction send(id: string) {}\n",
    );
    f.write("orders/src/api.ts", API);
    f.write("jobs/src/job.ts", JOB);
    let first = f.commit("orders");
    // The audit module moves into a folder; the import follows it.
    f.git(&["mv", "orders/src/audit.ts", "orders/src/log_audit.ts"]);
    f.write(
        "orders/src/service.ts",
        &SERVICE.replace("\"./audit\"", "\"./log_audit\""),
    );
    f.commit("move audit");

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
        services: vec![svc("orders"), svc("jobs")],
        ..Default::default()
    };
    let mut cache = FactCache::open(&d.path().join("facts.db")).unwrap();
    match sync(&w, &SyncOptions::default(), &mut cache).unwrap() {
        SyncOutcome::Synced(_) => {}
        SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
    }
    let store = Store::open_path(&w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();

    // The hand count, read off the sources above. Each function: (callers, callees), in file order.
    let rows = snap.symbols_in("orders/src/service.ts", &At::Now).unwrap();
    assert_eq!(
        counts(&rows),
        [
            ("OrderService".to_owned(), 1, 0), // `new OrderService()` at the top of api.ts
            ("create".into(), 1, 4), // post() on a guess of type; validate, persist, record, notify
            ("persist".into(), 1, 1), // create(); store
            ("cancel".into(), 1, 2), // del(); helper, record
            ("helper".into(), 1, 1), // cancel(); notify
            ("store".into(), 1, 0),  // persist()
        ],
        "{rows:#?}"
    );
    let create = rows.iter().find(|r| r.symbol.name == "create").unwrap();
    assert_eq!(create.container.as_deref(), Some("OrderService"));
    assert!(create.exported && create.start_line == 6 && create.end_line == 12);
    assert!(create.signature.starts_with("async create(input: Order)"));
    assert_eq!(
        create.moniker,
        "cartograph npm orders . orders/src/service.ts/OrderService#create()."
    );

    // The neighbours of create(): its four callees in four files, three of them exact calls into
    // files other than its own; the caller in api.ts is on a guess of the receiver's type (likely).
    let id = &create.symbol.id.0;
    let n = snap.symbol_neighbors(id, &At::Now, false).unwrap();
    assert_eq!(
        files(&n.callees),
        [
            ("orders/src/events/notify.ts".to_owned(), 1),
            ("orders/src/log_audit.ts".into(), 1),
            ("orders/src/service.ts".into(), 1),
            ("orders/src/validate.ts".into(), 1),
        ]
    );
    assert!(n.callees.iter().all(|g| g.level == ConfidenceLevel::Exact));
    assert_eq!(files(&n.callers), [("orders/src/api.ts".to_owned(), 1)]);
    assert_eq!(n.callers[0].level, ConfidenceLevel::Likely);
    // jobs/src/job.ts calls `queue.create` and nothing says it is this one: guessed and hidden.
    assert_eq!(n.hidden_guessed, 1);
    assert!(n.callers[0].expanded && n.callers[0].symbols[0].name == "post");
    let all = snap.symbol_neighbors(id, &At::Now, true).unwrap();
    assert_eq!(
        files(&all.callers),
        [
            ("orders/src/api.ts".to_owned(), 1),
            ("jobs/src/job.ts".into(), 1)
        ]
    );
    assert_eq!(all.callers[1].level, ConfidenceLevel::Guessed);
    assert_eq!(all.hidden_guessed, 0);

    // Only the first three files of a side are expanded.
    let notify = snap
        .symbols_in("orders/src/events/notify.ts", &At::Now)
        .unwrap();
    assert_eq!(
        counts(&notify),
        [("notify".to_owned(), 2, 1), ("send".into(), 1, 0)]
    );

    // The moved file keeps its symbols: the audit module's record() is one id before and after,
    // and its callers are the same two functions, though the import now names another path.
    let record = |snap: &Snapshot<'_>, path: &str, at: &At| -> (String, SymbolCalls) {
        let rows = snap.symbols_in(path, at).unwrap();
        let r = rows.iter().find(|r| r.symbol.name == "record").unwrap();
        (
            r.symbol.id.0.clone(),
            snap.symbol_neighbors(&r.symbol.id.0, at, false).unwrap(),
        )
    };
    let (id_now, now) = record(&snap, "orders/src/log_audit.ts", &At::Now);
    let (id_then, then) = record(
        &snap,
        "orders/src/audit.ts",
        &At::Sha(first[..12].to_owned()),
    );
    assert_eq!(id_now, id_then, "a moved file keeps its symbol ids");
    assert_eq!(
        files(&now.callers),
        [("orders/src/service.ts".to_owned(), 2)]
    );
    assert_eq!(files(&then.callers), files(&now.callers));
    assert!(
        then.symbol
            .moniker
            .ends_with("orders/src/audit.ts/record().")
    );
    assert_eq!(then.symbol.moniker, now.symbol.moniker);

    // A bad id is a 400-shaped error, a dead one a 404-shaped one.
    assert!(snap.symbol_neighbors("nope", &At::Now, false).is_err());
    assert!(
        snap.symbol_neighbors("s999999~f().", &At::Now, false)
            .is_err()
    );
    // A node that isn't a file has no symbols to list.
    assert!(snap.symbols_in("orders", &At::Now).is_err());

    // find: a symbol by a part of its name, and nothing for a name no def has.
    let q = |s: &str, kinds: Option<&str>| {
        snap.search(&SearchQuery::from_params(Some(s), kinds, None, None, Some(10)).unwrap())
            .unwrap()
            .results
    };
    let hits = q("canc", Some("symbol"));
    assert_eq!(hits.len(), 1, "{hits:#?}");
    assert!(matches!(hits[0].kind, SearchKind::Symbol));
    assert_eq!(hits[0].path, "orders/src/service.ts");
    assert!(
        snap.symbol_neighbors(&hits[0].id.0, &At::Now, false)
            .is_ok()
    );
    assert!(q("zzz", Some("symbol")).is_empty());
    // A name with a `_` or a `%` in it matches itself, not everything.
    assert!(q("%", Some("symbol")).is_empty());
}
