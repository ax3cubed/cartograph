//! XS-28 done-when: on a fixture, `Invoice` gathers its schema, table, event, types and document
//! with the right level each, and "Keep separate" persists across a rebuild.
//!
//! The fixture is built here, not taken from `northwind`: that one's files are comments and
//! hold no schema, table, topic or exported type to gather. A table is a node once a file reads it,
//! and Markdown isn't tracked yet, so the docs layer is empty here.

use cartograph_api::types::{ConceptDecisionKind, ConceptStatus};
use cartograph_discovery::overrides::{ConceptEntry, Decision, FILE_NAME};
use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use cartograph_index::corrections::append_concept;
use cartograph_index::structure::ServiceSpec;
use cartograph_index::sync::{SyncOptions, SyncOutcome, Workspace, sync};
use cartograph_index::timeline::RepoSpec;
use cartograph_query::{Limits, Page, Store};

const COMPOSE: &str =
    "services:\n  billing:\n    build: ./billing\n  orders:\n    build: ./orders\n";
const SPEC: &str = "openapi: 3.0.3
info: {title: Billing, version: '1'}
paths:
  /invoices:
    get: {operationId: listInvoices}
components:
  schemas:
    Invoice:
      properties:
        id: {type: string}
        total: {type: integer}
        due: {type: string}
    InvoiceLine:
      properties:
        sku: {type: string}
        qty: {type: integer}
    Bill:
      properties:
        id: {type: string}
        total: {type: string}
        payer: {type: string}
";
const MIGRATION: &str = "CREATE TABLE invoices (id int PRIMARY KEY, total int);\n";
const TYPES: &str = "export interface Invoice {\n  id: string;\n}\nexport class InvoiceDTO {}\nexport class Mailer {}\n";
const PAY: &str = "import { Kafka } from \"kafkajs\";\nproducer.send({ topic: \"invoice.paid\", messages: [] });\n";
const PAID: &str =
    "import { Kafka } from \"kafkajs\";\nconsumer.subscribe({ topic: \"invoice.paid\" });\n";
const REPORT: &str = "export const all = \"SELECT id, total FROM invoices\";\n";

struct Env {
    _d: tempfile::TempDir,
    f: Fixture,
    w: Workspace,
    cache: FactCache,
}

impl Env {
    fn sync(&mut self) {
        match sync(&self.w, &SyncOptions::default(), &mut self.cache).unwrap() {
            SyncOutcome::Synced(_) => {}
            SyncOutcome::AlreadyRunning => panic!("nothing else is running"),
        }
    }
}

fn env() -> Env {
    let d = tempfile::tempdir().unwrap();
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write("docker-compose.yml", COMPOSE);
    f.write("billing/package.json", r#"{"name":"billing"}"#);
    f.write("orders/package.json", r#"{"name":"orders"}"#);
    f.write("billing/openapi.yaml", SPEC);
    f.write("billing/db/migrations/001_init.sql", MIGRATION);
    f.write("billing/src/types.ts", TYPES);
    f.write("billing/src/pay.ts", PAY);
    f.write("orders/src/paid.ts", PAID);
    f.write("orders/src/report.ts", REPORT);
    f.commit("billing: invoices in every layer");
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
        services: vec![svc("billing"), svc("orders")],
        overrides: Some(f.dir.join(FILE_NAME)),
        ..Default::default()
    };
    let cache = FactCache::open(&d.path().join("facts.db")).unwrap();
    Env { _d: d, f, w, cache }
}

/// One line per member: `layer | how | level`, for the golden.
fn render(snap: &cartograph_query::Snapshot<'_>) -> String {
    let all = snap.concepts(Page::default()).unwrap().rows;
    let mut out = String::new();
    for c in &all {
        out += &format!(
            "{} [{}] domain={} {:?} decision={:?}\n",
            c.id, c.name, c.domain, c.status, c.decision
        );
        for m in &c.members {
            out += &format!("  {:?} | {} | {:?}\n", m.layer, m.how, m.level);
        }
    }
    out
}

#[test]
fn invoice_gathers_its_layers_with_the_right_level_each() {
    let mut e = env();
    e.sync();
    let store = Store::open_path(&e.w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();
    insta::assert_snapshot!("concepts_of_the_billing_fixture", render(&snap));

    let invoice = snap.concept("invoice").unwrap();
    assert_eq!(invoice.status, ConceptStatus::Settled);
    assert_eq!(invoice.decision, None);
    assert_eq!(invoice.summary, "");
    // The layers, each at a level the name rules give.
    let level = |how: &str| {
        invoice
            .members
            .iter()
            .find(|m| m.how == how)
            .unwrap_or_else(|| panic!("{how} in {:?}", invoice.members))
            .level
    };
    use cartograph_api::types::ConceptLevel::{Exact, Likely};
    assert_eq!(level("schema Invoice"), Exact);
    assert_eq!(level("table invoices"), Likely);
    assert_eq!(level("topic invoice.paid"), Likely);
    assert_eq!(level("type Invoice"), Exact);
    assert_eq!(level("class InvoiceDTO"), Likely);
    assert_eq!(invoice.domain, "billing");
    // A class nothing else names is no concept, and an unknown id is not found.
    assert!(snap.concept("mailer").is_err());
    assert!(snap.concept("nonesuch").is_err());
}

#[test]
fn keep_separate_persists_across_a_rebuild() {
    let mut e = env();
    e.sync();
    let path = e.f.dir.join(FILE_NAME);
    let entry = ConceptEntry {
        concept: "invoice".into(),
        decision: Decision::KeepSeparate,
        reason: "billing and tax mean different things".into(),
    };
    let done = append_concept(&path, &entry, false).unwrap();
    assert!(done.applied);
    // The same decision again changes nothing.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!append_concept(&path, &entry, false).unwrap().applied);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    let decided = |e: &Env| {
        let store = Store::open_path(&e.w.index_path()).unwrap();
        let snap = store.snapshot(Limits::default()).unwrap();
        snap.concept("invoice").unwrap().decision
    };
    e.sync();
    assert_eq!(decided(&e), Some(ConceptDecisionKind::KeepSeparate));

    // A rebuild from nothing reads the file again.
    std::fs::remove_file(e.w.index_path()).unwrap();
    e.sync();
    assert_eq!(decided(&e), Some(ConceptDecisionKind::KeepSeparate));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn near_schemas_ask_and_the_answer_is_kept() {
    let mut e = env();
    e.sync();
    let store = Store::open_path(&e.w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();
    // `Invoice` and `Bill` share id and total (0.5 of four names) and type `total` differently.
    let ask = snap.concept("bill~invoice").unwrap();
    assert_eq!(ask.status, ConceptStatus::NeedsDecision);
    drop(snap);
    drop(store);

    let entry = ConceptEntry {
        concept: "bill~invoice".into(),
        decision: Decision::KeepSeparate,
        reason: "a bill is what we owe".into(),
    };
    append_concept(&e.f.dir.join(FILE_NAME), &entry, false).unwrap();
    e.sync();
    let store = Store::open_path(&e.w.index_path()).unwrap();
    let snap = store.snapshot(Limits::default()).unwrap();
    let asked = snap.concept("bill~invoice").unwrap();
    assert_eq!(asked.status, ConceptStatus::Settled);
    assert_eq!(asked.decision, Some(ConceptDecisionKind::KeepSeparate));
}
