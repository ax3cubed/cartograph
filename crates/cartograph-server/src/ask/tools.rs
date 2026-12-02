//! AI-02: the five reading tools Ask may call (G6), run on one snapshot per turn, and the handle
//! table that names every row they return.
//!
//! Read-only by type: the adapter holds a [`Snapshot`], which has no write method, and
//! [`Tools::call_pinned`], which has no sync and no correction. `status`, `sync` and `correct` are
//! refused by name. The model never picks the date: `at` is overwritten with the turn's. Repo text
//! stays where the tool put it (`untrusted_text`, F8); handles carry names and paths only.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cartograph_api::types::Freshness;
use cartograph_query::{At, Snapshot, parse_instant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::mcp::{Output, Pin, Tools};

/// A turn's table holds this many handles; rows past it are counted in `left_out`.
pub const MAX_HANDLES: usize = 2_000;

/// A run makes at most this many tool calls (AI-04).
pub const MAX_CALLS: usize = 12;

/// The tools Ask registers (G6), from the one registry MCP uses.
pub const ASK_TOOLS: [&str; 5] = ["find", "describe", "neighbors", "path", "impact"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandleKind {
    Node,
    Link,
    Commit,
    Operation,
}

/// One row a tool returned this turn, as `Handle` in `lib/ask.ts` has it. The model cites
/// `handle`, never a raw id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handle {
    /// `e1`, `e2` …
    pub handle: String,
    pub kind: HandleKind,
    /// The object's id: a node or link id, or a sha.
    pub id: String,
    pub label: String,
    /// The interval in which the object is true, in ms since the epoch.
    pub from: i64,
    /// `null` while it is still true.
    pub to: Option<i64>,
    /// For a link: the node ids at its two ends, which rule 4 of G5 reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<[String; 2]>,
    /// How the row got into the context when no tool returned it: `pagerank` (AI-16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reached_by: Option<String>,
}

/// The handles of one turn. A repeated row keeps its first handle; past [`MAX_HANDLES`] a new row
/// gets none and is counted.
#[derive(Debug, Default)]
pub struct HandleTable {
    rows: Vec<Handle>,
    by_id: HashMap<(HandleKind, String), usize>,
    cap: usize,
    pub left_out: u32,
}

impl HandleTable {
    pub fn new() -> Self {
        Self::with_cap(MAX_HANDLES)
    }

    pub fn with_cap(cap: usize) -> Self {
        Self {
            cap,
            ..Self::default()
        }
    }

    pub fn intern(
        &mut self,
        kind: HandleKind,
        id: &str,
        label: &str,
        from: i64,
        to: Option<i64>,
    ) -> Option<String> {
        if let Some(&i) = self.by_id.get(&(kind, id.to_owned())) {
            return Some(self.rows[i].handle.clone());
        }
        if self.rows.len() >= self.cap {
            self.left_out += 1;
            return None;
        }
        let handle = format!("e{}", self.rows.len() + 1);
        self.by_id.insert((kind, id.to_owned()), self.rows.len());
        self.rows.push(Handle {
            handle: handle.clone(),
            kind,
            id: id.to_owned(),
            label: label.to_owned(),
            from,
            to,
            ends: None,
            reached_by: None,
        });
        Some(handle)
    }

    /// Records the ends of a link's handle.
    pub fn set_ends(&mut self, handle: &str, a: &str, b: &str) {
        if let Some(h) = self.rows.iter_mut().find(|h| h.handle == handle) {
            h.ends = Some([a.to_owned(), b.to_owned()]);
        }
    }

    /// Records how a row reached the context.
    pub fn set_reached(&mut self, handle: &str, by: &str) {
        if let Some(h) = self.rows.iter_mut().find(|h| h.handle == handle) {
            h.reached_by = Some(by.to_owned());
        }
    }

    pub fn rows(&self) -> &[Handle] {
        &self.rows
    }

    pub fn get(&self, handle: &str) -> Option<&Handle> {
        self.rows.iter().find(|h| h.handle == handle)
    }

    /// The table as the app reads it: the `handles` of `Context` in `lib/ask.ts`, and what was left out.
    pub fn to_json(&self) -> Value {
        json!({"handles": self.rows, "left_out": self.left_out})
    }
}

/// One call's result: the tool's own output (rows stamped with a `handle`), how many rows it had
/// and the handles they got.
pub struct ToolOut {
    /// The call's id in the log; `None` for a call refused at the gate.
    pub call_id: Option<String>,
    pub output: Output,
    pub rows: u32,
    pub handles: Vec<String>,
}

/// The adapter: one per turn.
pub struct AskTools<'a, 's> {
    tools: &'a Tools,
    pin: Pin<'a, 's>,
    /// The turn's date as `at` takes it; `None` is now.
    at: Option<String>,
    pub table: HandleTable,
    /// Commit dates (ms) and node names read so far, so a row costs one lookup.
    dates: HashMap<String, i64>,
    names: HashMap<String, String>,
    /// Every call of the turn, in order: what the run API reports as tool.call and tool.result.
    pub log: Vec<CallLog>,
    /// Set by Stop; a call that finds it refuses to start.
    cancel: Option<Arc<AtomicBool>>,
    /// Calls refused at the gate (unknown name, past the limit): they count against the limit.
    refused: usize,
}

/// One call, as the run's events tell it.
#[derive(Debug, Clone)]
pub struct CallLog {
    pub call_id: String,
    pub tool: String,
    pub args: Value,
    pub rows: u32,
    pub handles: Vec<String>,
    pub ms: u32,
}

impl<'a, 's> AskTools<'a, 's> {
    pub fn new(
        tools: &'a Tools,
        snap: &'a Snapshot<'s>,
        ws: &'a str,
        fresh: Freshness,
        at: Option<String>,
    ) -> Self {
        Self {
            tools,
            pin: Pin { snap, fresh, ws },
            at,
            table: HandleTable::new(),
            dates: HashMap::new(),
            names: HashMap::new(),
            log: Vec::new(),
            cancel: None,
            refused: 0,
        }
    }

    /// Lets Stop end the turn between calls.
    pub fn cancel_on(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel = Some(flag);
        self
    }

    pub fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
    }

    /// A node the engine read itself (not through a tool) and cites.
    pub fn adopt_node(&mut self, id: &str, label: &str) -> Option<String> {
        self.names.insert(id.to_owned(), label.to_owned());
        self.table.intern(HandleKind::Node, id, label, 0, None)
    }

    pub fn adopt_link(&mut self, link: &cartograph_api::types::Link) -> Option<String> {
        let mut v = serde_json::to_value(link).unwrap_or_default();
        let (mut rows, mut out) = (0, Vec::new());
        self.link(&mut v, &mut rows, &mut out);
        out.pop()
    }

    pub fn adopt_commit(&mut self, sha: &str, label: &str, date_ms: i64) -> Option<String> {
        self.table
            .intern(HandleKind::Commit, sha, label, date_ms, None)
    }

    /// A commit's date in ms, 0 when the index doesn't know it.
    pub fn commit_ms(&mut self, sha: &str) -> i64 {
        self.ms(sha)
    }

    /// The snapshot the turn reads, for the engine's own reads that are not model tools.
    pub fn snapshot(&self) -> &'a Snapshot<'s> {
        self.pin.snap
    }

    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }

    pub fn freshness(&self) -> &Freshness {
        &self.pin.fresh
    }

    /// Calls `name` with `args`: validated as the tool validates them (a closed schema, ranges),
    /// pinned to the turn's date, and each returned row given a handle.
    pub fn call(&mut self, name: &str, args: Value) -> ToolOut {
        self.call_many(vec![(name.to_owned(), args)])
            .pop()
            .expect("one call, one result")
    }

    /// Several calls of one model round, in order, on the turn's one snapshot.
    // ponytail: a snapshot owns one SQLite connection and is not `Sync`, so "concurrent" reads of
    // it would queue on that connection anyway; they run one after another.
    pub fn call_many(&mut self, calls: Vec<(String, Value)>) -> Vec<ToolOut> {
        calls
            .into_iter()
            .map(|(name, args)| match self.gate(&name, args) {
                Err(refused) => refused,
                Ok(args) => {
                    let started = Instant::now();
                    let call_id = format!("c{}", self.log.len() + 1);
                    let mut output = self.tools.call_pinned(&self.pin, &name, args.clone());
                    let (mut rows, mut handles) = (0u32, Vec::new());
                    if let Some(v) = output.structured.as_mut() {
                        self.stamp(&name, v, &mut rows, &mut handles);
                    }
                    self.log.push(CallLog {
                        call_id: call_id.clone(),
                        tool: name,
                        args,
                        rows,
                        handles: handles.clone(),
                        ms: started.elapsed().as_millis() as u32,
                    });
                    ToolOut {
                        call_id: Some(call_id),
                        output,
                        rows,
                        handles,
                    }
                }
            })
            .collect()
    }

    /// The arguments a call may run with, or the error result that stands in for it.
    fn gate(&mut self, name: &str, mut args: Value) -> Result<Value, ToolOut> {
        let refuse = |content: String| ToolOut {
            call_id: None,
            output: Output {
                structured: None,
                content,
                is_error: true,
            },
            rows: 0,
            handles: Vec::new(),
        };
        if !ASK_TOOLS.contains(&name) {
            self.refused += 1;
            return Err(refuse(format!(
                "Error: no such tool. Ask has find, describe, neighbors, path and impact, not {}. Try: one of those.",
                name.chars().take(40).collect::<String>()
            )));
        }
        if let Some(o) = args.as_object_mut() {
            // ponytail: `impact` has no `at` (it reads the index as it is now), so only the other
            // four are pinned; the model's own `at` is dropped either way.
            o.remove("at");
            if name != "impact"
                && let Some(at) = &self.at
            {
                o.insert("at".into(), json!(at));
            }
        }
        if self.cancelled() {
            return Err(refuse(
                "Error: stopped. The run was stopped. Try: ask again.".into(),
            ));
        }
        if self.log.len() + self.refused >= MAX_CALLS {
            self.refused += 1;
            return Err(refuse(
                "Error: too many tool calls. A run makes at most 12. Try: a narrower question."
                    .into(),
            ));
        }
        Ok(args)
    }

    fn ms(&mut self, sha: &str) -> i64 {
        if let Some(&t) = self.dates.get(sha) {
            return t;
        }
        let t = self
            .pin
            .snap
            .commit_by_sha(sha)
            .ok()
            .and_then(|c| parse_instant(&c.date))
            .map_or(0, |s| s * 1000);
        self.dates.insert(sha.to_owned(), t);
        t
    }

    fn put(&mut self, row: &mut Value, h: Option<String>, rows: &mut u32, out: &mut Vec<String>) {
        *rows += 1;
        if let Some(h) = h {
            row["handle"] = json!(h);
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }

    /// A node row: `{id, name, path, …}`. Nodes come back from a tool called at the turn's date, so
    /// they are true then; the interval opens at the first step (`from` 0) unless `added` is known.
    // ponytail: the exact interval of a node is one `node_detail` per row (it computes metrics);
    // describe supplies it for its own node, every other row says "since the start".
    fn node(
        &mut self,
        row: &mut Value,
        interval: Option<(i64, Option<i64>)>,
        rows: &mut u32,
        out: &mut Vec<String>,
    ) {
        let Some(id) = row["id"].as_str().map(str::to_owned) else {
            return;
        };
        let label = [&row["name"], &row["path"]]
            .iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
            .unwrap_or(&id)
            .to_owned();
        self.names.insert(id.clone(), label.clone());
        let (from, to) = interval.unwrap_or((0, None));
        let h = self.table.intern(HandleKind::Node, &id, &label, from, to);
        self.put(row, h, rows, out);
    }

    fn link(&mut self, row: &mut Value, rows: &mut u32, out: &mut Vec<String>) {
        let Some(id) = row["id"].as_str().map(str::to_owned) else {
            return;
        };
        let end = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let (a, b) = (end(&row["from"]), end(&row["to"]));
        let name = |s: &Self, k: &str| s.names.get(k).cloned().unwrap_or_else(|| k.to_owned());
        let label = format!(
            "{} {} {}",
            name(self, &a),
            row["kind"].as_str().unwrap_or("links"),
            name(self, &b)
        );
        let from = row["added"]["sha"].as_str().map_or(0, |s| self.ms(s));
        let to = row["removed"]["sha"].as_str().map(|s| self.ms(s));
        let h = self.table.intern(HandleKind::Link, &id, &label, from, to);
        if let Some(h) = &h {
            self.table.set_ends(h, &a, &b);
        }
        self.put(row, h, rows, out);
    }

    fn nodes(&mut self, v: Option<&mut Value>, rows: &mut u32, out: &mut Vec<String>) {
        if let Some(a) = v.and_then(Value::as_array_mut) {
            for n in a {
                self.node(n, None, rows, out);
            }
        }
    }

    /// Stamps every row of `v` (a tool's `structuredContent`) with its handle. Nodes first, so a
    /// link's label can name its ends.
    fn stamp(&mut self, tool: &str, v: &mut Value, rows: &mut u32, out: &mut Vec<String>) {
        let d = &mut v["data"];
        match tool {
            "find" => {
                self.nodes(d.get_mut("results"), rows, out);
                if d["near"].is_object() {
                    self.node(&mut d["near"], None, rows, out);
                }
            }
            "describe" => {
                let span = d["detail"]["added"]["sha"].as_str().map(str::to_owned);
                let gone = d["detail"]["removed"]["sha"].as_str().map(str::to_owned);
                let interval = span.map(|a| {
                    let from = self.ms(&a);
                    (from, gone.map(|g| self.ms(&g)))
                });
                self.node(&mut d["detail"]["node"], interval, rows, out);
                self.nodes(d.get_mut("children"), rows, out);
            }
            "neighbors" => {
                if let Some(a) = d.get_mut("rows").and_then(Value::as_array_mut) {
                    for r in a.iter_mut() {
                        self.node(&mut r["node"], None, rows, out);
                    }
                    for r in a.iter_mut() {
                        self.link(&mut r["link"], rows, out);
                    }
                }
            }
            "path" => {
                self.nodes(d.get_mut("nodes"), rows, out);
                if let Some(ps) = d.get_mut("paths").and_then(Value::as_array_mut) {
                    for p in ps {
                        if let Some(hops) = p.get_mut("hops").and_then(Value::as_array_mut) {
                            for h in hops {
                                self.link(h, rows, out);
                            }
                        }
                    }
                }
            }
            "impact" => {
                self.nodes(d.get_mut("changed"), rows, out);
                if let Some(a) = d.get_mut("affected").and_then(Value::as_array_mut) {
                    for r in a {
                        self.node(&mut r["node"], None, rows, out);
                    }
                }
                self.nodes(d.get_mut("services"), rows, out);
            }
            _ => {}
        }
    }
}

/// The turn's date as `at` takes it: `None` for now, else an RFC 3339 time.
pub fn at_arg(t_ms: Option<i64>) -> Option<String> {
    t_ms.map(|ms| cartograph_query::rfc3339(ms.div_euclid(1000)))
}

/// `At` for engine reads that go to the snapshot directly.
pub fn at_of(t_ms: Option<i64>) -> At {
    t_ms.map_or(At::Now, |ms| At::Time(ms.div_euclid(1000)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_count_up_and_a_repeat_keeps_its_first() {
        let mut t = HandleTable::new();
        let a = t.intern(HandleKind::Node, "n1", "a.ts", 0, None);
        let b = t.intern(HandleKind::Link, "l1", "a imports b", 5, Some(9));
        let again = t.intern(HandleKind::Node, "n1", "renamed", 3, None);
        assert_eq!((a.as_deref(), b.as_deref()), (Some("e1"), Some("e2")));
        assert_eq!(again.as_deref(), Some("e1"));
        // The same id as a different kind is another object.
        assert_eq!(
            t.intern(HandleKind::Commit, "n1", "c", 0, None).as_deref(),
            Some("e3")
        );
        assert_eq!(t.rows().len(), 3);
        assert_eq!(t.rows()[0].label, "a.ts");
    }

    #[test]
    fn past_the_cap_rows_get_no_handle_and_are_counted() {
        let mut t = HandleTable::with_cap(3);
        for i in 0..5 {
            let h = t.intern(HandleKind::Node, &format!("n{i}"), "x", 0, None);
            assert_eq!(h.is_some(), i < 3, "{i}");
        }
        // A repeat of a kept row still resolves, and costs nothing.
        assert_eq!(
            t.intern(HandleKind::Node, "n1", "x", 0, None).as_deref(),
            Some("e2")
        );
        assert_eq!((t.rows().len(), t.left_out), (3, 2));
        assert_eq!(HandleTable::new().cap, MAX_HANDLES);
        assert_eq!(MAX_HANDLES, 2_000);
    }

    #[test]
    fn the_table_is_json_in_the_shape_of_handle_in_lib_ask_ts() {
        let mut t = HandleTable::new();
        t.intern(HandleKind::Link, "l1", "a imports b", 1_000, None);
        t.intern(HandleKind::Node, "n1", "a.ts", 0, Some(2_000));
        let j = t.to_json();
        assert_eq!(
            j["handles"][0],
            json!({"handle": "e1", "kind": "link", "id": "l1", "label": "a imports b",
                   "from": 1000, "to": null})
        );
        assert_eq!(j["handles"][1]["to"], 2_000);
        assert_eq!(j["left_out"], 0);
        let back: Vec<Handle> = serde_json::from_value(j["handles"].clone()).unwrap();
        assert_eq!(back, t.rows());
    }

    #[test]
    fn dates_become_at_arguments() {
        assert_eq!(at_arg(None), None);
        assert_eq!(
            at_arg(Some(1_700_000_000_000)).as_deref(),
            Some("2023-11-14T22:13:20Z")
        );
        assert_eq!(at_of(None), At::Now);
        assert_eq!(at_of(Some(1_700_000_000_999)), At::Time(1_700_000_000));
    }
}
