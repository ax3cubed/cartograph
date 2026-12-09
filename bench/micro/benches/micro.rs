//! SRV-31: criterion micro-benchmarks for the hot paths section 6's gates rest on. Every input is
//! generated in memory, so a run needs no clone and no network. `src/main.rs` gates the results
//! against `budgets.toml`.
//!
//! Each benchmark goes through a public entry point, not a module's internals, so a rewrite behind
//! it (the resolver is being rewritten on another branch) keeps the benchmark and its budget:
//!
//! - `extract/<lang>`: `cartograph_parse::extractor_for` and `Extractor::extract`, one file per kind.
//! - `resolve/*`: `cartograph_facts::from_scratch` (the oracle every replay must equal) and
//!   `cartograph_facts::Replay::apply` (the incremental resolver a build drives), both re-exported
//!   at the crate root. Facts come from the extractors, so the inputs don't depend on fact layout.
//! - `intervals/*`: `cartograph_index::bench::write_history`, a `#[doc(hidden)]` shim over the
//!   `Rows` writer a build uses (commits, lineages, links, intervals, in batches).
//! - `routes/*`: `cartograph_index::links::http::{normalise, normalise_route, match_segs,
//!   from_scratch}`: template normalising, the direct matcher, and the trie resolver.

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use cartograph_git::{Change, CommitStep, ObjectId};
use cartograph_index::links::http::{
    self, Alias, CallSite, Kind, RouteSite, Site, SiteKey, call_target,
};
use cartograph_parse::{BlobFacts, extractor_for};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

// ---------------------------------------------------------------------------------------------
// Inputs

fn ts_file(i: usize, n: usize) -> String {
    let mut s = String::new();
    for k in 1..=6 {
        let j = (i + k * 7) % n;
        s.push_str(&format!("import {{ f{j} }} from \"./m{j}\";\n"));
    }
    s.push_str("import express from \"express\";\nimport type { Req } from \"@acme/types\";\n");
    s.push_str("const lazy = () => import(\"./lazy\");\nexport * from \"./shared\";\n\n");
    for k in 0..20 {
        s.push_str(&format!(
            "export function f{i}_{k}(a: number, b: string): string {{\n  const x = a * {k};\n  return `${{b}}-${{x}}`;\n}}\n\n"
        ));
    }
    s.push_str(&format!("export const f{i} = () => f{i}_0(1, \"a\");\n"));
    s
}

const GO: &str = r#"package orders

import (
	"context"
	"fmt"
	"net/http"

	"github.com/acme/shop/internal/billing"
	"github.com/acme/shop/internal/store"
	pb "github.com/acme/shop/gen/orders/v1"
)

type Server struct {
	store   *store.Store
	billing *billing.Client
}

func (s *Server) Get(ctx context.Context, req *pb.GetRequest) (*pb.Order, error) {
	o, err := s.store.Order(ctx, req.Id)
	if err != nil {
		return nil, fmt.Errorf("order %s: %w", req.Id, err)
	}
	return o, nil
}

func (s *Server) Routes(mux *http.ServeMux) {
	mux.HandleFunc("GET /orders/{id}", s.handleGet)
	mux.HandleFunc("POST /orders", s.handleCreate)
}
"#;

const PY: &str = r#"import os
import json
from typing import Optional
from django.db import models
from .billing import charge
from ..common.money import Money
from shop.orders.models import Order, Line


class OrderService:
    def __init__(self, repo):
        self.repo = repo

    def get(self, order_id: str) -> Optional[Order]:
        return self.repo.find(order_id)

    def total(self, order: Order) -> Money:
        return sum((l.price for l in order.lines), Money(0))

    def pay(self, order: Order):
        return charge(order.customer, self.total(order))
"#;

const PHP: &str = r#"<?php

declare(strict_types=1);

namespace App\Http\Controllers;

use App\Models\Order;
use App\Services\Billing\Charger;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;

require_once __DIR__ . '/../helpers.php';

class OrderController extends Controller
{
    public function __construct(private Charger $charger) {}

    public function show(string $id): Order
    {
        return Order::findOrFail($id);
    }

    public function pay(Request $request, string $id)
    {
        $order = Order::findOrFail($id);
        return $this->charger->charge($order);
    }
}
"#;

const PROTO: &str = r#"syntax = "proto3";

package acme.orders.v1;

import "google/protobuf/timestamp.proto";
import "acme/common/v1/money.proto";

service Orders {
  rpc Get(GetRequest) returns (Order);
  rpc List(ListRequest) returns (stream Order);
  rpc Create(CreateRequest) returns (Order);
}

message GetRequest { string id = 1; }
message ListRequest { int32 page_size = 1; string page_token = 2; }
message CreateRequest { repeated Line lines = 1; }
message Line { string sku = 1; int32 quantity = 2; acme.common.v1.Money price = 3; }
message Order {
  string id = 1;
  repeated Line lines = 2;
  google.protobuf.Timestamp created = 3;
}
"#;

fn openapi() -> String {
    let mut s = String::from(
        "openapi: 3.0.3\ninfo:\n  title: Orders\n  version: 1.0.0\nservers:\n  - url: https://orders.internal/api\npaths:\n",
    );
    for i in 0..30 {
        s.push_str(&format!(
            "  /orders{i}/{{id}}:\n    get:\n      operationId: getOrder{i}\n      parameters:\n        - name: id\n          in: path\n          required: true\n          schema:\n            type: string\n      responses:\n        '200':\n          description: ok\n    delete:\n      operationId: deleteOrder{i}\n      responses:\n        '204':\n          description: gone\n"
        ));
    }
    s
}

fn package_json() -> String {
    r#"{"name":"@acme/web","version":"1.0.0","dependencies":{"express":"^4.19.0","@acme/types":"workspace:*"},"devDependencies":{"typescript":"^5.6.0"}}"#.to_owned()
}

fn facts_of(path: &str, text: &str) -> Option<Arc<BlobFacts>> {
    let (e, kind) = extractor_for(path)?;
    Some(Arc::new(e.extract(kind, text.as_bytes())))
}

/// A blob id for (file, version): distinct, stable, never a real object.
fn oid(file: usize, version: usize) -> ObjectId {
    let mut b = [0u8; 20];
    b[..8].copy_from_slice(&(file as u64).to_be_bytes());
    b[8..16].copy_from_slice(&(version as u64).to_be_bytes());
    b[19] = 1;
    ObjectId::try_from(&b[..]).expect("20 bytes")
}

/// A TypeScript package of `n` files under `src/`, each importing six others.
fn ts_tree(n: usize) -> HashMap<String, Arc<BlobFacts>> {
    let mut tree = HashMap::new();
    for i in 0..n {
        let p = format!("src/m{i}.ts");
        let f = facts_of(&p, &ts_file(i, n)).expect("a TypeScript path");
        tree.insert(p, f);
    }
    tree.insert(
        "package.json".into(),
        facts_of("package.json", &package_json()).expect("a manifest path"),
    );
    tree
}

/// A history of `steps` commits over `n` TypeScript files: the first adds every file, each later
/// one rewrites `per` files so they import a different set (links close and open).
fn history(
    n: usize,
    steps: usize,
    per: usize,
) -> (Vec<CommitStep>, cartograph_index::extract::Facts) {
    let mut facts = HashMap::new();
    let mut out = Vec::new();
    let mut version = vec![0usize; n];
    for s in 0..steps {
        let touched: Vec<usize> = if s == 0 {
            (0..n).collect()
        } else {
            (0..per).map(|k| (s * 31 + k * 13) % n).collect()
        };
        let mut changes = Vec::new();
        for &i in &touched {
            let old = (s > 0).then(|| oid(i, version[i]));
            if s > 0 {
                version[i] += 1;
            }
            let new = oid(i, version[i]);
            let path = format!("src/m{i}.ts");
            // A new version imports a shifted set, so its links change.
            let f = facts_of(&path, &ts_file(i + version[i], n)).expect("ts");
            let kind = extractor_for(&path).expect("ts").1;
            facts.insert((new, kind), f);
            changes.push(Change {
                path,
                old,
                new: Some(new),
            });
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        changes.dedup_by(|a, b| a.path == b.path);
        out.push(CommitStep {
            sha: oid(1_000_000 + s, 0),
            time: 1_700_000_000 + s as i64,
            corrected_time: 1_700_000_000 + s as i64,
            author: "bench".into(),
            summary: format!("step {s}"),
            changes,
            renames: Vec::new(),
            rename_limit: false,
        });
    }
    (out, facts)
}

const SEGS: [&str; 12] = [
    "orders",
    "invoices",
    "customers",
    "payments",
    "carts",
    "items",
    "users",
    "sessions",
    "shipments",
    "refunds",
    "reports",
    "webhooks",
];
const METHODS: [&str; 4] = ["GET", "POST", "PUT", "DELETE"];

fn key(file: i64, line: u32, kind: Kind) -> SiteKey {
    SiteKey {
        file,
        span: [line, 0, line, 10],
        env: 0,
        kind,
    }
}

/// `routes` routes over 20 services and `calls` calls, a third with a host alias, a third with a
/// base-URL prefix the code doesn't spell out, the rest bare paths.
fn route_sites(routes: usize, calls: usize) -> (Vec<Site>, Vec<Alias>) {
    let mut sites = Vec::new();
    for i in 0..routes {
        let a = SEGS[i % 12];
        let b = SEGS[(i / 12) % 12];
        let pattern = match i % 3 {
            0 => format!("/api/{a}/:id/{b}"),
            1 => format!("/api/{a}/{{id}}/{b}/{i}"),
            _ => format!("/{a}/{b}/*"),
        };
        let t = http::normalise_route(METHODS[i % 4], &pattern);
        sites.push(Site::Route(RouteSite {
            key: key((i / 10) as i64, (i % 10) as u32, Kind::Route),
            service: (i % 20) as i64,
            method: t.method,
            segs: t.segs,
        }));
    }
    for i in 0..calls {
        let a = SEGS[(i * 7) % 12];
        let b = SEGS[(i / 5) % 12];
        let id = i.to_string();
        let parts: Vec<(bool, &str)> = match i % 3 {
            0 => vec![
                (false, "http://svc"),
                (false, ""),
                (false, "/api/"),
                (false, a),
                (false, "/"),
                (true, "id"),
                (false, "/"),
                (false, b),
            ],
            1 => vec![
                (true, "base"),
                (false, "/api/"),
                (false, a),
                (false, "/"),
                (false, &id),
                (false, "/"),
                (false, b),
            ],
            _ => vec![
                (false, "/"),
                (false, a),
                (false, "/"),
                (false, b),
                (false, "/x"),
            ],
        };
        let parts: Vec<(bool, String)> = parts
            .into_iter()
            .map(|(e, t)| {
                if t == "http://svc" {
                    (e, format!("http://svc{}", i % 20))
                } else {
                    (e, t.to_owned())
                }
            })
            .collect();
        let parts: Vec<(bool, &str)> = parts.iter().map(|(e, t)| (*e, t.as_str())).collect();
        let Some(target) = call_target(&parts) else {
            continue;
        };
        sites.push(Site::Call(CallSite {
            key: key(10_000 + (i / 10) as i64, (i % 10) as u32, Kind::Call),
            service: 100 + (i % 7) as i64,
            method: METHODS[i % 4].to_ascii_lowercase(),
            target,
        }));
    }
    let aliases = (0..20)
        .map(|s| Alias {
            host: format!("svc{s}"),
            port: None,
            service: s,
        })
        .collect();
    (sites, aliases)
}

// ---------------------------------------------------------------------------------------------
// Benchmarks

fn extract(c: &mut Criterion) {
    let files: [(&str, &str, String); 7] = [
        ("ts", "web/src/orders.ts", ts_file(3, 50)),
        (
            "js",
            "web/src/orders.js",
            ts_file(3, 50).replace("import type", "import"),
        ),
        ("go", "orders/server.go", GO.to_owned()),
        ("python", "shop/orders/service.py", PY.to_owned()),
        (
            "php",
            "app/Http/Controllers/OrderController.php",
            PHP.to_owned(),
        ),
        (
            "proto",
            "proto/acme/orders/v1/orders.proto",
            PROTO.to_owned(),
        ),
        ("openapi", "api/openapi.yaml", openapi()),
    ];
    let mut g = c.benchmark_group("extract");
    for (name, path, text) in &files {
        let (e, kind) = extractor_for(path).unwrap_or_else(|| panic!("no extractor for {path}"));
        let probe = e.extract(kind, text.as_bytes());
        assert!(
            !probe.facts().is_empty(),
            "{name}: the input yields no facts, so the benchmark would measure nothing"
        );
        g.bench_function(*name, |b| {
            b.iter(|| black_box(e.extract(kind, black_box(text.as_bytes()))))
        });
    }
    g.finish();
}

fn resolve(c: &mut Criterion) {
    let tree = ts_tree(500);
    let mut g = c.benchmark_group("resolve");
    g.sample_size(10);
    g.bench_function("from_scratch_500_files", |b| {
        b.iter(|| black_box(cartograph_facts::from_scratch(black_box(&tree))))
    });
    let (steps, facts) = history(300, 50, 5);
    let changes: Vec<Vec<cartograph_facts::replay::Change>> = steps
        .iter()
        .map(|s| cartograph_index::build::changes_of(s, &facts))
        .collect();
    g.bench_function("replay_300_files_50_steps", |b| {
        b.iter(|| {
            let mut r = cartograph_facts::Replay::default();
            for (seq, ch) in changes.iter().enumerate() {
                r.apply(ch, seq as u64);
            }
            black_box(r.links().len())
        })
    });
    g.finish();
}

fn intervals(c: &mut Criterion) {
    let (steps, facts) = history(300, 200, 5);
    let mut g = c.benchmark_group("intervals");
    g.sample_size(10);
    g.bench_function("write_300_files_200_steps", |b| {
        b.iter_batched(
            || {
                let d = tempfile::tempdir().expect("a temp folder");
                let ix =
                    cartograph_store::Index::create(&d.path().join("index.db")).expect("an index");
                (d, ix)
            },
            |(d, ix)| {
                let (links, ivs) = cartograph_index::bench::write_history(&ix.conn, &steps, &facts)
                    .expect("written");
                assert!(links > 0 && ivs >= links);
                drop(ix);
                drop(d);
            },
            BatchSize::PerIteration,
        )
    });
    g.finish();
}

fn routes(c: &mut Criterion) {
    let (sites, aliases) = route_sites(2_000, 5_000);
    let (live, _) = http::from_scratch(&sites, &aliases);
    assert!(
        live.len() > 1_000,
        "the generated calls should link: {} links",
        live.len()
    );
    let mut g = c.benchmark_group("routes");
    g.bench_function("normalise_1000", |b| {
        b.iter(|| {
            for i in 0..1000 {
                let a = SEGS[i % 12];
                black_box(http::normalise(
                    "GET",
                    &format!("https://svc.internal/api/{a}/${{id}}/items?x=1#f"),
                ));
                black_box(http::normalise_route(
                    "get",
                    &format!("/api/{a}/:id/items/*"),
                ));
            }
        })
    });
    let route = http::normalise_route("get", "/api/orders/{id}/items/:item").segs;
    let call = http::normalise("get", "/api/orders/42/items/7").segs;
    g.bench_function("match_segs", |b| {
        b.iter(|| black_box(http::match_segs(black_box(&call), black_box(&route))))
    });
    g.sample_size(10);
    g.bench_function("resolve_2000_routes_5000_calls", |b| {
        b.iter(|| black_box(http::from_scratch(black_box(&sites), black_box(&aliases))))
    });
    g.finish();
}

fn config() -> Criterion {
    // Short by default: CI runs every group in a few minutes (the gate reads the mean).
    Criterion::default()
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .without_plots()
}

criterion_group! {
    name = benches;
    config = config();
    targets = extract, resolve, intervals, routes
}
criterion_main!(benches);
