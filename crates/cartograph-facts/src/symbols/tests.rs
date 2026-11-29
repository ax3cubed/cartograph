use proptest::prelude::*;

use super::*;

/// Files of the fixture: (path, package, source). The import links of the index are emulated: a
/// file imports every file one of its import or re-export specifiers can name.
type Src = (&'static str, i64, &'static str);

struct MemWorld {
    files: Vec<Rc<FileCtx>>,
}

impl World for MemWorld {
    fn file(&self, id: i64) -> Option<Rc<FileCtx>> {
        self.files.iter().find(|f| f.id == id).cloned()
    }
    fn package_files(&self, package: Option<i64>, name: &str) -> Vec<i64> {
        self.files
            .iter()
            .filter(|f| package.is_some() && f.package == package)
            .filter(|f| f.syms.defs.iter().any(|d| d.name == name))
            .map(|f| f.id)
            .collect()
    }
    fn all_files(&self, name: &str) -> Vec<i64> {
        self.files
            .iter()
            .filter(|f| f.syms.defs.iter().any(|d| d.name == name))
            .map(|f| f.id)
            .take(MAX_GUESS + 1)
            .collect()
    }
}

fn world(srcs: &[Src]) -> MemWorld {
    let parsed: Vec<(i64, &Src, FileSymbols)> = srcs
        .iter()
        .enumerate()
        .map(|(i, s)| (i as i64 + 1, s, extract(s.0, s.2.as_bytes()).unwrap()))
        .collect();
    let files = parsed
        .iter()
        .map(|(id, s, syms)| {
            let imports = parsed
                .iter()
                .filter(|(o, t, _)| {
                    o != id
                        && syms
                            .refs
                            .iter()
                            .filter(|r| matches!(r.role, Role::Import | Role::Reexport))
                            .filter_map(|r| r.spec.as_deref())
                            .any(|spec| spec_matches(s.0, spec, t.0))
                })
                .map(|(o, t, _)| (*o, t.0.to_owned()))
                .collect();
            Rc::new(FileCtx {
                id: *id,
                path: s.0.to_owned(),
                package: Some(s.1),
                syms: syms.clone(),
                imports,
            })
        })
        .collect();
    MemWorld { files }
}

fn name(w: &MemWorld, s: &SymId) -> String {
    let f = w.file(s.file).unwrap();
    format!("{}:{}", f.path, s.descriptor)
}

fn show(w: &MemWorld, edges: &[Edge]) -> Vec<String> {
    let mut v: Vec<String> = edges
        .iter()
        .map(|e| format!("{} -> {} {:?}", name(w, &e.from), name(w, &e.to), e.level))
        .collect();
    v.sort();
    v.dedup();
    v
}

fn all_edges(w: &MemWorld) -> Vec<Edge> {
    let mut v: Vec<Edge> = w.files.iter().flat_map(|f| edges_of(w, f)).collect();
    v.sort();
    v
}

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

const BARREL: &str = r#"export { notify } from "./notify";
"#;

const NOTIFY: &str = r#"export function notify(id: string) {
  send(id);
}
function send(id: string) {}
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

const JOB: &str = r#"export function run(queue: Queue) {
  queue.create({});
}
"#;

const FIXTURE: &[Src] = &[
    ("orders/src/service.ts", 1, SERVICE),
    ("orders/src/validate.ts", 1, VALIDATE),
    ("orders/src/audit.ts", 1, AUDIT),
    ("orders/src/events/index.ts", 1, BARREL),
    ("orders/src/events/notify.ts", 1, NOTIFY),
    ("orders/src/api.ts", 1, API),
    ("jobs/src/job.ts", 2, JOB),
];

#[test]
fn a_typescript_file_lists_its_functions() {
    let w = world(FIXTURE);
    let service = &w.files[0].syms;
    let got: Vec<_> = service
        .defs
        .iter()
        .map(|d| format!("{} {} {}", d.kind.as_str(), d.descriptor, d.exported))
        .collect();
    assert_eq!(
        got,
        [
            "class OrderService# true",
            "method OrderService#create(). true",
            "method OrderService#persist(). true",
            "function cancel(). true",
            "function helper(). false",
            "function store(). false",
        ]
    );
}

/// The hand count for `service.ts`: every call its functions make, read off the source above.
#[test]
fn callees_of_a_real_looking_file_match_a_hand_count() {
    let w = world(FIXTURE);
    let got = show(&w, &edges_of(&w, &w.files[0]));
    let s = "orders/src/service.ts";
    let mut want = [
        // create(): validate (imported by name), this.persist, audit.record (through the namespace
        // import), notify (imported from a barrel that re-exports it from ./notify).
        format!("{s}:OrderService#create(). -> orders/src/validate.ts:validate(). Exact"),
        format!("{s}:OrderService#create(). -> {s}:OrderService#persist(). Exact"),
        format!("{s}:OrderService#create(). -> orders/src/audit.ts:record(). Exact"),
        format!("{s}:OrderService#create(). -> orders/src/events/notify.ts:notify(). Exact"),
        // persist(): store.
        format!("{s}:OrderService#persist(). -> {s}:store(). Exact"),
        // cancel(): helper, audit.record.
        format!("{s}:cancel(). -> {s}:helper(). Exact"),
        format!("{s}:cancel(). -> orders/src/audit.ts:record(). Exact"),
        // helper(): notify.
        format!("{s}:helper(). -> orders/src/events/notify.ts:notify(). Exact"),
    ];
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn callers_come_with_a_level_and_a_name_alone_is_guessed() {
    let w = world(FIXTURE);
    let all = show(&w, &all_edges(&w));
    let into = |to: &str| -> Vec<&String> {
        all.iter()
            .filter(|l| l.contains(&format!("-> {to} ")))
            .collect()
    };
    // notify() is called by create() and helper(), nobody else.
    assert_eq!(
        into("orders/src/events/notify.ts:notify().").len(),
        2,
        "{all:#?}"
    );
    // create(): api.ts calls it on `svc`, whose type this pass doesn't know, but it is the only
    // exported `create` of the package (likely); the job in another package calls a `create` on a
    // queue: the name alone (guessed).
    assert_eq!(
        into("orders/src/service.ts:OrderService#create().")
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "jobs/src/job.ts:run(). -> orders/src/service.ts:OrderService#create(). Guessed",
            "orders/src/api.ts:post(). -> orders/src/service.ts:OrderService#create(). Likely",
        ]
    );
    // `new OrderService()` at the top of api.ts and `cancel(req.id)` in del() are exact.
    assert!(
        all.contains(&"orders/src/api.ts: -> orders/src/service.ts:OrderService# Exact".to_owned())
    );
    assert!(
        all.contains(
            &"orders/src/api.ts:del(). -> orders/src/service.ts:cancel(). Exact".to_owned()
        )
    );
}

#[test]
fn a_moved_file_keeps_its_symbol_ids() {
    let w = world(FIXTURE);
    let moved: Vec<Src> = FIXTURE
        .iter()
        .map(|&(p, k, s)| match p {
            "orders/src/audit.ts" => ("orders/src/log/audit.ts", k, s),
            _ => (p, k, s),
        })
        .collect();
    // The `./audit` import no longer names the file by its new path, as in the index, where the
    // import link moves with the file: the namespace call still resolves through the lineage id.
    let w2 = {
        let mut w2 = world(&moved);
        for f in &mut w2.files {
            if f.id == 1 {
                let mut c = (**f).clone();
                c.imports = w.files[0].imports.clone();
                *f = Rc::new(c);
            }
        }
        w2
    };
    let ids = |w: &MemWorld| -> Vec<(SymId, SymId, Level)> {
        edges_of(w, &w.files[0])
            .into_iter()
            .map(|e| (e.from, e.to, e.level))
            .collect()
    };
    assert_eq!(ids(&w), ids(&w2));
}

#[test]
fn a_moniker_is_scip_style() {
    assert_eq!(
        moniker(
            "npm",
            "orders",
            "",
            "orders/src/service.ts",
            "OrderService#create()."
        ),
        "cartograph npm orders . orders/src/service.ts/OrderService#create()."
    );
    assert_eq!(
        moniker("npm", "my pkg", "1.2.0", "a b.ts", "f()."),
        "cartograph npm my%20pkg 1.2.0 a%20b.ts/f()."
    );
}

#[test]
fn a_repeated_name_takes_a_disambiguator() {
    let s = extract(
        "a.ts",
        b"function f(a: string) {}\nfunction f(a: number) {}\nfunction f() {}\n",
    )
    .unwrap();
    let d: Vec<_> = s.defs.iter().map(|d| d.descriptor.as_str()).collect();
    assert_eq!(d, ["f().", "f(+1).", "f(+2)."]);
}

#[test]
fn a_barrel_loop_stops() {
    let w = world(&[
        (
            "a/index.ts",
            1,
            "export * from \"./b\";\nexport function top() {}\n",
        ),
        ("a/b.ts", 1, "export * from \"./index\";\n"),
        (
            "a/use.ts",
            1,
            "import { nothing } from \"./b\";\nnothing();\n",
        ),
    ]);
    assert!(edges_of(&w, &w.files[2]).is_empty());
}

// ---------------------------------------------------------------------- goldens, per language

fn render(path: &str, src: &str) -> String {
    let s = extract(path, src.as_bytes()).unwrap();
    let mut out = String::new();
    for d in &s.defs {
        out.push_str(&format!(
            "def {} {} {} container={} exported={} @{}:{}-{}:{}\n",
            d.descriptor,
            d.kind.as_str(),
            d.name,
            d.container.as_deref().unwrap_or("-"),
            d.exported,
            d.span[0],
            d.span[1],
            d.span[2],
            d.span[3],
        ));
    }
    for r in &s.refs {
        out.push_str(&format!(
            "ref {:?} {} recv={} local={} spec={} @{}:{}\n",
            r.role,
            r.name,
            r.receiver.as_deref().unwrap_or("-"),
            r.local.as_deref().unwrap_or("-"),
            r.spec.as_deref().unwrap_or("-"),
            r.span[0],
            r.span[1],
        ));
    }
    out
}

#[test]
fn golden_typescript() {
    insta::assert_snapshot!(render("orders/src/service.ts", SERVICE));
}

#[test]
fn golden_typescript_types_and_requires() {
    insta::assert_snapshot!(render(
        "lib/types.ts",
        r#"import def, { a, b as c } from "./m";
export * from "./all";
export { x as y } from "./x";
const { p, q: r } = require("./cjs");
const fs = require("fs");
export interface Shape { area(): number }
export type Id = string;
export enum Color { Red }
export abstract class Base { run(): void {} }
export const make = (s: Shape): Id => new Impl(s).id();
const widget: Widget<Id> = build();
class Impl extends Base implements Shape {
  area() { return this.run() ?? 0; }
}
"#
    ));
}

#[test]
fn golden_javascript() {
    insta::assert_snapshot!(render(
        "web/app.js",
        r#"const { load } = require("./load");
function boot() { load(); init.start(); }
const init = function () {};
module.exports = { boot };
export default class App { static make() { return new App(); } render() { boot(); } }
"#
    ));
}

#[test]
fn golden_go() {
    insta::assert_snapshot!(render(
        "svc/orders.go",
        r#"package svc

type Order struct{ ID string }

func Create(o Order) error { return save(o) }

func save(o Order) error { return db.Insert(o) }

func (s *Server) Handle(w http.ResponseWriter) { Create(s.order); fmt.Println("x") }
"#
    ));
}

#[test]
fn golden_python() {
    insta::assert_snapshot!(render(
        "svc/orders.py",
        r#"from .store import save, load as fetch
import os

def create(o):
    save(o)
    return fetch(o.id)

def _private():
    os.getcwd()

class Service:
    def handle(self, o):
        create(o)
        self.audit(o)

    def audit(self, o):
        pass
"#
    ));
}

// -------------------------------------------------------------- the order inputs arrive in

fn reorder(srcs: &[Src], seed: &[usize]) -> MemWorld {
    let mut w = world(srcs);
    let rank = |i: usize| seed.get(i % seed.len().max(1)).copied().unwrap_or(0);
    w.files.sort_by_key(|f| (rank(f.id as usize), f.id));
    w.files = w
        .files
        .iter()
        .map(|f| {
            let mut c = (**f).clone();
            // defs and refs are rebuilt from shuffled copies; imports are reversed
            let mut defs = c.syms.defs.clone();
            let mut refs = c.syms.refs.clone();
            defs.sort_by_key(|d| rank(d.span[0] as usize));
            refs.sort_by_key(|r| rank(r.span[0] as usize + 1));
            defs.reverse();
            refs.reverse();
            let rebuilt = FileSymbols::new(defs, refs);
            assert_eq!(rebuilt, c.syms, "sorting makes the order irrelevant");
            c.syms = rebuilt;
            c.imports.reverse();
            Rc::new(c)
        })
        .collect();
    w
}

proptest! {
    #[test]
    fn the_order_of_the_inputs_never_changes_the_edges(seed in prop::collection::vec(0usize..50, 1..12)) {
        let base = world(FIXTURE);
        let want = show(&base, &all_edges(&base));
        let shuffled = reorder(FIXTURE, &seed);
        prop_assert_eq!(show(&shuffled, &all_edges(&shuffled)), want);
    }
}
