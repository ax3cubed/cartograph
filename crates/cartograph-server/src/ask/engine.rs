//! AI-03: the deterministic engine, a port of `ask()` in `lib/ask.ts` onto the AI-02 adapter.
//!
//! It never calls a model, so it is the floor Ask stands on: with no provider, nothing leaves the
//! machine. Every claim is built from rows the tools returned on one snapshot, so every sentence
//! carries the handles of the nodes, links and commits it names. A name in a sentence is an id the
//! server resolved, never free text turned into a link.
//!
//! Plans are `history`, `path`, `impact`, `describe` and `none`; a `/` tool forces one and `@` ids
//! skip name matching. What the tools can't answer (the commit history of a scope, the reading
//! order of its files) is read from the same snapshot, so the turn still sees one index version.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cartograph_api::types::{Change, Sentence};
use cartograph_query::{At, NeighborQuery, Page, SearchQuery, WORKSPACE, parse_instant};
use serde::Serialize;
use serde_json::{Value, json};

use super::tools::{AskTools, at_of};

const DAY: i64 = 86_400_000;
/// What a plan reads at most: the rows of one history page, the files of one scope.
const MAX_ROWS: usize = 1_000;
/// Words of a question tried as names.
const MAX_WORDS: usize = 24;

/// The node names, commits and text a line is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// A node id.
    Node(String),
    /// A commit sha.
    Commit(String),
}

fn t(s: impl Into<String>) -> Part {
    Part::Text(s.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    History,
    Path,
    Impact,
    Describe,
    None,
}

/// The tools the composer offers after `/`; each forces one plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolId {
    Impact,
    Path,
    Describe,
    Changes,
}

impl ToolId {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "impact" => Self::Impact,
            "path" => Self::Path,
            "describe" => Self::Describe,
            "changes" => Self::Changes,
            _ => return None,
        })
    }

    /// The words the plan is routed on.
    fn words(self) -> &'static str {
        match self {
            Self::Impact => "impact",
            Self::Path => "path",
            Self::Describe => "describe",
            Self::Changes => "changes since",
        }
    }
}

/// The `/` commands, for `GET …/ask/commands`.
pub const COMMANDS: [(&str, &str); 4] = [
    ("impact", "What breaks if a file, module or service changes"),
    ("path", "How one node reaches another"),
    (
        "describe",
        "What a node does, and what it uses and is used by",
    ),
    ("changes", "Links added and removed since a date"),
];

/// Splits composer text into the `/` tool, only at the very start, and the question after it.
pub fn parse_command(text: &str) -> (Option<ToolId>, &str) {
    let Some(rest) = text.strip_prefix('/') else {
        return (None, text);
    };
    let word: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    match ToolId::parse(&word) {
        Some(tool) => (Some(tool), rest[word.len()..].trim_start()),
        None => (None, text),
    }
}

pub const SUGGESTIONS: [&str; 4] = [
    "What breaks if I change schema.ts?",
    "How does checkout reach stripeAdapter?",
    "What changed in billing since June?",
    "What does auth-service do?",
];

pub struct Opts {
    /// Node ids picked with `@`, in order; empty means match names in the question.
    pub ids: Vec<String>,
    pub tool: Option<ToolId>,
    /// The clock: relative dates ("last month") count back from the date asked about.
    pub now_ms: i64,
    /// The date asked about, ms; `None` is now.
    pub t_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Answer {
    pub q: String,
    pub title: String,
    pub lines: Vec<Vec<Part>>,
    /// The lines as the run API sends them: text, and the handles each one stands on.
    pub sentences: Vec<Sentence>,
    /// Evidence to highlight on the map.
    pub nodes: Vec<String>,
    pub links: Vec<String>,
    /// How the answer was reached.
    pub steps: Vec<String>,
    pub plan: Plan,
}

// ---------------------------------------------------------------- dates

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// `fmtDate(t, "dmy")`: "1 Jun 2026", UTC.
pub fn fmt_dmy(ms: i64) -> String {
    let (y, m, d) = civil_from_days(ms.div_euclid(DAY));
    let name = MONTHS[(m - 1) as usize];
    format!("{d} {}{} {y}", name[..1].to_uppercase(), &name[1..])
}

fn bare(w: &str) -> &str {
    w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
}

/// The date a question reaches back to: "last 2 weeks", "this month", "since June (2025)", else 90
/// days before `t`. A port of `since()` in `lib/ask.ts`, with `t` as the clock.
pub fn since(q: &str, t: i64) -> i64 {
    let lower = q.to_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    let unit = |s: &str| -> Option<i64> {
        let s = bare(s);
        let s = s.strip_suffix('s').unwrap_or(s);
        Some(match s {
            "day" => 1,
            "week" => 7,
            "month" => 30,
            "year" => 365,
            _ => return None,
        })
    };
    for i in 0..w.len() {
        if matches!(bare(w[i]), "last" | "past") {
            let n = w.get(i + 1).and_then(|x| bare(x).parse::<i64>().ok());
            let u = w
                .get(i + 1 + usize::from(n.is_some()))
                .and_then(|x| unit(x));
            if let Some(u) = u {
                return t - n.filter(|&n| n != 0).unwrap_or(1) * u * DAY;
            }
        }
    }
    for i in 0..w.len().saturating_sub(1) {
        if bare(w[i]) == "this"
            && let Some(u) = unit(w[i + 1]).filter(|&u| u != 1)
        {
            return t - u * DAY;
        }
    }
    for i in 0..w.len().saturating_sub(1) {
        if !matches!(bare(w[i]), "since" | "from" | "in" | "after") {
            continue;
        }
        let letters: String = w[i + 1]
            .chars()
            .take_while(char::is_ascii_lowercase)
            .collect();
        let Some(m) = (letters.len() >= 3)
            .then(|| MONTHS.iter().position(|x| *x == &letters[..3]))
            .flatten()
        else {
            continue;
        };
        let year = w
            .get(i + 2)
            .map(|x| bare(x))
            .filter(|x| x.len() == 4 && x.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|x| x.parse::<i64>().ok());
        let m = m as i64 + 1;
        let mut y = year.unwrap_or_else(|| civil_from_days(t.div_euclid(DAY)).0);
        if year.is_none() && days_from_civil(y, m, 1) * DAY > t {
            y -= 1;
        }
        return days_from_civil(y, m, 1) * DAY + 12 * 3_600_000;
    }
    t - 90 * DAY
}

// ---------------------------------------------------------------- the engine

#[derive(Clone, Debug)]
struct Info {
    name: String,
    path: String,
    kind: String,
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// What a node is called in a sentence: a file by its name, a service or module by its folder
/// ("billing-service", "invoices"), not by its package name or its "src/invoices" key.
fn shown(kind: &str, name: &str, path: &str) -> String {
    let k = kind.to_lowercase();
    match path.rsplit('/').next() {
        Some(last) if (k == "service" || k == "module") && !last.is_empty() => clean(last),
        _ => clean(name),
    }
}

fn sv(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

const VERB: [(&str, &str, &str); 5] = [
    ("imports", "imports", "importing"),
    ("calls", "calls", "calling"),
    ("http", "calls over HTTP", "calling over HTTP"),
    ("event", "sends events through", "sending events through"),
    ("db", "queries", "querying"),
];

fn verb(kind: &str, ing: bool) -> &'static str {
    let v = VERB.iter().find(|v| v.0 == kind).unwrap_or(&VERB[0]);
    if ing { v.2 } else { v.1 }
}

struct Eng<'x, 'a, 's> {
    a: &'x mut AskTools<'a, 's>,
    at: At,
    info: HashMap<String, Info>,
    service: HashMap<String, Option<String>>,
}

/// The first `max` ids as "a, b, c and N more".
fn list(ids: &[String], max: usize) -> Vec<Part> {
    let mut out = Vec::new();
    for (i, id) in ids.iter().take(max).enumerate() {
        if i > 0 {
            out.push(t(", "));
        }
        out.push(Part::Node(id.clone()));
    }
    if ids.len() > max {
        out.push(t(format!(" and {} more", ids.len() - max)));
    }
    out
}

fn dedupe(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.into_iter().filter(|i| seen.insert(i.clone())).collect()
}

impl Eng<'_, '_, '_> {
    /// A node's name and path: from what a tool returned, else one read of the snapshot.
    fn info(&mut self, id: &str) -> Info {
        if let Some(i) = self.info.get(id) {
            return i.clone();
        }
        let d = self
            .a
            .snapshot()
            .node(id, &self.at)
            .or_else(|_| self.a.snapshot().node(id, &At::Now));
        let i = match d {
            Ok(d) => {
                self.service
                    .insert(id.to_owned(), d.service.as_ref().map(|s| s.0.clone()));
                Info {
                    name: shown(&format!("{:?}", d.kind), &d.name, &d.path),
                    path: clean(&d.path),
                    kind: format!("{:?}", d.kind).to_lowercase(),
                }
            }
            Err(_) => Info {
                name: id.to_owned(),
                path: String::new(),
                kind: String::new(),
            },
        };
        self.info.insert(id.to_owned(), i.clone());
        i
    }

    fn seed(&mut self, n: &Value) {
        if let Some(id) = n["id"].as_str() {
            self.info.entry(id.to_owned()).or_insert_with(|| Info {
                name: shown(sv(&n["kind"]), sv(&n["name"]), sv(&n["path"])),
                path: clean(sv(&n["path"])),
                kind: sv(&n["kind"]).to_owned(),
            });
        }
    }

    fn service_of(&mut self, id: &str) -> Option<String> {
        if !self.service.contains_key(id) {
            // `info` fills the service the first time a node is read from the snapshot.
            self.info.remove(id);
            self.info(id);
        }
        self.service.get(id).cloned().flatten()
    }

    fn name(&mut self, id: &str) -> String {
        self.info(id).name
    }

    fn within(&mut self, id: &str, scope: &str) -> bool {
        let (p, s) = (self.info(id).path, self.info(scope).path);
        p == s || p.starts_with(&format!("{s}/"))
    }

    /// The names in a question that are a node's name: a file's name or its name without the
    /// extension, a service's name or its name without "-service". Longer names first would need
    /// positions; a word is tried as a whole, so "createInvoice.ts" never also matches "createInvoice".
    // ponytail: AI-15 replaces the per-word search with one FTS5 exact-name lookup.
    fn mentions(&mut self, q: &str) -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        for w in q.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))) {
            let w = w.trim_matches(|c| matches!(c, '.' | '-')).to_lowercase();
            if w.chars().count() >= 3 && !words.contains(&w) {
                words.push(w);
            }
        }
        words.truncate(MAX_WORDS);
        let mut found = Vec::new();
        for w in words {
            let Ok(sq) = SearchQuery::from_params(Some(&w), None, None, None, Some(20)) else {
                continue;
            };
            let sq = SearchQuery {
                at: self.at.clone(),
                ..sq
            };
            let Ok(r) = self.a.snapshot().search(&sq) else {
                continue;
            };
            let best = r
                .results
                .iter()
                .filter_map(|n| {
                    let name = n.name.to_lowercase();
                    let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
                    // A service or module is also named by its folder: "billing-service",
                    // "invoices" for src/invoices, and a package's own name without its scope.
                    let folder = n.path.rsplit('/').next().unwrap_or_default().to_lowercase();
                    let bare = name.rsplit('/').next().unwrap_or_default();
                    let (rank, ok) = match format!("{:?}", n.kind).as_str() {
                        "File" => (0, name == w || stem == w),
                        "Module" => (1, name == w || folder == w),
                        "Service" => (
                            2,
                            [bare, folder.as_str()]
                                .iter()
                                .any(|a| *a == w || a.strip_suffix("-service") == Some(&w)),
                        ),
                        _ => (9, false),
                    };
                    ok.then_some((rank, n))
                })
                .min_by_key(|(rank, _)| *rank);
            if let Some((_, n)) = best {
                self.info.entry(n.id.0.clone()).or_insert_with(|| Info {
                    name: shown(&format!("{:?}", n.kind), &n.name, &n.path),
                    path: clean(&n.path),
                    kind: format!("{:?}", n.kind).to_lowercase(),
                });
                found.push(n.id.0.clone());
            }
        }
        dedupe(found)
    }

    /// Renders the lines: names resolved, handles attached.
    #[allow(clippy::too_many_arguments)] // one call per plan, each field is a part of the Answer
    fn finish(
        &mut self,
        q: &str,
        plan: Plan,
        title: String,
        lines: Vec<Vec<Part>>,
        nodes: Vec<String>,
        links: Vec<String>,
        steps: Vec<String>,
    ) -> Answer {
        let mut sentences = Vec::new();
        for (p, line) in lines.iter().enumerate() {
            let (mut text, mut cites) = (String::new(), Vec::new());
            for part in line {
                match part {
                    Part::Text(s) => text.push_str(s),
                    Part::Node(id) => {
                        let name = self.name(id);
                        text.push_str(&name);
                        if let Some(h) = self.a.adopt_node(id, &name) {
                            cites.push(h);
                        }
                    }
                    Part::Commit(sha) => {
                        text.push_str(&sha[..7.min(sha.len())]);
                        if let Some(h) = self.commit_handle(sha) {
                            cites.push(h);
                        }
                    }
                }
            }
            cites.dedup();
            sentences.push(Sentence {
                p: p as u32,
                text,
                cites: dedupe(cites),
                // The engine words only what the rows say, so what it says is supported.
                supported: true,
            });
        }
        Answer {
            q: q.to_owned(),
            title,
            lines,
            sentences,
            nodes,
            links,
            steps,
            plan,
        }
    }

    fn commit_handle(&mut self, sha: &str) -> Option<String> {
        let c = self.a.snapshot().commit_by_sha(sha).ok()?;
        let ms = parse_instant(&c.date).map_or(0, |s| s * 1000);
        let label = format!(
            "{} {}",
            &c.sha[..7.min(c.sha.len())],
            clean(&c.message).chars().take(80).collect::<String>()
        );
        self.a.adopt_commit(&c.sha, &label, ms)
    }

    fn none(&mut self, q: &str, title: &str, lines: Vec<Vec<Part>>) -> Answer {
        self.finish(q, Plan::None, title.into(), lines, vec![], vec![], vec![])
    }
}

/// Which plan a question gets, from its words (and the `/` tool, which replaces them).
fn plan_of(s: &str, ids: usize) -> Plan {
    let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
    let history = has(&[
        "chang",
        "happen",
        "done",
        "new",
        "since",
        "recent",
        "histor",
        "last week",
        "last month",
        "last year",
        "this week",
        "this month",
        "this year",
    ]) && !has(&["if i change", "break", "impact", "affect"]);
    if history {
        Plan::History
    } else if ids >= 2 {
        Plan::Path
    } else if ids == 1
        && has(&[
            "break",
            "impact",
            "affect",
            "if i change",
            "if i touch",
            "if i edit",
            "if i remove",
            "if i delete",
            "depend on",
            "depends on",
            "blast",
            "risk",
            "who uses",
            "used by",
        ])
    {
        Plan::Impact
    } else if ids == 1 {
        Plan::Describe
    } else {
        Plan::None
    }
}

/// What a plan will do, before it does it: the `plan` event.
pub fn plan_steps(p: Plan) -> Vec<String> {
    match p {
        Plan::History => {
            vec!["Read the links added and removed since the date asked about.".into()]
        }
        Plan::Path => vec!["Search the live links for the shortest chain between the two.".into()],
        Plan::Impact => {
            vec!["Follow \"used by\" links from the node until nothing new appears.".into()]
        }
        Plan::Describe => vec!["Read the node and the links that cross its boundary.".into()],
        Plan::None => vec!["Look for a name the map knows.".into()],
    }
}

/// Answers `q` from the graph. `on_plan` is called once the plan is chosen, before any tool runs.
pub fn ask(a: &mut AskTools<'_, '_>, q: &str, o: &Opts, on_plan: &mut dyn FnMut(Plan)) -> Answer {
    let at = at_of(o.t_ms);
    let mut e = Eng {
        a,
        at,
        info: HashMap::new(),
        service: HashMap::new(),
    };
    let tm = o.t_ms.unwrap_or(o.now_ms);
    let mut ids = if o.ids.is_empty() {
        e.mentions(q)
    } else {
        dedupe(o.ids.clone())
    };
    if o.tool.is_some_and(|t| t != ToolId::Path) {
        ids.truncate(1);
    }
    let s = o
        .tool
        .map_or_else(|| q.to_lowercase(), |t| t.words().to_owned());
    if o.tool == Some(ToolId::Path) && ids.len() < 2 {
        on_plan(Plan::None);
        return e.none(
            q,
            "Pick two nodes",
            vec![vec![t("/path needs a start and an end. Type @ to pick each one, for example: /path @checkout @stripeAdapter.ts")]],
        );
    }
    let plan = plan_of(&s, ids.len());
    on_plan(plan);
    match plan {
        Plan::History => e.history(q, tm, ids.first().cloned()),
        Plan::Path => e.path(q, tm, &ids[0], &ids[1]),
        Plan::Impact => e.impact(q, tm, &ids[0]),
        Plan::Describe => e.describe(q, tm, &ids[0]),
        Plan::None => {
            let mut lines = vec![vec![t(
                "I answer from the map, so I need something to look at. For example:",
            )]];
            lines.extend(SUGGESTIONS.iter().map(|x| vec![t(*x)]));
            e.none(q, "Try naming a service, module or file", lines)
        }
    }
}

impl Eng<'_, '_, '_> {
    fn date_ms(&mut self, date: &str) -> i64 {
        parse_instant(date).map_or(0, |s| s * 1000)
    }

    fn history(&mut self, q: &str, tm: i64, scope: Option<String>) -> Answer {
        let from = since(q, tm);
        let reference = scope.clone().unwrap_or_else(|| WORKSPACE.to_owned());
        let page = Page {
            offset: 0,
            limit: MAX_ROWS,
        };
        let rows = self
            .a
            .snapshot()
            .changes(&reference, &self.at, page)
            .map(|p| (p.rows, p.next_cursor.is_some()))
            .unwrap_or_default();
        let (rows, more) = rows;
        // Newest first; the page is the whole history of the scope unless `more`.
        let mut groups: Vec<(String, Vec<(Change, cartograph_api::types::Link)>)> = Vec::new();
        let mut authors = BTreeSet::new();
        let mut commits: HashMap<String, (i64, String)> = HashMap::new();
        for r in &rows {
            let d = self.date_ms(&r.commit.date);
            if d <= from || d > tm {
                continue;
            }
            authors.insert(r.commit.author.clone());
            commits.insert(r.commit.sha.clone(), (d, clean(&r.commit.message)));
            match groups.iter_mut().find(|g| g.0 == r.commit.sha) {
                Some(g) => g.1.push((r.change, r.link.clone())),
                None => groups.push((r.commit.sha.clone(), vec![(r.change, r.link.clone())])),
            }
        }
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let mut lines: Vec<Vec<Part>> = Vec::new();
        for (sha, changes) in &groups {
            let adds: Vec<_> = changes.iter().filter(|c| c.0 == Change::Added).collect();
            let rems: Vec<_> = changes.iter().filter(|c| c.0 == Change::Removed).collect();
            let mut parts = Vec::new();
            let mut used = BTreeSet::new();
            let sep = |parts: &mut Vec<Part>| {
                if !parts.is_empty() {
                    parts.push(t("; "));
                }
            };
            for (_, r) in &rems {
                let swap = adds
                    .iter()
                    .find(|(_, a)| a.from == r.from && !used.contains(&a.id.0));
                sep(&mut parts);
                if let Some((_, a)) = swap {
                    used.insert(a.id.0.clone());
                    parts.extend([
                        Part::Node(r.from.0.clone()),
                        t(format!(" stopped {} ", verb(&kind(r), true))),
                        Part::Node(r.to.0.clone()),
                        t(format!(" and now {} ", verb(&kind(a), false))),
                        Part::Node(a.to.0.clone()),
                    ]);
                } else {
                    parts.extend([
                        Part::Node(r.from.0.clone()),
                        t(format!(" no longer {} ", verb(&kind(r), false))),
                        Part::Node(r.to.0.clone()),
                    ]);
                }
            }
            for (_, a) in adds.iter().filter(|(_, a)| !used.contains(&a.id.0)) {
                sep(&mut parts);
                parts.extend([
                    Part::Node(a.from.0.clone()),
                    t(format!(" now {} ", verb(&kind(a), false))),
                    Part::Node(a.to.0.clone()),
                ]);
            }
            let mut line = vec![Part::Commit(sha.clone()), t(" ")];
            line.extend(parts);
            line.push(t("."));
            lines.push(line);
            added.extend(adds.into_iter().map(|c| c.1.clone()));
            removed.extend(rems.into_iter().map(|c| c.1.clone()));
        }
        let scope_name = scope.as_deref().map(|s| self.name(s));
        let title = format!(
            "What changed{} since {}",
            scope_name.map_or(String::new(), |n| format!(" around {n}")),
            fmt_dmy(from)
        );
        let touched = |ls: &[cartograph_api::types::Link]| -> Vec<String> {
            ls.iter()
                .flat_map(|l| [l.from.0.clone(), l.to.0.clone()])
                .collect()
        };
        let nodes = dedupe(touched(&added).into_iter().chain(touched(&removed)));
        let link_ids: Vec<String> = dedupe(added.iter().chain(&removed).map(|l| l.id.0.clone()));
        for l in added.iter().chain(&removed) {
            self.a.adopt_link(l);
        }
        let n = groups.len();
        let body = if n == 0 {
            let mut v = vec![t(format!(
                "No relationship changes{}",
                if scope.is_some() { " around " } else { "" }
            ))];
            if let Some(s) = &scope {
                v.push(Part::Node(s.clone()));
            }
            v.push(t(format!(
                " between {} and {}.",
                fmt_dmy(from),
                fmt_dmy(tm)
            )));
            vec![v]
        } else {
            let mut head = format!(
                "{} by {} changed {}: {} added, {} removed.",
                plural(n, "commit", "commits"),
                plural(authors.len(), "person", "people"),
                plural(added.len() + removed.len(), "link", "links"),
                added.len(),
                removed.len()
            );
            if let Some((then, now)) = (!more).then(|| self.cross(&rows, from, tm)).flatten() {
                head.push_str(&format!(" Cross-service links went from {then} to {now}."));
            }
            if more {
                head.push_str(
                    " The history is longer than one page; the oldest changes are left out.",
                );
            }
            std::iter::once(vec![t(head)]).chain(lines).collect()
        };
        let steps =
            vec![
            format!("Read git history from {} to {}.", fmt_dmy(from), fmt_dmy(tm)),
            format!(
                "Kept commits that added or removed a link{}.",
                self.scope_words(scope.as_deref())
            ),
            "Paired a removal and an addition from the same file in one commit as a replacement."
                .into(),
        ];
        self.finish(q, Plan::History, title, body, nodes, link_ids, steps)
    }

    fn scope_words(&mut self, scope: Option<&str>) -> String {
        scope.map_or(String::new(), |s| format!(" touching {}", self.name(s)))
    }

    /// Links joining two services, live at `from` and at `tm`, over every link the scope's history
    /// names. `None` when that is more nodes than a quick answer reads.
    // ponytail: counted from the links the history names, so a scope with more than 200 distinct
    // nodes says nothing about it rather than a wrong number.
    fn cross(
        &mut self,
        rows: &[cartograph_api::types::LinkChange],
        from: i64,
        tm: i64,
    ) -> Option<(usize, usize)> {
        let mut links: BTreeMap<&str, &cartograph_api::types::Link> = BTreeMap::new();
        for r in rows {
            links.insert(&r.link.id.0, &r.link);
        }
        let nodes: BTreeSet<&str> = links
            .values()
            .flat_map(|l| [l.from.0.as_str(), l.to.0.as_str()])
            .collect();
        if nodes.len() > 200 {
            return None;
        }
        let (mut then, mut now) = (0, 0);
        for l in links.values() {
            let (a, b) = (self.service_of(&l.from.0), self.service_of(&l.to.0));
            if a == b {
                continue;
            }
            let added = self.a.commit_ms(&l.added.sha);
            let removed = l.removed.as_ref().map(|r| self.a.commit_ms(&r.sha));
            let live = |x: i64| added <= x && removed.is_none_or(|r| r > x);
            then += usize::from(live(from));
            now += usize::from(live(tm));
        }
        Some((then, now))
    }

    fn path(&mut self, q: &str, tm: i64, a: &str, b: &str) -> Answer {
        let (na, nb) = (self.name(a), self.name(b));
        let out = self
            .a
            .call("path", json!({"from": a, "to": b, "max_hops": 12}));
        let data = out.output.structured.as_ref().map(|v| v["data"].clone());
        let Some(first) = data
            .as_ref()
            .and_then(|d| d["paths"].get(0))
            .filter(|p| p["hops"].as_array().is_some_and(|h| !h.is_empty()))
            .cloned()
        else {
            return self.finish(
                q,
                Plan::Path,
                format!("{na} → {nb}"),
                vec![vec![
                    t("No chain of links connects "),
                    Part::Node(a.into()),
                    t(" and "),
                    Part::Node(b.into()),
                    t(format!(" on {}.", fmt_dmy(tm))),
                ]],
                vec![a.into(), b.into()],
                vec![],
                vec![],
            );
        };
        if let Some(ns) = data.as_ref().and_then(|d| d["nodes"].as_array()) {
            for n in ns {
                self.seed(n);
            }
        }
        let hops = first["hops"].as_array().cloned().unwrap_or_default();
        let (h0f, h0t) = (
            sv(&hops[0]["from"]).to_owned(),
            sv(&hops[0]["to"]).to_owned(),
        );
        let start = if self.within(&h0f, a) { h0f } else { h0t };
        let mut chain = vec![Part::Node(start.clone())];
        let mut cur = start;
        for l in &hops {
            let kind = sv(&l["kind"]);
            let fwd = sv(&l["from"]) == cur;
            let nxt = sv(if fwd { &l["to"] } else { &l["from"] }).to_owned();
            chain.push(t(if fwd {
                format!(" {} ", verb(kind, false))
            } else {
                format!(" ← is used by ({kind}) ")
            }));
            chain.push(Part::Node(nxt.clone()));
            cur = nxt;
        }
        chain.push(t("."));
        let ends: Vec<String> = dedupe(
            hops.iter()
                .flat_map(|l| [sv(&l["from"]).to_owned(), sv(&l["to"]).to_owned()]),
        );
        let services: BTreeSet<Option<String>> = ends.iter().map(|n| self.service_of(n)).collect();
        let network = hops
            .iter()
            .filter(|l| matches!(sv(&l["kind"]), "http" | "event"))
            .count();
        let mut lines = vec![
            chain,
            vec![t(format!(
                "{} across {}{}.",
                plural(hops.len(), "hop", "hops"),
                plural(services.len(), "service", "services"),
                if network > 0 {
                    format!(
                        ", {network} of them over the network (HTTP or events), so a break there surfaces at runtime, not at build time"
                    )
                } else {
                    String::new()
                }
            ))],
        ];
        match sv(&first["direction"]) {
            "backward" => lines.push(vec![
                t("Direction: it is "),
                Part::Node(b.into()),
                t(" that depends on "),
                Part::Node(a.into()),
                t(", not the other way round."),
            ]),
            "mixed" => lines.push(vec![t(
                "They're related through shared dependencies rather than a direct chain of calls.",
            )]),
            _ => {}
        }
        let links = hops.iter().map(|l| sv(&l["id"]).to_owned()).collect();
        let title = format!("How {na} reaches {nb}");
        let steps = vec![format!(
            "Breadth-first search over live links on {}, following \"depends on\" first, then \"used by\", then either.",
            fmt_dmy(tm)
        )];
        self.finish(q, Plan::Path, title, lines, ends, links, steps)
    }

    fn impact(&mut self, q: &str, tm: i64, id: &str) -> Answer {
        let name = self.name(id);
        let kind = self.info(id).kind;
        let out = self.a.call("impact", json!({"paths": [id]}));
        let data = out
            .output
            .structured
            .as_ref()
            .map_or(Value::Null, |v| v["data"].clone());
        let affected = data["affected"].as_array().cloned().unwrap_or_default();
        let total = data["total"].as_u64().unwrap_or(0) as usize;
        let title = format!("If you change {name}");
        if total == 0 {
            return self.finish(
                q,
                Plan::Impact,
                title,
                vec![vec![
                    t("Nothing depends on "),
                    Part::Node(id.into()),
                    t(format!(" on {}. It can change in isolation.", fmt_dmy(tm))),
                ]],
                vec![id.into()],
                vec![],
                vec![],
            );
        }
        // By how many hops the change travels: the route's length, nodes in it less one.
        let mut levels: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for r in &affected {
            self.seed(&r["node"]);
            let hops = r["via"].as_array().map_or(0, Vec::len).saturating_sub(1);
            levels
                .entry(if hops == 0 { usize::MAX } else { hops })
                .or_default()
                .push(sv(&r["node"]["id"]).to_owned());
        }
        // The links the shown routes end in: each node's link to the one before it.
        let links = self.route_links(id, &affected);
        let services = data["services"].as_array().map_or(0, Vec::len);
        let mut lines = vec![vec![t(format!(
            "{} in {} depend on it, directly or indirectly.",
            plural(total, "file", "files"),
            plural(services, "service", "services")
        ))]];
        for (i, (hops, ids)) in levels.iter().enumerate() {
            let mut line = vec![t(if *hops == 1 {
                "Directly: ".to_owned()
            } else if *hops == usize::MAX {
                format!("{} hops away: ", i + 2)
            } else {
                format!("{hops} hops away: ")
            })];
            line.extend(list(ids, 6));
            lines.push(line);
        }
        if total > affected.len() {
            lines.push(vec![t(format!(
                "And {} more are not listed here.",
                total - affected.len()
            ))]);
        }
        let network: Vec<&cartograph_api::types::Link> = links
            .iter()
            .filter(|l| matches!(kind_of(l), "http" | "event"))
            .collect();
        if !network.is_empty() {
            let srcs = dedupe(network.iter().map(|l| l.from.0.clone()));
            let mut line = vec![t(format!(
                "{} of these links cross the network (",
                network.len()
            ))];
            line.extend(list(&srcs, 3));
            line.push(t(
                "), so compile-time checks won't catch a break there. Test those callers.",
            ));
            lines.push(line);
        }
        for l in &links {
            self.a.adopt_link(l);
        }
        let all: Vec<String> = affected
            .iter()
            .map(|r| sv(&r["node"]["id"]).to_owned())
            .collect();
        let hops = levels.keys().filter(|h| **h != usize::MAX).count();
        let steps = vec![
            format!(
                "Started at {name}{}.",
                if kind == "file" {
                    ""
                } else {
                    " and every file inside it"
                }
            ),
            format!(
                "Followed \"used by\" links backwards, one hop at a time, until nothing new appeared ({}).",
                plural(hops, "hop", "hops")
            ),
        ];
        self.finish(
            q,
            Plan::Impact,
            title,
            lines,
            std::iter::once(id.to_owned()).chain(all).collect(),
            links.iter().map(|l| l.id.0.clone()).collect(),
            steps,
        )
    }

    /// For each affected row, the link by which the change reached it: from the row's node to the
    /// one before it on its route. A route through a node not on this page is left out.
    fn route_links(&mut self, root: &str, affected: &[Value]) -> Vec<cartograph_api::types::Link> {
        let mut id_of: HashMap<String, String> = HashMap::new();
        id_of.insert(self.info(root).path, root.to_owned());
        for r in affected {
            id_of.insert(
                clean(sv(&r["node"]["path"])),
                sv(&r["node"]["id"]).to_owned(),
            );
        }
        let q = NeighborQuery {
            inbound: false,
            outbound: true,
            depth: 1,
            kinds: None,
            cross_service: false,
            min_score: 0.0,
            env: None,
        };
        let page = Page {
            offset: 0,
            limit: MAX_ROWS,
        };
        let mut out: BTreeMap<String, cartograph_api::types::Link> = BTreeMap::new();
        for r in affected {
            let via = r["via"].as_array().cloned().unwrap_or_default();
            if via.len() < 2 || self.a.cancelled() {
                continue;
            }
            let Some(prev) = id_of.get(&clean(sv(&via[via.len() - 2]))) else {
                continue;
            };
            let me = sv(&r["node"]["id"]);
            let Ok(p) = self.a.snapshot().neighborhood(me, &q, &self.at, page) else {
                continue;
            };
            if let Some(n) = p.rows.into_iter().find(|n| &n.node.0 == prev) {
                out.entry(n.link.id.0.clone()).or_insert(n.link);
            }
        }
        out.into_values().collect()
    }

    fn describe(&mut self, q: &str, tm: i64, id: &str) -> Answer {
        let d = self.a.call("describe", json!({"node": id}));
        let node = d
            .output
            .structured
            .as_ref()
            .map_or(Value::Null, |v| v["data"]["detail"]["node"].clone());
        self.seed(&node);
        let me = self.info(id);
        let rel = |e: &mut Self, dir: &str| -> Vec<(String, String)> {
            let o = e.a.call(
                "neighbors",
                json!({"node": id, "direction": dir, "limit": 200}),
            );
            let rows = o.output.structured.map_or(vec![], |v| {
                v["data"]["rows"].as_array().cloned().unwrap_or_default()
            });
            rows.iter()
                .map(|r| {
                    e.seed(&r["node"]);
                    (
                        sv(&r["node"]["id"]).to_owned(),
                        sv(&r["link"]["id"]).to_owned(),
                    )
                })
                .collect()
        };
        let out = rel(self, "callees");
        let inn = rel(self, "dependents");
        let order: Vec<String> = if me.kind == "file" {
            vec![]
        } else {
            self.a
                .snapshot()
                .reading_order(
                    id,
                    &self.at,
                    Page {
                        offset: 0,
                        limit: MAX_ROWS,
                    },
                )
                .map(|p| p.rows.into_iter().map(|n| n.0).collect())
                .unwrap_or_default()
        };
        let last = self
            .a
            .snapshot()
            .changes(
                id,
                &self.at,
                Page {
                    offset: 0,
                    limit: 1,
                },
            )
            .ok()
            .and_then(|p| p.rows.into_iter().next())
            .map(|r| (r.commit.sha, clean(&r.commit.message)));
        let outs = dedupe(out.iter().map(|o| o.0.clone()));
        let ins = dedupe(inn.iter().map(|o| o.0.clone()));
        let mut lines = vec![
            vec![
                Part::Node(id.into()),
                t(format!(
                    ": {}",
                    node["summary"]
                        .as_str()
                        .map_or_else(|| "no summary is indexed.".to_owned(), clean)
                )),
            ],
            if outs.is_empty() {
                vec![t("It relies on nothing outside itself.")]
            } else {
                [vec![t("It relies on ")], list(&outs, 6)].concat()
            },
            if ins.is_empty() {
                vec![t("Nothing outside it uses it yet.")]
            } else {
                [vec![t("It's used by ")], list(&ins, 6)].concat()
            },
        ];
        if order.len() > 1 {
            lines.push(
                [
                    vec![t("Read it in this order (callers first): ")],
                    list(&order, 8),
                ]
                .concat(),
            );
        }
        if let Some((sha, msg)) = &last {
            lines.push(vec![
                t("Its links last changed in "),
                Part::Commit(sha.clone()),
                t(format!(" ({msg}).")),
            ]);
        }
        let steps = [
            "Read the node's summary.".to_owned(),
            format!("Collected links crossing its boundary on {}.", fmt_dmy(tm)),
        ]
        .into_iter()
        .chain(
            (order.len() > 1)
                .then(|| "Ordered its files so each one is read before the files it calls.".into()),
        )
        .collect();
        let links = dedupe(out.iter().chain(&inn).map(|o| o.1.clone()));
        let nodes = dedupe(std::iter::once(id.to_owned()).chain(outs).chain(ins));
        let title = format!("What {} does", me.name);
        self.finish(q, Plan::Describe, title, lines, nodes, links, steps)
    }
}

fn kind(l: &cartograph_api::types::Link) -> String {
    kind_of(l).to_owned()
}

fn kind_of(l: &cartograph_api::types::Link) -> &'static str {
    use cartograph_api::types::LinkKind as K;
    match l.kind {
        K::Imports => "imports",
        K::Calls => "calls",
        K::Http => "http",
        K::Event => "event",
        K::Db => "db",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_794_052_800_000; // 2026-11-07 12:00 UTC

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 11, 7) * DAY + 12 * 3_600_000, T);
        assert_eq!(fmt_dmy(T), "7 Nov 2026");
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
    }

    #[test]
    fn since_reads_relative_and_named_dates_against_a_pinned_clock() {
        assert_eq!(since("what changed in the last 2 weeks", T), T - 14 * DAY);
        assert_eq!(since("past month", T), T - 30 * DAY);
        assert_eq!(since("anything in the last year?", T), T - 365 * DAY);
        assert_eq!(since("what happened this week", T), T - 7 * DAY);
        // A month with no year is the latest one not after the clock.
        let jun = days_from_civil(2026, 6, 1) * DAY + 12 * 3_600_000;
        assert_eq!(since("what changed in billing since June?", T), jun);
        let dec = days_from_civil(2025, 12, 1) * DAY + 12 * 3_600_000;
        assert_eq!(since("changes since December", T), dec);
        assert_eq!(
            since("changes from sep 2024", T),
            days_from_civil(2024, 9, 1) * DAY + 12 * 3_600_000
        );
        assert_eq!(fmt_dmy(since("since June", T)), "1 Jun 2026");
        assert_eq!(since("what changed", T), T - 90 * DAY);
    }

    #[test]
    fn a_slash_command_is_only_a_command_at_the_start() {
        assert_eq!(
            parse_command("/impact  schema.ts"),
            (Some(ToolId::Impact), "schema.ts")
        );
        assert_eq!(parse_command("/changes"), (Some(ToolId::Changes), ""));
        assert_eq!(parse_command("/nope x"), (None, "/nope x"));
        assert_eq!(parse_command("what /impact"), (None, "what /impact"));
    }

    #[test]
    fn plans_follow_the_words_and_the_names() {
        assert_eq!(
            plan_of("what breaks if i change schema.ts?", 1),
            Plan::Impact
        );
        assert_eq!(
            plan_of("how does checkout reach stripeadapter?", 2),
            Plan::Path
        );
        assert_eq!(
            plan_of("what changed in billing since june?", 1),
            Plan::History
        );
        assert_eq!(plan_of("what does auth-service do?", 1), Plan::Describe);
        assert_eq!(plan_of("what is the weather", 0), Plan::None);
        assert_eq!(plan_of("impact", 1), Plan::Impact);
        assert_eq!(plan_of("changes since", 0), Plan::History);
    }
}
