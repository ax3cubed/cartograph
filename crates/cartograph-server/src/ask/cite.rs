//! AI-12: the citation checker, decision G5, the only one. Answer text and the turn's handle table
//! go in; each sentence comes out marked checked or unsupported. It is deterministic and has no
//! model in it, so text a repo wrote cannot talk it round.
//!
//! A citation stands when three rules hold, and the sentence when a fourth does:
//!
//! 1. the handle is in this turn's table (`[e9]` of an earlier turn is not);
//! 2. the object still exists in the current index (one batched lookup per sentence batch, and
//!    every handle is looked up again when the index generation moved mid-turn);
//! 3. its interval covers the date asked about;
//! 4. every identifier the sentence names belongs to a cited handle, and a sentence that names two
//!    or more nodes cites a link, path or commit as well. A code-shaped token (a path, `camelCase`,
//!    `snake_case`, 7 to 40 hex characters) that no row of the turn has makes the sentence
//!    unsupported. Rule 4 has no published algorithm: this one is the proposal in AI-12, and its
//!    false-unsupported rate is measured in AI-22.
//!
//! Failed citations are removed; a sentence with none left is unsupported, and the caller removes
//! it from the answer and counts it.

use std::collections::{HashMap, HashSet};

use aho_corasick::{AhoCorasick, MatchKind};
use cartograph_api::types::{DroppedCitation, RemovedSentence};
use cartograph_query::{At, Snapshot};
use serde::Serialize;

use super::tools::{Handle, HandleKind};

/// Above this share of unsupported sentences the caller makes one repair call, then falls back to
/// the engine answer.
pub const REPAIR_ABOVE: f64 = 0.30;

/// What rule 2 asks of the index.
pub trait Index {
    /// Moves when a writer batch commits.
    fn generation(&self) -> u64;
    /// The handles of `rows` whose objects are gone: one batched lookup.
    fn missing(&self, rows: &[&Handle]) -> HashSet<String>;
}

/// The index as a snapshot reads it. Hand the checker a snapshot taken after the turn's reads, so
/// rule 2 sees changes the turn's pinned one cannot.
pub struct SnapIndex<'a, 's>(pub &'a Snapshot<'s>);

impl Index for SnapIndex<'_, '_> {
    fn generation(&self) -> u64 {
        self.0.generation
    }

    fn missing(&self, rows: &[&Handle]) -> HashSet<String> {
        let now = At::Now;
        rows.iter()
            .filter(|h| match h.kind {
                HandleKind::Node => self.0.node(&h.id, &now).is_err(),
                HandleKind::Link => self.0.link_detail(&h.id, &now).is_err(),
                HandleKind::Commit => self.0.commit_by_sha(&h.id).is_err(),
                HandleKind::Operation => false,
            })
            .map(|h| h.handle.clone())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedCitation {
    pub handle: String,
    pub ok: bool,
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedSentence {
    /// Paragraph index.
    pub p: u32,
    /// The text with its citation markers taken out.
    pub text: String,
    pub cites: Vec<CheckedCitation>,
    pub supported: bool,
    /// Why an unsupported sentence is, for the repair call and the log.
    pub why: Option<String>,
}

impl CheckedSentence {
    /// The handles that stood.
    pub fn kept(&self) -> Vec<String> {
        self.cites
            .iter()
            .filter(|c| c.ok)
            .map(|c| c.handle.clone())
            .collect()
    }

    /// The sentence as the answer reports it once removed: its text, the rule it failed, and each
    /// citation with why it was dropped. A citation that failed rules 1 to 3 carries its own
    /// reason; one that stood falls with the sentence (rule 4).
    pub fn removed(&self) -> RemovedSentence {
        let why = self.why.clone().unwrap_or_else(|| "no support".to_owned());
        RemovedSentence {
            text: self.text.clone(),
            cites: self
                .cites
                .iter()
                .map(|c| DroppedCitation {
                    handle: c.handle.clone(),
                    why: match &c.why {
                        Some(w) => format!("that citation is {w}"),
                        None => format!("the sentence {why}"),
                    },
                })
                .collect(),
            why,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub sentences: u32,
    pub unsupported: u32,
    pub cited: u32,
    pub kept: u32,
    pub dropped: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checked {
    pub sentences: Vec<CheckedSentence>,
    pub stats: Stats,
}

impl Checked {
    /// More than 30% unsupported: the answer is repaired once, then replaced by the engine's.
    pub fn needs_repair(&self) -> bool {
        self.stats.sentences > 0
            && f64::from(self.stats.unsupported) / f64::from(self.stats.sentences) > REPAIR_ABOVE
    }
}

pub struct Checker<'a> {
    rows: &'a [Handle],
    by: HashMap<&'a str, usize>,
    /// Node rows by node id.
    nodes: HashMap<&'a str, usize>,
    /// The date asked about, in ms.
    at: i64,
    index: &'a dyn Index,
    generation: u64,
    /// Rule 2 answers already known: the handle's object is gone (`true`) or there.
    gone: HashMap<String, bool>,
    matcher: Option<AhoCorasick>,
    /// Pattern index to its lowercase alias and the rows that carry it.
    owners: Vec<Vec<usize>>,
    commits: Vec<usize>,
    /// Whether two named nodes need a cited link, path or commit.
    relations: bool,
}

impl<'a> Checker<'a> {
    pub fn new(table: &'a [Handle], at_ms: i64, index: &'a dyn Index) -> Self {
        let mut aliases: HashMap<String, Vec<usize>> = HashMap::new();
        let mut commits = Vec::new();
        let mut alias = |key: &str, i: usize| {
            if key.chars().count() >= 3 {
                let e = aliases.entry(key.to_ascii_lowercase()).or_default();
                if !e.contains(&i) {
                    e.push(i);
                }
            }
        };
        for (i, h) in table.iter().enumerate() {
            match h.kind {
                HandleKind::Node => {
                    let label = h.label.trim();
                    alias(label, i);
                    let base = label.rsplit('/').next().unwrap_or(label);
                    alias(base, i);
                    if let Some((stem, _)) = base.rsplit_once('.') {
                        alias(stem, i);
                    }
                }
                HandleKind::Commit => {
                    commits.push(i);
                    alias(&h.id, i);
                    alias(&h.id.chars().take(7).collect::<String>(), i);
                }
                HandleKind::Link | HandleKind::Operation => {}
            }
        }
        let mut pairs: Vec<(String, Vec<usize>)> = aliases.into_iter().collect();
        pairs.sort();
        let matcher = (!pairs.is_empty())
            .then(|| {
                AhoCorasick::builder()
                    .ascii_case_insensitive(true)
                    .match_kind(MatchKind::Standard)
                    .build(pairs.iter().map(|(a, _)| a))
                    .ok()
            })
            .flatten();
        Self {
            rows: table,
            by: table
                .iter()
                .enumerate()
                .map(|(i, h)| (h.handle.as_str(), i))
                .collect(),
            nodes: table
                .iter()
                .enumerate()
                .filter(|(_, h)| h.kind == HandleKind::Node)
                .map(|(i, h)| (h.id.as_str(), i))
                .collect(),
            at: at_ms,
            index,
            generation: index.generation(),
            gone: HashMap::new(),
            matcher,
            owners: pairs.into_iter().map(|(_, o)| o).collect(),
            commits,
            relations: true,
        }
    }

    /// For the engine's own lines. A list of names ("Directly: a.ts, b.ts") claims no relation
    /// between them, and a quoted commit message names plain words that are also node names, so
    /// the two-node rule goes and a plain-word name needs no citation. Rules 1 to 3 and every
    /// code-shaped identifier stay checked. Model text keeps all of rule 4.
    pub fn engine_wording(mut self) -> Self {
        self.relations = false;
        self
    }

    /// Looks up, in one batch, every handle of `want` that rule 2 hasn't answered yet. When the
    /// index moved since the last look, every handle is looked up again.
    fn validate(&mut self, want: &[&str]) {
        let now = self.index.generation();
        if now != self.generation {
            self.generation = now;
            self.gone.clear();
        }
        let mut todo: Vec<&Handle> = Vec::new();
        for w in want {
            if let Some(&i) = self.by.get(w)
                && !self.gone.contains_key(*w)
                && !todo.iter().any(|h| h.handle == *w)
            {
                todo.push(&self.rows[i]);
            }
        }
        if todo.is_empty() {
            return;
        }
        let missing = self.index.missing(&todo);
        for h in todo {
            self.gone
                .insert(h.handle.clone(), missing.contains(&h.handle));
        }
    }

    /// Checks answer text: split into paragraphs and sentences, a citation after a full stop
    /// joining the sentence before it.
    pub fn check_text(&mut self, text: &str) -> Checked {
        let mut parts: Vec<(u32, String, Vec<String>)> = Vec::new();
        for (p, para) in text
            .split('\n')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            for raw in split_sentences(&move_cites(para)) {
                let (clean, cites) = take_cites(&raw);
                if !clean.is_empty() {
                    parts.push((p as u32, clean, cites));
                }
            }
        }
        // One lookup for every handle the text cites.
        let all: Vec<&str> = parts
            .iter()
            .flat_map(|(_, _, c)| c.iter().map(String::as_str))
            .collect();
        self.validate(&all);
        let sentences = parts
            .into_iter()
            .map(|(p, t, c)| self.sentence(p, t, &c))
            .collect();
        self.finish(sentences)
    }

    /// Checks one sentence whose citations are already apart from its text, as the engine's are.
    pub fn check_one(&mut self, p: u32, text: &str, cites: &[String]) -> CheckedSentence {
        let want: Vec<&str> = cites.iter().map(String::as_str).collect();
        self.validate(&want);
        self.sentence(p, text.trim().to_owned(), cites)
    }

    /// Stats over sentences checked one at a time.
    pub fn finish(&self, sentences: Vec<CheckedSentence>) -> Checked {
        let (mut ok, mut bad) = (HashSet::new(), HashSet::new());
        for c in sentences.iter().flat_map(|s| &s.cites) {
            if c.ok { &mut ok } else { &mut bad }.insert(c.handle.clone());
        }
        let stats = Stats {
            sentences: sentences.len() as u32,
            unsupported: sentences.iter().filter(|s| !s.supported).count() as u32,
            cited: (ok.len() + bad.len()) as u32,
            kept: ok.len() as u32,
            dropped: bad.len() as u32,
        };
        Checked { sentences, stats }
    }

    /// Rules 1 to 3 for one handle.
    fn cite(&self, handle: &str) -> CheckedCitation {
        let why = match self.by.get(handle) {
            None => Some("not in this turn's results"),
            Some(&i) => {
                let h = &self.rows[i];
                if self.gone.get(handle).copied().unwrap_or(false) {
                    Some("no longer in the index")
                } else if h.from > self.at || h.to.is_some_and(|to| to <= self.at) {
                    Some("not true on the date asked about")
                } else {
                    None
                }
            }
        };
        CheckedCitation {
            handle: handle.to_owned(),
            ok: why.is_none(),
            why: why.map(str::to_owned),
        }
    }

    fn sentence(&self, p: u32, text: String, cited: &[String]) -> CheckedSentence {
        let mut seen = HashSet::new();
        let cites: Vec<CheckedCitation> = cited
            .iter()
            .filter(|h| seen.insert(h.as_str()))
            .map(|h| self.cite(h))
            .collect();
        let good: Vec<usize> = cites
            .iter()
            .filter(|c| c.ok)
            .filter_map(|c| self.by.get(c.handle.as_str()).copied())
            .collect();
        let why = if good.is_empty() {
            Some("no citation stands".to_owned())
        } else {
            self.rule4(&text, &good)
        };
        CheckedSentence {
            p,
            text,
            supported: why.is_none(),
            why,
            cites,
        }
    }

    /// Whether node row `i` is `of` or lies inside it: a link between descendants counts for their
    /// ancestors. Paths are the labels that have a `/`.
    fn inside(&self, i: usize, of: usize) -> bool {
        let (a, b) = (&self.rows[i], &self.rows[of]);
        a.id == b.id
            || (b.label.contains('/')
                && a.label
                    .starts_with(&format!("{}/", b.label.trim_end_matches('/'))))
    }

    /// Rule 4: the identifiers the sentence names, against the handles that stood.
    fn rule4(&self, text: &str, good: &[usize]) -> Option<String> {
        // What the cited handles speak for: node rows (a link's ends, a node itself) and commits.
        let mut spoken: Vec<usize> = Vec::new();
        let mut commits: HashSet<&str> = HashSet::new();
        for &i in good {
            let h = &self.rows[i];
            match h.kind {
                HandleKind::Node => spoken.push(i),
                HandleKind::Commit => {
                    commits.insert(h.id.as_str());
                }
                HandleKind::Link => {
                    for end in h.ends.iter().flatten() {
                        spoken.extend(self.nodes.get(end.as_str()));
                    }
                }
                HandleKind::Operation => {}
            }
        }
        let stands = |i: usize| match self.rows[i].kind {
            HandleKind::Node => spoken.iter().any(|&s| self.inside(s, i)),
            HandleKind::Commit => commits.contains(self.rows[i].id.as_str()),
            _ => false,
        };
        // A link whose end isn't a row of the table still speaks for that end's id.
        let end_ids: HashSet<&str> = good
            .iter()
            .filter(|&&i| self.rows[i].kind == HandleKind::Link)
            .flat_map(|&i| self.rows[i].ends.iter().flatten().map(String::as_str))
            .collect();
        let stands = |i: usize| stands(i) || end_ids.contains(self.rows[i].id.as_str());

        let named = self.matches(text);
        let mut nodes: Vec<usize> = Vec::new();
        for (owners, (s, e)) in &named {
            let Some(&hit) = owners.iter().find(|&&o| stands(o)) else {
                if !self.relations && shape(&text[*s..*e]).is_none() {
                    continue;
                }
                return Some(format!(
                    "names {}, which no cited handle stands for",
                    &text[*s..*e]
                ));
            };
            if self.rows[hit].kind == HandleKind::Node
                && !nodes.iter().any(|&n| self.rows[n].id == self.rows[hit].id)
            {
                nodes.push(hit);
            }
        }
        for tok in code_tokens(text) {
            if named
                .iter()
                .any(|(_, (s, e))| *s <= tok.span.0 && tok.span.1 <= *e)
            {
                continue;
            }
            if tok.hex {
                let t = tok.text.to_ascii_lowercase();
                let hit = self
                    .commits
                    .iter()
                    .find(|&&i| self.rows[i].id.to_ascii_lowercase().starts_with(&t));
                match hit {
                    Some(&i) if stands(i) => continue,
                    Some(_) => {
                        return Some(format!(
                            "names commit {}, which no cited handle stands for",
                            tok.text
                        ));
                    }
                    None => {}
                }
            }
            return Some(format!(
                "names {}, which is not in this turn's results",
                tok.text
            ));
        }
        if self.relations && nodes.len() >= 2 && !self.relates(&nodes, good) {
            return Some(format!(
                "names {} and {}, and no cited link, path or commit joins them",
                self.rows[nodes[0]].label, self.rows[nodes[1]].label
            ));
        }
        None
    }

    /// A cited link whose two ends are two of the named nodes (or inside them), or a cited commit.
    fn relates(&self, nodes: &[usize], good: &[usize]) -> bool {
        let covers = |end: &str, n: usize| match self.nodes.get(end) {
            Some(&e) => self.inside(e, n),
            None => self.rows[n].id == end,
        };
        good.iter().any(|&i| {
            let h = &self.rows[i];
            match h.kind {
                // A commit touches several nodes; the table can't say which, so one counts.
                HandleKind::Commit | HandleKind::Operation => true,
                HandleKind::Link => h.ends.as_ref().is_some_and(|[a, b]| {
                    nodes.iter().any(|&x| {
                        nodes.iter().any(|&y| {
                            self.rows[x].id != self.rows[y].id && covers(a, x) && covers(b, y)
                        })
                    })
                }),
                HandleKind::Node => false,
            }
        })
    }

    /// The labels and aliases of this turn's rows found in `text` on word boundaries: the longest
    /// at each place, no overlaps. Each is the rows that carry it and its byte span.
    fn matches(&self, text: &str) -> Vec<(&[usize], (usize, usize))> {
        let Some(ac) = &self.matcher else {
            return Vec::new();
        };
        let mut found: Vec<(usize, usize, usize)> = ac
            .find_overlapping_iter(text)
            .map(|m| (m.start(), m.end(), m.pattern().as_usize()))
            .filter(|&(s, e, _)| boundary(text, s, e))
            .collect();
        found.sort_by_key(|&(s, e, _)| (s, std::cmp::Reverse(e)));
        let mut out = Vec::new();
        let mut end = 0;
        for (s, e, p) in found {
            if s >= end {
                end = e;
                out.push((self.owners[p].as_slice(), (s, e)));
            }
        }
        out
    }
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// An alias stands alone: no word, `.` or `/` before it, no word after it, and no `.` or `/` that
/// goes on into more name.
fn boundary(text: &str, s: usize, e: usize) -> bool {
    let before = text[..s].chars().next_back();
    if before.is_some_and(|c| word(c) || c == '.' || c == '/') {
        return false;
    }
    let mut after = text[e..].chars();
    match after.next() {
        None => true,
        Some(c) if word(c) => false,
        Some('.' | '/') => !after.next().is_some_and(word),
        Some(_) => true,
    }
}

// ---------------------------------------------------------------- sentences

/// `[e12]` at the start of `s`: the handle and how many bytes the marker takes.
fn cite_at(s: &str) -> Option<(&str, usize)> {
    let rest = s.strip_prefix("[e")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && rest[digits..].starts_with(']')).then(|| (&s[1..2 + digits], digits + 3))
}

fn stop(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

/// A citation after the full stop belongs to the sentence before it: `A calls B. [e1]` becomes
/// `A calls B [e1]. `.
fn move_cites(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    let mut i = 0;
    while let Some(c) = p[i..].chars().next() {
        i += c.len_utf8();
        if !stop(c) {
            out.push(c);
            continue;
        }
        let (mut j, mut marks) = (i, Vec::new());
        loop {
            let t = p[j..].trim_start();
            let k = p.len() - t.len();
            match cite_at(t) {
                Some((_, n)) => {
                    marks.push(&t[..n]);
                    j = k + n;
                }
                None => break,
            }
        }
        if marks.is_empty() {
            out.push(c);
        } else {
            out.push_str(&marks.join(" "));
            out.push(c);
            out.push(' ');
            i = j;
        }
    }
    out
}

/// Splits after `.`, `!` or `?` that is followed by white space.
fn split_sentences(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = p.chars().peekable();
    while let Some(c) = it.next() {
        cur.push(c);
        if stop(c) && it.peek().is_some_and(|n| n.is_whitespace()) {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// The sentence without its `[eN]` markers, and the handles those named, once each.
fn take_cites(raw: &str) -> (String, Vec<String>) {
    let mut text = String::with_capacity(raw.len());
    let mut cites: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(c) = raw[i..].chars().next() {
        if let Some((h, n)) = cite_at(&raw[i..]) {
            if !cites.iter().any(|x| x == h) {
                cites.push(h.to_owned());
            }
            i += n;
            continue;
        }
        text.push(c);
        i += c.len_utf8();
    }
    // Space before punctuation goes, runs of white space become one space.
    let mut out = String::with_capacity(text.len());
    let mut pending = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending = true;
            continue;
        }
        if pending && !out.is_empty() && !matches!(c, '.' | ',' | ';' | ':' | '!' | '?') {
            out.push(' ');
        }
        pending = false;
        out.push(c);
    }
    (out, cites)
}

// ---------------------------------------------------------------- code-shaped tokens

struct Token {
    text: String,
    span: (usize, usize),
    hex: bool,
}

fn code_tokens(text: &str) -> Vec<Token> {
    let edge = |c: char| matches!(c, '.' | '/' | '-');
    let mut out = Vec::new();
    let mut flush = |s: usize, e: usize| {
        let raw = &text[s..e];
        let t = raw.trim_matches(edge);
        let lead = raw.len() - raw.trim_start_matches(edge).len();
        if let Some(hex) = shape(t) {
            out.push(Token {
                text: t.to_owned(),
                span: (s + lead, s + lead + t.len()),
                hex,
            });
        }
    };
    let mut start = None;
    for (i, c) in text.char_indices() {
        let part = c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
        match (part, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                flush(s, i);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        flush(s, text.len());
    }
    out
}

/// `Some(is_hex)` when `t` looks like code.
fn shape(t: &str) -> Option<bool> {
    let n = t.chars().count();
    if (7..=40).contains(&n)
        && t.bytes().all(|b| b.is_ascii_hexdigit())
        && t.bytes().any(|b| b.is_ascii_digit())
    {
        return Some(true);
    }
    let cs: Vec<char> = t.chars().collect();
    let alnum = |c: char| c.is_alphanumeric();
    let between = |m: char| {
        cs.windows(3)
            .any(|w| alnum(w[0]) && w[1] == m && alnum(w[2]))
    };
    // A path: a `/` with a name on each side.
    if between('/') {
        return Some(false);
    }
    // A file name: `stem.ext`.
    if let Some((stem, ext)) = t.rsplit_once('.')
        && stem.chars().count() >= 2
        && stem
            .chars()
            .all(|c| alnum(c) || matches!(c, '_' | '-' | '.'))
        && (1..=5).contains(&ext.len())
        && ext.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Some(false);
    }
    // snake_case: an underscore with a name on each side.
    if between('_') {
        return Some(false);
    }
    // camelCase: a lower case start and a capital after a lower case letter or digit.
    if cs.first().is_some_and(|c| c.is_lowercase())
        && cs.iter().all(|c| alnum(*c))
        && cs
            .windows(2)
            .any(|w| (w[0].is_lowercase() || w[0].is_ascii_digit()) && w[1].is_uppercase())
    {
        return Some(false);
    }
    None
}

#[cfg(test)]
mod tests;
