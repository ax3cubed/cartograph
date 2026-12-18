use std::time::{Duration, Instant};

use proptest::prelude::*;

use super::*;
use crate::schema::FactKind;

const ORDERS_SERVER: &str = r#"import express from "express";
import { ordersRouter } from "./orders";

const app = express();
app.use("/api", ordersRouter);
app.get("/orders/:id", (req, res) => {
  res.json({ id: req.params.id });
});
app.post(`/orders`, create);
const cache = new Map();
cache.get("k", 1);
"#;

const WEB_API: &str = r#"const base = "http://orders:8080";
export async function load(id: string) {
  const r = await fetch(`http://orders:8080/orders/${id}`);
  return r.json();
}
export const save = (o: Order) =>
  fetch(base + "/orders", { method: "post", body: JSON.stringify(o) });
export const client = axios.create({ baseURL: process.env.ORDERS_URL });
export const one = (id: string) => axios.get("/orders/" + id);
"#;

fn want_has(_: &str) -> bool {
    false
}

fn cache() -> (tempfile::TempDir, FactCache) {
    let d = tempfile::tempdir().unwrap();
    let c = FactCache::open(&d.path().join("facts.db")).unwrap();
    (d, c)
}

fn run(c: &mut FactCache, blob: u8, path: &str, src: &str) -> Extracted {
    AdapterSet::builtin().extract(
        c,
        &[blob; 20],
        path,
        || Some(src.as_bytes().to_vec()),
        &Limits::default(),
    )
}

fn all(e: &Extracted) -> Vec<&BlobFact> {
    e.facts.iter().flat_map(|a| &a.facts).collect()
}

fn pretty(e: &Extracted) -> String {
    let mut out = Vec::new();
    for a in &e.facts {
        for f in &a.facts {
            out.push(format!("{} {}", a.name, serde_json::to_string(f).unwrap()));
        }
    }
    out.join("\n")
}

#[test]
fn the_builtin_adapters_load() {
    let names: Vec<_> = AdapterSet::builtin()
        .adapters()
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    let mut want = vec![
        "express",
        "fetch",
        "codegen",
        "codegen-go",
        "events",
        "events-go",
    ];
    want.extend(GOLDEN.iter().map(|g| g.1).filter(|n| !want_has(n)));
    want.dedup();
    assert_eq!(names, want);
    // They are not compiled until a blob needs them, so this is where a bad query is found.
    for (manifest, queries) in BUILTIN.iter().chain(REFS).chain(SYMBOLS) {
        Adapter::load(manifest, queries).unwrap();
    }
}

/// The Done-when of XS-03: on a two-service fixture the Express route and the fetch call each
/// produce one fact with the right span, and the second run is served from the cache.
#[test]
fn a_route_and_a_call_are_one_fact_each_and_the_second_run_parses_nothing() {
    let (_d, mut c) = cache();
    let orders = "app.get('/orders/:id', (req, res) => res.json({}));\n";
    let web = "const r = await fetch(`http://orders:8080/orders/${id}`);\n";
    let route = run(
        &mut c,
        1,
        "orders/src/server.ts",
        &format!("import express from 'express';\n{orders}"),
    );
    let call = run(&mut c, 2, "web/src/api.ts", web);
    assert!(route.parsed && call.parsed);

    let routes = all(&route);
    assert_eq!(routes.len(), 1, "{}", pretty(&route));
    let r = routes[0];
    assert_eq!(r.kind, FactKind::Route);
    assert_eq!(r.span.0, [2, 0, 2, 50]);
    assert_eq!(
        r.attrs.get("method"),
        Some(&AttrValue::Str(Capped::new("GET").unwrap()))
    );
    assert_eq!(
        r.attrs.get("path"),
        Some(&AttrValue::Str(Capped::new("/orders/:id").unwrap()))
    );

    let calls = all(&call);
    assert_eq!(calls.len(), 1, "{}", pretty(&call));
    let k = calls[0];
    assert_eq!(k.kind, FactKind::HttpCall);
    assert_eq!(k.span.0, [1, 16, 1, 56]);
    assert_eq!(
        k.attrs.get("method"),
        Some(&AttrValue::Str(Capped::new("GET").unwrap()))
    );
    assert_eq!(k.evidence.kind, EvidenceType::Template);

    // Again, with a reader that must not be called: nothing is read, nothing parsed.
    let reads = Cell::new(0);
    for (blob, path, want) in [
        (1u8, "orders/src/server.ts", &route),
        (2, "web/src/api.ts", &call),
    ] {
        let again = AdapterSet::builtin().extract(
            &mut c,
            &[blob; 20],
            path,
            || {
                reads.set(reads.get() + 1);
                None
            },
            &Limits::default(),
        );
        assert!(!again.parsed);
        assert_eq!(again.facts, want.facts);
    }
    assert_eq!(reads.get(), 0);
}

#[test]
fn express_golden() {
    let (_d, mut c) = cache();
    insta::assert_snapshot!(pretty(&run(
        &mut c,
        3,
        "orders/src/server.ts",
        ORDERS_SERVER
    )));
}

#[test]
fn fetch_golden() {
    let (_d, mut c) = cache();
    insta::assert_snapshot!(pretty(&run(&mut c, 4, "web/src/api.ts", WEB_API)));
}

const ENV_SRC: &str = r#"const CATALOG = process.env.CATALOG_URL ?? "http://localhost:3000";
const PRICING = process.env["PRICING_URL"];
const viteBase = import.meta.env.VITE_API;
export const api = axios.create({ baseURL: process.env.API_URL });
export const list = () => api.get("/items");
export const find = (id: string) => fetch(`${CATALOG}/items/${id}`);
const seen = new Map();
seen.get("k");
"#;

/// XS-09: env.read facts (with the name a variable binds them to) and named clients.
#[test]
fn env_golden() {
    let (_d, mut c) = cache();
    let e = run(&mut c, 40, "web/src/config.ts", ENV_SRC);
    insta::assert_snapshot!(pretty(&e));
}

#[test]
fn a_template_is_parts_and_a_concatenation_too() {
    let (_d, mut c) = cache();
    let e = run(&mut c, 5, "a.js", WEB_API);
    let parts = |kind: FactKind, key: &str| -> Vec<String> {
        all(&e)
            .into_iter()
            .filter(|f| f.kind == kind)
            .filter_map(|f| match f.attrs.get(key)? {
                AttrValue::Parts { parts } => Some(
                    parts
                        .as_slice()
                        .iter()
                        .map(|p| match p {
                            crate::schema::Part::Lit(s) => format!("lit:{}", s.as_str()),
                            crate::schema::Part::Expr(s) => format!("expr:{}", s.as_str()),
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                AttrValue::Str(_) => None,
            })
            .collect()
    };
    let urls = parts(FactKind::HttpCall, "url");
    assert!(
        urls.contains(&"lit:http://orders:8080/orders/,expr:id".to_owned()),
        "{urls:?}"
    );
    assert!(
        urls.contains(&"expr:base,lit:/orders".to_owned()),
        "{urls:?}"
    );
    assert!(
        urls.contains(&"lit:/orders/,expr:id".to_owned()),
        "{urls:?}"
    );
    assert_eq!(
        parts(FactKind::ClientBase, "url"),
        ["expr:process.env.ORDERS_URL"]
    );
}

#[test]
fn an_adapter_is_skipped_when_its_hints_are_absent() {
    let (_d, mut c) = cache();
    // No `express` in the file: the express adapter says nothing, and with no fetch hint either
    // nothing is parsed.
    let e = run(&mut c, 6, "x.ts", "app.get('/a', h);\nconst y = 1;\n");
    assert!(!e.parsed);
    assert!(all(&e).is_empty());
    // And the empty answer is cached: no second read.
    let again = AdapterSet::builtin().extract(
        &mut c,
        &[6; 20],
        "x.ts",
        || panic!("read"),
        &Limits::default(),
    );
    assert_eq!(again.facts, e.facts);
}

#[test]
fn a_path_no_adapter_handles_costs_nothing() {
    let (_d, mut c) = cache();
    let e = AdapterSet::builtin().extract(
        &mut c,
        &[7; 20],
        "main.rb",
        || panic!("read"),
        &Limits::default(),
    );
    assert_eq!(e, Extracted::default());
}

fn adapter(scm: &str) -> Result<Adapter, LoadError> {
    Adapter::load(
        "name = \"t\"\nversion = \"1\"\nlanguage = \"javascript\"\nfiles = [\"*.js\"]\n",
        &[("t.scm", scm)],
    )
}

fn facts_of(scm: &str, src: &str) -> Vec<BlobFact> {
    let set = AdapterSet::new(vec![adapter(scm).unwrap()]);
    let (_d, mut c) = cache();
    let e = set.extract(
        &mut c,
        &[9; 20],
        "a.js",
        || Some(src.as_bytes().to_vec()),
        &Limits::default(),
    );
    e.facts.into_iter().flat_map(|a| a.facts).collect()
}

#[test]
fn every_supported_predicate_filters_and_sets() {
    let src = "call(a); call(b); call(c); other(a);\n";
    let q = |pred: &str| {
        format!(
            "((call_expression function: (identifier) @_f arguments: (arguments (identifier) @symbol.ref.name)) @symbol.ref {pred})"
        )
    };
    let names = |pred: &str| -> Vec<String> {
        facts_of(&q(pred), src)
            .iter()
            .map(|f| match f.attrs.get("name") {
                Some(AttrValue::Parts { parts }) => format!("{:?}", parts.as_slice().len()),
                _ => String::new(),
            })
            .collect()
    };
    assert_eq!(names("(#eq? @_f \"call\")").len(), 3);
    assert_eq!(names("(#not-eq? @_f \"call\")").len(), 1);
    assert_eq!(names("(#any-of? @_f \"other\" \"nope\")").len(), 1);
    assert_eq!(names("(#match? @_f \"^c.*l$\")").len(), 3);
    let set = facts_of(&q("(#set! lang \"js\")"), src);
    assert_eq!(set.len(), 4);
    assert!(
        set.iter()
            .all(|f| f.attrs.get("lang") == Some(&AttrValue::Str(Capped::new("js").unwrap())))
    );
}

#[test]
fn a_hostile_or_malformed_adapter_is_refused_at_load() {
    for scm in [
        "((identifier) @nonsense)",                         // names no fact kind
        "((identifier) @route.)",                           // empty attribute
        "((no_such_node) @route)",                          // not in the grammar
        "((identifier) @route (#lua-match? @route \"x\"))", // predicate outside the set
        "((identifier) @route (#match? @route \"(a{1000}){1000}\"))", // regex over the size limit
        "(((((",                                            // not a query
    ] {
        assert!(adapter(scm).is_err(), "{scm}");
    }
    let manifest = |extra: &str| {
        Adapter::load(
            &format!(
                "name = \"t\"\nversion = \"1\"\nlanguage = \"javascript\"\nfiles = [\"*.js\"]\n{extra}"
            ),
            &[("t.scm", "((identifier) @symbol.ref)")],
        )
    };
    assert!(manifest("").is_ok());
    assert!(
        manifest("command = \"sh\"").is_err(),
        "no subprocesses in XS-03"
    );
    assert!(
        Adapter::load(
            "name = \"t\"\nversion = \"1\"\nlanguage = \"cobol\"\nfiles = [\"*\"]\n",
            &[("t.scm", "((identifier) @symbol.ref)")]
        )
        .is_err(),
        "only grammars compiled in"
    );
}

#[test]
fn a_pathological_query_stops_at_the_budget_and_is_not_cached() {
    // Every pair of identifiers in the file is a match: quadratic work and memory.
    let scm = "((identifier) @symbol.ref . (identifier) @_b)\n(program (_)* @_a (_)* @_b (_)* @_c) @symbol.def";
    let a = adapter(scm).unwrap();
    let set = AdapterSet::new(vec![a]);
    let (_d, mut c) = cache();
    let src = "a b c d e f g h;\n".repeat(1_000);
    let start = Instant::now();
    let limits = Limits {
        work_budget: 20,
        match_limit: 64,
        ..Limits::default()
    };
    let e = set.extract(
        &mut c,
        &[8; 20],
        "a.js",
        || Some(src.clone().into_bytes()),
        &limits,
    );
    assert!(e.parsed);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // A pass that ran out is not cached, so a run with a bigger budget can still finish it.
    assert!(c.get_adapters(&[8; 20], "adapters/js/t", "1").is_none());
}

#[test]
fn a_pass_the_budget_stops_finds_the_same_facts_however_busy_the_machine() {
    // IDX-17: the facts reach the fact hash, so where the budget cuts a pass must not depend on
    // the clock. A wall-clock budget cut it later on an idle runner than on a loaded laptop, and
    // the same commits hashed differently on the two.
    // Every split of the file's statements into three runs is a state, so the cursor runs out of
    // budget long before the end, while the first pattern finds the references it passes.
    let scm = "((identifier) @symbol.ref @symbol.ref.name)\n(program (_)* @_a (_)* @_b (_)* @_c)";
    let set = AdapterSet::new(vec![adapter(scm).unwrap()]);
    let src = "a b c d e f g h;\n".repeat(1_000).into_bytes();
    let limits = Limits {
        work_budget: 50,
        ..Limits::default()
    };
    let refs = |facts: Vec<AdapterFacts>| facts.into_iter().map(|a| a.facts.len()).sum::<usize>();
    let alone = refs(set.run("a.js", &src, &limits));
    assert!(
        alone > 0 && alone < 8_000,
        "the budget cut the pass: {alone}"
    );
    // Every core busy, so the pass is descheduled part way, as on a shared machine.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let loaded = std::thread::scope(|s| {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        for _ in 0..cores * 2 {
            s.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let runs: Vec<usize> = (0..5)
            .map(|_| refs(set.run("a.js", &src, &limits)))
            .collect();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        runs
    });
    assert_eq!(loaded, vec![alone; 5]);
}

#[test]
fn a_blob_over_the_input_cap_gets_no_facts() {
    let (_d, mut c) = cache();
    let big = format!(
        "import express from 'express'; app.get('/a', h);\n{}",
        "x".repeat(1_000_001)
    );
    let e = run(&mut c, 10, "big.js", &big);
    assert!(all(&e).is_empty());
    assert!(!e.parsed);
}

proptest! {
    /// The query loader refuses or accepts any text; it never panics.
    #[test]
    fn the_scm_loader_never_panics(s in "\\PC{0,200}") {
        let _ = adapter(&s);
        let _ = query::check(&s);
    }

    #[test]
    fn the_scm_loader_survives_query_shaped_text(s in "[()@#.?!*+\\[\\]_ a-z\"\\\\;\\n-]{0,120}") {
        let _ = adapter(&s);
    }
}

/// XS-10: a secret in a URL, in evidence or in a concatenation never reaches a fact, so never the
/// cache either.
#[test]
fn a_planted_secret_is_masked_in_attributes_and_evidence() {
    let (_d, mut c) = cache();
    let src = r#"
fetch("postgres://user:pw@db/app");
fetch("https://x.test/?k=" + "AKIAIOSFODNN7" + "EXAMPLE");
fetch(`https://x.test/${id}`, { headers: { password: "hunter2hunter2" } });
axios.get("https://api.test/", { headers: { Authorization: "Bearer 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" } });
"#;
    let e = run(&mut c, 11, "leak.js", src);
    assert_eq!(all(&e).len(), 4, "{}", pretty(&e));
    let facts = pretty(&e);
    let set = AdapterSet::builtin();
    let applies: Vec<_> = set
        .adapters()
        .iter()
        .filter(|a| a.applies_to(Grammar::Js, "leak.js"))
        .collect();
    let key = format!(
        "adapters/js/{}",
        applies
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join("+")
    );
    let version = applies
        .iter()
        .map(|a| a.version.as_str())
        .collect::<Vec<_>>()
        .join("+");
    let cached = serde_json::to_string(&c.get_adapters(&[11; 20], &key, &version)).unwrap();
    assert!(
        cached.contains("[REDACTED]"),
        "the row is the one looked at"
    );
    for planted in [
        "user:pw",
        "AKIAIOSFODNN7EXAMPLE",
        "hunter2hunter2",
        "ghp_wWPw5k4a",
    ] {
        assert!(!facts.contains(planted), "{planted} in {facts}");
        assert!(!cached.contains(planted), "{planted} in the cache");
    }
    assert!(facts.contains("[REDACTED]"));
}

const ORVAL_V7: &str = r#"/**
 * Generated by orval v7.10.0 🍺
 * Do not edit manually.
 * Swagger Orders
 * OpenAPI spec version: 1.0.0
 */
import axios from "axios";
import type { AxiosRequestConfig, AxiosResponse } from "axios";

export const getOrdersAPI = () => {
  const getOrder = <TData = AxiosResponse<Order>>(id: string, options?: AxiosRequestConfig): Promise<TData> => {
    return axios.get(`/orders/${id}`, options);
  };
  const deleteOrder = (id: string) => axios.delete(`/orders/${id}`);
  const listOrders = () => {
    return customInstance<Order[]>({ url: `/orders`, method: 'GET' });
  };
  return { getOrder, deleteOrder, listOrders };
};
"#;

const ORVAL_V6: &str = r#"/**
 * Generated by orval v6.31.0 🍺
 * Do not edit manually.
 * Swagger Orders
 * OpenAPI spec version: 1.0.0
 */
import axios from "axios";
export const getOrder = (id: string) => axios.get(`/orders/${id}`);
"#;

const OPENAPI_TYPESCRIPT_V7: &str = r#"/**
 * This file was auto-generated by openapi-typescript.
 * Do not make direct changes to the file.
 */

export interface paths {
  "/orders/{id}": { get: operations["getOrder"] };
}
"#;

const TYPESCRIPT_FETCH: &str = r#"/* tslint:disable */
/* eslint-disable */
/**
 * Orders
 * The version of the OpenAPI document: 1.0.0
 *
 * NOTE: This class is auto generated by OpenAPI Generator (https://openapi-generator.tech).
 * https://openapi-generator.tech
 * Do not edit the class manually.
 */
export class OrdersApi {}
"#;

const OAPI_CODEGEN: &str = r#"// Package api provides primitives to interact with the openapi HTTP API.
//
// Code generated by github.com/oapi-codegen/oapi-codegen/v2 version v2.4.1 DO NOT EDIT.
package api

// Code generated by github.com/oapi-codegen/oapi-codegen/v2 version v2.4.1 DO NOT EDIT.

func NewGetOrderRequest(server string, id string) (*http.Request, error) {
	var err error
	operationPath := fmt.Sprintf("/orders/%s", pathParam0)
	if operationPath[0] == '/' {
		operationPath = "." + operationPath
	}
	req, err := http.NewRequest("GET", queryURL.String(), nil)
	return req, err
}
"#;

const PROTOC_GO: &str = "// Code generated by protoc-gen-go. DO NOT EDIT.\npackage pb\n";

/// A golden per generator: the marker and, for the two that have functions, the alias facts.
#[test]
fn generated_clients_golden() {
    let (_d, mut c) = cache();
    let mut out = Vec::new();
    for (i, (path, src)) in [
        ("web/src/orval7.ts", ORVAL_V7),
        ("web/src/orval6.ts", ORVAL_V6),
        ("web/src/schema.ts", OPENAPI_TYPESCRIPT_V7),
        ("web/src/api.ts", TYPESCRIPT_FETCH),
        ("svc/api/client.gen.go", OAPI_CODEGEN),
        ("svc/pb/x.pb.go", PROTOC_GO),
    ]
    .into_iter()
    .enumerate()
    {
        out.push(format!("== {path}"));
        out.push(pretty(&run(&mut c, 20 + i as u8, path, src)));
    }
    insta::assert_snapshot!(out.join("\n"));
}

const GRPC_GO: &str = r#"// Code generated by protoc-gen-go-grpc. DO NOT EDIT.
package pb

const (
	Orders_Get_FullMethodName   = "/acme.orders.v1.Orders/Get"
	Orders_Watch_FullMethodName = "/acme.orders.v1.Orders/Watch"
)

func RegisterOrdersServer(s grpc.ServiceRegistrar, srv OrdersServer) {
	s.RegisterService(&Orders_ServiceDesc, srv)
}

var Orders_ServiceDesc = grpc.ServiceDesc{
	ServiceName: "acme.orders.v1.Orders",
	HandlerType: (*OrdersServer)(nil),
	Metadata:    "orders.proto",
}
"#;

const GRPC_TS: &str = r#"// @generated by protoc-gen-connect-es v1.4.2 with parameter "target=ts"
import { Order, GetRequest } from "./orders_pb.js";
import { MethodKind } from "@bufbuild/protobuf";

export const Orders = {
  typeName: "acme.orders.v1.Orders",
  methods: {
    get: { name: "Get", I: GetRequest, O: Order, kind: MethodKind.Unary },
    watch: { name: "Watch", I: GetRequest, O: Order, kind: MethodKind.ServerStreaming },
  },
} as const;
"#;

/// XS-18: what protoc-gen-go-grpc and protoc-gen-connect-es spell out about a service.
#[test]
fn generated_grpc_code_says_its_services_and_rpcs() {
    let (_d, mut c) = cache();
    let out = [
        ("pb/orders_grpc.pb.go", GRPC_GO),
        ("web/orders_connect.ts", GRPC_TS),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (path, src))| {
        format!(
            "== {path}\n{}",
            pretty(&run(&mut c, 60 + i as u8, path, src))
        )
    })
    .collect::<Vec<_>>()
    .join("\n");
    insta::assert_snapshot!(out);
}

#[test]
fn a_generated_client_up_to_8_mib_is_read_by_the_codegen_adapters_only() {
    let (_d, mut c) = cache();
    let pad = "// padding\n".repeat(120_000);
    let src = format!("{ORVAL_V6}{pad}");
    assert!(src.len() > 1_000_000 && src.len() < 8 << 20);
    let e = run(&mut c, 40, "web/src/big.ts", &src);
    let kinds: Vec<_> = all(&e).iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(kinds, ["symbol.def", "codegen.marker"]);
    // A file with no banner of a generator isn't read past 1 MB.
    let plain = format!("fetch('/a');\n{pad}");
    assert!(all(&run(&mut c, 41, "web/src/big2.ts", &plain)).is_empty());
}

#[test]
fn the_refs_adapters_hold_a_called_name_once() {
    let (_d, mut c) = cache();
    let e = AdapterSet::refs().extract(
        &mut c,
        &[42; 20],
        "web/src/a.ts",
        || Some(b"getOrder(1); api.getOrder(2); other(3);".to_vec()),
        &Limits::default(),
    );
    let names: Vec<String> = all(&e)
        .iter()
        .map(|f| match f.attrs.get("name") {
            Some(AttrValue::Str(s)) => s.as_str().to_owned(),
            Some(AttrValue::Parts { parts }) => format!("{:?}", parts.as_slice()),
            None => String::new(),
        })
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

/// XS-16: one golden per client library. Each source publishes to a channel and consumes one.
#[test]
fn event_clients_golden() {
    const KAFKAJS: &str = r#"import { Kafka } from "kafkajs";
const producer = kafka.producer();
await producer.send({ topic: "order.paid", messages: [{ value: "x" }] });
await consumer.subscribe({ topic: `orders.${region}` });
await consumer.subscribe({ topics: ["a.b", Topics.C] });
res.send({ topic: "not-a-producer" });
"#;
    const AMQP: &str = r#"const amqp = require("amqplib");
channel.publish("orders", "order.paid", Buffer.from("x"));
channel.sendToQueue("emails", Buffer.from("x"));
channel.consume("emails", handle);
channel.bindQueue("audit", "orders", "order.#");
"#;
    const BULL: &str = r#"import { Queue, Worker } from "bullmq";
const q = new Queue("reports", { connection });
new Worker(process.env.REPORT_QUEUE, handler);
const stack = new Queue();
"#;
    const AWS: &str = r#"import { SQSClient, SendMessageCommand, ReceiveMessageCommand } from "@aws-sdk/client-sqs";
import { PublishCommand } from "@aws-sdk/client-sns";
await c.send(new SendMessageCommand({ QueueUrl: "https://sqs.eu-west-1.amazonaws.com/123456789012/orders?x=1", MessageBody: "x" }));
await c.send(new ReceiveMessageCommand({ QueueUrl: URL }));
await c.send(new PublishCommand({ TopicArn: "arn:aws:sns:eu-west-1:123456789012:order-paid", Message: "x" }));
sqs.receiveMessage({ QueueUrl: URL2 });
"#;
    const NATS: &str = r#"import { connect } from "nats";
nc.publish("order.paid", sc.encode("x"));
nc.subscribe("order.>");
rxjs.subscribe("not-nats");
"#;
    const REDIS: &str = r#"import Redis from "ioredis";
redis.publish("order:paid", "x");
sub.subscribe("order:paid", "order:shipped", cb);
sub.psubscribe("order:*");
subject.subscribe("nope");
"#;
    const SARAMA: &str = r#"package main
import "github.com/IBM/sarama"
func f() {
	msg := &sarama.ProducerMessage{Topic: "order.paid", Value: v}
	p, _ := consumer.ConsumePartition("order.paid", 0, sarama.OffsetNewest)
	group.Consume(ctx, []string{"order.shipped", "order.refunded"}, h)
}
"#;
    const SEGMENT: &str = r#"package main
import kafka "github.com/segmentio/kafka-go"
func f() {
	w := &kafka.Writer{Addr: kafka.TCP("k:9092"), Topic: "order.paid"}
	r := kafka.NewReader(kafka.ReaderConfig{Brokers: b, Topic: "order.shipped"})
}
"#;
    let (_d, mut c) = cache();
    let mut out = Vec::new();
    for (i, (name, path, src)) in [
        ("kafkajs", "kafka.ts", KAFKAJS),
        ("amqplib", "amqp.js", AMQP),
        ("bullmq", "bull.ts", BULL),
        ("aws", "aws.ts", AWS),
        ("nats", "nats.ts", NATS),
        ("redis", "redis.ts", REDIS),
        ("sarama", "sarama.go", SARAMA),
        ("segmentio", "segment.go", SEGMENT),
    ]
    .into_iter()
    .enumerate()
    {
        let e = run(&mut c, 60 + i as u8, path, src);
        out.push(format!("== {name}\n{}", pretty(&e)));
    }
    insta::assert_snapshot!(out.join("\n"));
}

macro_rules! fixture {
    ($snap:literal, $adapter:literal, $path:literal, $file:literal) => {
        (
            $snap,
            $adapter,
            $path,
            include_str!(concat!("../../adapters/", $file)),
        )
    };
}

/// XS-15: (snapshot, adapter, the path the fixture sits at, its source). Every adapter has a row.
const GOLDEN: &[(&str, &str, &str, &str)] = &[
    fixture!(
        "nestjs",
        "nestjs",
        "orders/src/orders.controller.ts",
        "nestjs/fixture/orders.controller.ts"
    ),
    fixture!(
        "nextjs_route",
        "nextjs",
        "web/src/app/api/orders/[id]/route.ts",
        "nextjs/fixture/route.ts"
    ),
    fixture!(
        "nextjs_api",
        "nextjs",
        "web/pages/api/orders/index.ts",
        "nextjs/fixture/api-handler.ts"
    ),
    fixture!(
        "nextjs_page",
        "nextjs-pages",
        "web/src/app/(shop)/orders/[id]/page.tsx",
        "nextjs-pages/fixture/page.tsx"
    ),
    fixture!(
        "fastapi",
        "fastapi",
        "orders/app/orders.py",
        "fastapi/fixture/orders.py"
    ),
    fixture!("gin", "gin", "orders/main.go", "gin/fixture/main.go"),
    fixture!("grpc", "grpc", "orders/server.go", "grpc/fixture/server.go"),
    fixture!(
        "k8s_cronjob",
        "k8s-cronjob",
        "deploy/k8s/cronjob.yaml",
        "k8s-cronjob/fixture/cronjob.yaml"
    ),
    fixture!(
        "laravel",
        "laravel",
        "shop/routes/api.php",
        "laravel/fixture/api.php"
    ),
    fixture!(
        "go_http",
        "go-http",
        "orders/client.go",
        "go-http/fixture/client.go"
    ),
    fixture!(
        "python_http",
        "python-http",
        "notifier/client.py",
        "python-http/fixture/client.py"
    ),
    fixture!(
        "guzzle",
        "guzzle",
        "shop/app/Client.php",
        "guzzle/fixture/Client.php"
    ),
];

#[test]
fn every_framework_adapter_has_a_golden_fixture() {
    let set = AdapterSet::builtin();
    for (n, (snap, adapter, path, src)) in GOLDEN.iter().enumerate() {
        let (_d, mut c) = cache();
        let e = run(&mut c, 100 + n as u8, path, src);
        let a = set.adapters().iter().find(|a| a.name == *adapter).unwrap();
        let mut out: Vec<String> = e
            .facts
            .iter()
            .filter(|f| f.name == *adapter)
            .flat_map(|f| &f.facts)
            .map(|f| serde_json::to_string(f).unwrap())
            .collect();
        assert!(!out.is_empty(), "{snap} found nothing");
        for kind in ["route", "entrypoint", "prefix"] {
            if let Some(p) = a.path_for(kind, path) {
                out.push(format!("path_rule {kind} {p}"));
            }
        }
        insta::assert_snapshot!(*snap, out.join("\n"));
    }
    let named: Vec<_> = GOLDEN.iter().map(|g| g.1).collect();
    for a in set.adapters() {
        assert!(
            // Those have goldens of their own (XS-03, XS-11, XS-16's event_clients_golden).
            [
                "express",
                "fetch",
                "codegen",
                "codegen-go",
                "events",
                "events-go"
            ]
            .contains(&a.name.as_str())
                || named.contains(&a.name.as_str()),
            "{} has no golden fixture",
            a.name
        );
    }
}

#[test]
fn a_router_file_without_a_route_is_flagged_once_and_a_routed_one_is_not() {
    let (_d, mut c) = cache();
    let flagged = |e: &Extracted| {
        all(e)
            .iter()
            .any(|f| f.kind == FactKind::Entrypoint && f.evidence.kind == EvidenceType::Inferred)
    };
    let e = run(
        &mut c,
        90,
        "api/src/health.ts",
        "import express from 'express';\nexport const x = 1;\n",
    );
    assert!(flagged(&e), "{}", pretty(&e));
    let e = run(
        &mut c,
        91,
        "api/src/routes/util.ts",
        "export const x = 1;\n",
    );
    assert!(flagged(&e), "under routes/");
    let e = run(&mut c, 92, "api/src/util.ts", "export const x = 1;\n");
    assert!(!flagged(&e));
    let e = run(&mut c, 93, "api/src/s.ts", ORDERS_SERVER);
    assert!(!flagged(&e), "{}", pretty(&e));
    // The answer is cached with the facts.
    let again = AdapterSet::builtin().extract(
        &mut c,
        &[90; 20],
        "api/src/health.ts",
        || panic!("read"),
        &Limits::default(),
    );
    assert!(flagged(&again));
}
