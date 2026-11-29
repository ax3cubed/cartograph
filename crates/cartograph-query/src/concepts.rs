//! Concepts (XS-28, board A3): named ideas such as "Invoice" and what carries each in every layer.
//!
//! Candidate names come from five places: the schemas of specs (contract), the tables (data), the
//! topics and queues (event), exported classes and types (code) and document names (docs). Each
//! name is normalised (words split at case and separators, `DTO`, `Model`, `Entity`, `Repo` and
//! the like stripped, the last word made singular, 100 characters at most) and the names that
//! agree are one concept when they sit in two or more layers. Grouping by the normalised name is
//! a hash join, so tens of thousands of names cost one pass. No embeddings.
//!
//! A member's level is `exact` when its name, as written, is the concept's, `likely` when a rule
//! (plural, suffix, topic stem, field overlap) made the match, and `overridden` when the
//! `concepts:` section of the overrides file says so. Two schemas whose field names overlap at
//! 0.7 (Jaccard) or more are one concept; between 0.5 and 0.7 with a field of the same name but
//! another type they are a proposal that needs a decision (id `a~b`). The domain is the service
//! most members are in: the index has no other grouping yet.
//!
//! Nothing is stored: concepts are grouped from the facts on request, and the decisions are read
//! from the index's copy of the file (`concept_decision`). The result is a function of the set of
//! candidates, never of the order they arrive in. Names are repo text: untrusted.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cartograph_api::types::{
    Concept, ConceptDecisionKind, ConceptLayer, ConceptLevel, ConceptMember, ConceptStatus,
};
use cartograph_core::NodeId;
use cartograph_facts::symbols::{DefKind, FileSymbols};
use cartograph_store::rusqlite::params;

use crate::resolve::node_id;
use crate::{At, Page, Paged, QueryError, Snapshot};

/// The longest name kept, in characters.
const MAX_NAME: usize = 100;
/// Field overlap at which two schemas are one concept.
const SAME: f64 = 0.7;
/// Field overlap from which two schemas that conflict are put to a person.
const NEAR: f64 = 0.5;
/// A field in more schemas than this tells nothing about which are alike.
const COMMON_FIELD: usize = 64;
/// Words that say what a thing is, not what it is about.
const SUFFIXES: &[&str] = &[
    "dto",
    "model",
    "entity",
    "repo",
    "repository",
    "record",
    "schema",
];
/// Document names that are about no concept.
const PLAIN_DOCS: &[&str] = &[
    "readme",
    "index",
    "changelog",
    "license",
    "contributing",
    "security",
    "notes",
    "todo",
];

/// One name from the facts, before it is grouped.
#[derive(Debug, Clone)]
pub(crate) struct Cand {
    pub layer: ConceptLayer,
    pub how: String,
    pub name: String,
    pub node: i64,
    pub service: Option<String>,
    /// A schema's fields: (name, type).
    pub fields: Vec<(String, String)>,
}

fn cap(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect()
}

/// The lowercase words of a name: split at separators, at a lower-to-upper step (`invoiceLine`)
/// and before the last capital of a run (`HTTPServer`).
fn words(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for run in raw.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = run.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let (p, c) = (chars[i - 1], chars[i]);
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if ((p.is_lowercase() || p.is_ascii_digit()) && c.is_uppercase())
                || (p.is_uppercase() && c.is_uppercase() && next_lower)
            {
                out.push(chars[start..i].iter().collect::<String>());
                start = i;
            }
        }
        if start < chars.len() {
            out.push(chars[start..].iter().collect::<String>());
        }
    }
    out.iter().map(|w| w.to_lowercase()).collect()
}

/// A simple singular: `invoices` to `invoice`, `categories` to `category`, `addresses` to
/// `address`; `status`, `class` and `analysis` stay.
fn singular(w: &str) -> String {
    let n = w.chars().count();
    if n < 4 || w.ends_with("ss") || w.ends_with("us") || w.ends_with("is") {
        return w.to_owned();
    }
    if let Some(h) = w.strip_suffix("ies").filter(|_| n > 4) {
        return format!("{h}y");
    }
    for tail in ["sses", "ches", "shes", "xes", "zes"] {
        if w.ends_with(tail) {
            return w[..w.len() - 2].to_owned();
        }
    }
    w.strip_suffix('s').unwrap_or(w).to_owned()
}

/// The words of a concept's name: suffixes off the end, the last word singular. `None` for a name
/// that is only a suffix (`Model`).
fn stem_words(raw: &str) -> Option<Vec<String>> {
    let mut w = words(&cap(raw));
    while w.len() > 1 && w.last().is_some_and(|l| SUFFIXES.contains(&l.as_str())) {
        w.pop();
    }
    let last = w.last_mut()?;
    *last = singular(last);
    if w.len() == 1 && (SUFFIXES.contains(&w[0].as_str()) || w[0].chars().count() < 2) {
        return None;
    }
    Some(w)
}

fn join(w: &[String]) -> String {
    cap(&w.join("-"))
}

/// The display name of a stem: `credit-note` is `CreditNote`.
fn pascal(stem: &str) -> String {
    let mut out = String::new();
    for w in stem.split('-') {
        let mut c = w.chars();
        if let Some(f) = c.next() {
            out.extend(f.to_uppercase());
            out.push_str(c.as_str());
        }
    }
    cap(&out)
}

/// The concepts a candidate may belong to, with whether its name is the concept's as written.
fn stems(c: &Cand) -> Vec<(String, bool)> {
    let one = |raw: &str, exact_allowed: bool| {
        stem_words(raw).map(|s| {
            let exact = exact_allowed && words(&cap(raw)) == s;
            (join(&s), exact)
        })
    };
    match c.layer {
        // `billing.invoice.paid` is about billing and invoices: every segment but the last.
        ConceptLayer::Event => {
            let segs: Vec<&str> = c
                .name
                .split(['.', '/', ':'])
                .filter(|s| !s.is_empty())
                .collect();
            match segs[..] {
                [] => Vec::new(),
                [only] => one(only, true).into_iter().collect(),
                _ => segs[..segs.len() - 1]
                    .iter()
                    .filter_map(|s| one(s, false))
                    .collect(),
            }
        }
        _ => one(&c.name, true).into_iter().collect(),
    }
}

fn rank(l: ConceptLevel) -> u8 {
    match l {
        ConceptLevel::Exact => 0,
        ConceptLevel::Overridden => 1,
        ConceptLevel::Likely => 2,
    }
}

/// Two schemas' fields: the overlap of the names, and whether a shared name has another type.
fn overlap(a: &[(String, String)], b: &[(String, String)]) -> (f64, bool) {
    let am: HashMap<&str, &str> = a.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let bm: HashMap<&str, &str> = b.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let shared: Vec<&&str> = am.keys().filter(|k| bm.contains_key(**k)).collect();
    let all = am.len() + bm.len() - shared.len();
    let conflict = shared.iter().any(|k| am[**k] != bm[**k]);
    (shared.len() as f64 / all.max(1) as f64, conflict)
}

fn find(parent: &mut BTreeMap<String, String>, s: &str) -> String {
    let mut root = s.to_owned();
    while let Some(p) = parent.get(&root).filter(|p| **p != root) {
        root = p.clone();
    }
    root
}

/// What the file decided: concept id to (decision, reason).
pub(crate) type Decisions = BTreeMap<String, (ConceptDecisionKind, String)>;

/// Groups candidates into concepts, ordered by id.
pub(crate) fn group(cands: &[Cand], decided: &Decisions) -> Vec<Concept> {
    let decision = |id: &str| decided.get(id).map(|d| d.0);
    // The hash join: stem to the candidates that have it.
    let mut by_stem: HashMap<String, Vec<(usize, bool)>> = HashMap::new();
    for (i, c) in cands.iter().enumerate() {
        for (s, exact) in stems(c) {
            by_stem.entry(s).or_default().push((i, exact));
        }
    }

    // Schemas that look alike: through the fields they share, never all pairs.
    let schemas: Vec<usize> = (0..cands.len())
        .filter(|&i| cands[i].layer == ConceptLayer::Contract && cands[i].fields.len() >= 2)
        .collect();
    let mut holders: HashMap<&str, Vec<usize>> = HashMap::new();
    for &i in &schemas {
        for (f, _) in &cands[i].fields {
            holders.entry(f.as_str()).or_default().push(i);
        }
    }
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    for h in holders.values().filter(|h| h.len() <= COMMON_FIELD) {
        for (x, &a) in h.iter().enumerate() {
            for &b in &h[x + 1..] {
                pairs.insert((a.min(b), a.max(b)));
            }
        }
    }
    let mut merge: BTreeSet<(String, String)> = BTreeSet::new();
    let mut ask: BTreeSet<(String, String)> = BTreeSet::new();
    for (a, b) in pairs {
        let (ca, cb) = (&cands[a], &cands[b]);
        let (Some((sa, _)), Some((sb, _))) = (stems(ca).pop(), stems(cb).pop()) else {
            continue;
        };
        if sa == sb {
            continue;
        }
        let key = (sa.clone().min(sb.clone()), sa.max(sb));
        let (j, conflict) = overlap(&ca.fields, &cb.fields);
        if j >= SAME {
            merge.insert(key);
        } else if j >= NEAR && conflict {
            ask.insert(key);
        }
    }
    ask.retain(|k| !merge.contains(k));
    // A person's word: the pair is one concept, or it is asked no more.
    let mut decided_same: BTreeSet<String> = BTreeSet::new();
    for (a, b) in &ask {
        if decision(&format!("{a}~{b}")) == Some(ConceptDecisionKind::SameConcept) {
            merge.insert((a.clone(), b.clone()));
            decided_same.insert(a.clone());
            decided_same.insert(b.clone());
        }
    }

    // Union of the stems that merge; the smallest name stands for the group.
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    for (a, b) in &merge {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra != rb {
            parent.insert(ra.clone().max(rb.clone()), ra.min(rb));
        }
    }

    let member = |i: usize, level: ConceptLevel| {
        let c = &cands[i];
        ConceptMember {
            layer: c.layer,
            how: cap(&c.how),
            name: cap(&c.name),
            node: NodeId(node_id(c.node)),
            level,
        }
    };
    let mut groups: BTreeMap<String, Vec<(usize, ConceptLevel)>> = BTreeMap::new();
    for (stem, hits) in &by_stem {
        let rep = find(&mut parent, stem);
        for &(i, exact) in hits {
            let level = if rep != *stem {
                if decided_same.contains(stem) {
                    ConceptLevel::Overridden
                } else {
                    ConceptLevel::Likely
                }
            } else if exact {
                ConceptLevel::Exact
            } else {
                ConceptLevel::Likely
            };
            groups.entry(rep.clone()).or_default().push((i, level));
        }
    }

    let build = |id: String,
                 name: String,
                 hits: &[(usize, ConceptLevel)],
                 status: ConceptStatus,
                 d: Option<ConceptDecisionKind>| {
        let all_overridden = d == Some(ConceptDecisionKind::SameConcept);
        let mut members: Vec<ConceptMember> = hits
            .iter()
            .map(|&(i, l)| {
                member(
                    i,
                    if all_overridden {
                        ConceptLevel::Overridden
                    } else {
                        l
                    },
                )
            })
            .collect();
        members.sort_by(|a, b| {
            (a.layer, &a.name, &a.how, &a.node.0, rank(a.level)).cmp(&(
                b.layer,
                &b.name,
                &b.how,
                &b.node.0,
                rank(b.level),
            ))
        });
        members.dedup_by(|b, a| (a.layer, &a.how, &a.node.0) == (b.layer, &b.how, &b.node.0));
        let mut nodes: Vec<NodeId> = members.iter().map(|m| m.node.clone()).collect();
        nodes.sort_by(|a, b| a.0.cmp(&b.0));
        nodes.dedup();
        // The service most members are in; the first name on a tie.
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for &(i, _) in hits {
            if let Some(s) = &cands[i].service {
                *count.entry(s.as_str()).or_default() += 1;
            }
        }
        let domain = count
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map_or(String::new(), |(s, _)| cap(s));
        Concept {
            id,
            name,
            summary: String::new(),
            nodes,
            domain,
            members,
            status,
            decision: d,
        }
    };

    let mut out = Vec::new();
    for (rep, hits) in &groups {
        let layers: BTreeSet<ConceptLayer> = hits.iter().map(|&(i, _)| cands[i].layer).collect();
        if layers.len() >= 2 {
            let d = decision(rep);
            out.push(build(
                rep.clone(),
                pascal(rep),
                hits,
                ConceptStatus::Settled,
                d,
            ));
        }
    }
    for (a, b) in &ask {
        let id = format!("{a}~{b}");
        let hits: Vec<(usize, ConceptLevel)> = [a, b]
            .iter()
            .flat_map(|s| by_stem[*s].iter().map(|&(i, e)| (i, e)))
            .map(|(i, exact)| {
                (
                    i,
                    if exact {
                        ConceptLevel::Exact
                    } else {
                        ConceptLevel::Likely
                    },
                )
            })
            .collect();
        let d = decision(&id);
        let status = if d.is_some() {
            ConceptStatus::Settled
        } else {
            ConceptStatus::NeedsDecision
        };
        out.push(build(
            id,
            cap(&format!("{} or {}", pascal(a), pascal(b))),
            &hits,
            status,
            d,
        ));
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

impl Snapshot<'_> {
    /// The candidates the index holds at the tip.
    fn candidates(&self) -> Result<Vec<Cand>, QueryError> {
        let seq = self.resolve_at(&At::Now)?.seq as i64;
        let conn = self.conn();
        let live =
            |a: &str| format!("{a}.from_seq <= ?1 AND ({a}.to_seq IS NULL OR {a}.to_seq > ?1)");
        let services: HashMap<i64, String> = conn
            .prepare_cached(
                "SELECT id, name FROM node WHERE kind IN ('service', 'library')
                 AND name IS NOT NULL",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let service = |s: Option<i64>| s.and_then(|s| services.get(&s).cloned());
        let mut out = Vec::new();

        // Contract: the schemas of the specs live now.
        let mut st = conn.prepare_cached(&format!(
            "SELECT cs.name, cs.fields, n.id, coalesce(c.service, n.service)
             FROM contract_schema cs JOIN contract c ON c.id = cs.contract
               JOIN node n ON n.file = c.file AND n.kind = 'file'
             WHERE {} ORDER BY n.id, cs.name",
            live("cs")
        ))?;
        let rows = st.query_map([seq], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?;
        for r in rows {
            let (name, fields, node, svc) = r?;
            let fields: Vec<(String, String)> =
                serde_json::from_str::<Vec<serde_json::Value>>(&fields)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|f| {
                        let n = f.get("name")?.as_str()?;
                        let t = f.get("ty").and_then(|t| t.as_str()).unwrap_or_default();
                        Some((cap(n), cap(t)))
                    })
                    .collect();
            out.push(Cand {
                layer: ConceptLayer::Contract,
                how: format!("schema {}", cap(&name)),
                name,
                node,
                service: service(svc),
                fields,
            });
        }

        // Data: the tables.
        let mut st = conn.prepare_cached(
            "SELECT id, key, name, service FROM node WHERE kind = 'table' ORDER BY id",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?;
        for r in rows {
            let (node, key, name, svc) = r?;
            let name = name
                .filter(|n| !n.is_empty())
                .or_else(|| key.and_then(|k| k.rsplit(':').next().map(str::to_owned)))
                .unwrap_or_default();
            out.push(Cand {
                layer: ConceptLayer::Data,
                how: format!("table {}", cap(&name)),
                name,
                node,
                service: service(svc),
                fields: Vec::new(),
            });
        }

        // Event: the topics and queues files publish to or subscribe to now.
        let mut st = conn.prepare_cached(&format!(
            "SELECT DISTINCT ce.name, n.id, n.service FROM channel_edge ce
               JOIN node n ON n.file = ce.file AND n.kind = 'file'
             WHERE {} ORDER BY n.id, ce.name",
            live("ce")
        ))?;
        let rows = st.query_map([seq], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for r in rows {
            let (name, node, svc) = r?;
            out.push(Cand {
                layer: ConceptLayer::Event,
                how: format!("topic {}", cap(&name)),
                name,
                node,
                service: service(svc),
                fields: Vec::new(),
            });
        }

        // Code: exported classes and types of the files live now.
        let mut st = conn.prepare_cached(&format!(
            "SELECT n.id, n.service, sb.payload FROM node n
               JOIN file_version fv ON fv.file = n.file AND {}
               JOIN symbol_blob sb ON sb.blob = fv.blob
             WHERE n.kind = 'file' AND sb.defs > 0 ORDER BY n.id",
            live("fv")
        ))?;
        let rows = st.query_map([seq], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        for r in rows {
            let (node, svc, payload) = r?;
            let Some(syms) = FileSymbols::decode(&payload) else {
                continue;
            };
            for d in syms
                .defs
                .iter()
                .filter(|d| d.exported && matches!(d.kind, DefKind::Class | DefKind::Type))
            {
                out.push(Cand {
                    layer: ConceptLayer::Code,
                    how: format!("{} {}", d.kind.as_str(), cap(&d.name)),
                    name: d.name.clone(),
                    node,
                    service: service(svc),
                    fields: Vec::new(),
                });
            }
        }

        // Docs: Markdown files by name. Headings aren't extracted yet.
        let mut st = conn.prepare_cached(&format!(
            "SELECT fp.path, n.id, n.service FROM file_path fp
               JOIN node n ON n.file = fp.file AND n.kind = 'file'
             WHERE {} AND (fp.path LIKE '%.md' OR fp.path LIKE '%.mdx') ORDER BY n.id",
            live("fp")
        ))?;
        let rows = st.query_map([seq], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for r in rows {
            let (path, node, svc) = r?;
            let file = path.rsplit('/').next().unwrap_or(&path);
            let stem = file.rsplit_once('.').map_or(file, |s| s.0);
            if PLAIN_DOCS.contains(&stem.to_lowercase().as_str()) {
                continue;
            }
            out.push(Cand {
                layer: ConceptLayer::Docs,
                how: format!("document {}", cap(file)),
                name: stem.to_owned(),
                node,
                service: service(svc),
                fields: Vec::new(),
            });
        }
        Ok(out)
    }

    /// What the overrides file decided, as the last apply read it.
    fn concept_decisions(&self) -> Result<Decisions, QueryError> {
        let rows = self
            .conn()
            .prepare_cached("SELECT concept, decision, reason FROM concept_decision")?
            .query_map(params![], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(c, d, why)| {
                let d = match d.as_str() {
                    "keep_separate" => ConceptDecisionKind::KeepSeparate,
                    "same_concept" => ConceptDecisionKind::SameConcept,
                    _ => return None,
                };
                Some((c, (d, why)))
            })
            .collect())
    }

    fn all_concepts(&self) -> Result<Vec<Concept>, QueryError> {
        Ok(group(&self.candidates()?, &self.concept_decisions()?))
    }

    /// `GET …/concepts`: the concepts with members in two or more layers, and the near matches
    /// that need a decision, by id.
    pub fn concepts(&self, page: Page) -> Result<Paged<Concept>, QueryError> {
        Ok(page.take(self.all_concepts()?))
    }

    /// `GET …/concepts/{id}`.
    pub fn concept(&self, id: &str) -> Result<Concept, QueryError> {
        self.all_concepts()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| QueryError::NotFound {
                what: "no such concept".into(),
                action: "list concepts with …/concepts; a concept needs members in two layers"
                    .into(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn cand(layer: ConceptLayer, name: &str, node: i64) -> Cand {
        Cand {
            layer,
            how: format!("{layer:?} {name}"),
            name: name.into(),
            node,
            service: None,
            fields: Vec::new(),
        }
    }

    fn schema(name: &str, node: i64, fields: &[(&str, &str)]) -> Cand {
        Cand {
            fields: fields
                .iter()
                .map(|(n, t)| ((*n).into(), (*t).into()))
                .collect(),
            ..cand(ConceptLayer::Contract, name, node)
        }
    }

    #[test]
    fn names_are_normalised() {
        let stem = |s: &str| stem_words(s).map(|w| join(&w));
        assert_eq!(stem("InvoiceDTO").as_deref(), Some("invoice"));
        assert_eq!(stem("invoices").as_deref(), Some("invoice"));
        assert_eq!(stem("credit_notes").as_deref(), Some("credit-note"));
        assert_eq!(stem("CreditNoteEntity").as_deref(), Some("credit-note"));
        assert_eq!(stem("categories").as_deref(), Some("category"));
        assert_eq!(stem("addresses").as_deref(), Some("address"));
        assert_eq!(stem("Status").as_deref(), Some("status"));
        assert_eq!(stem("HTTPServerRepo").as_deref(), Some("http-server"));
        assert_eq!(stem("Model"), None);
        assert_eq!(stem("  "), None);
        assert_eq!(stem(&"a".repeat(300)).unwrap().len(), MAX_NAME);
        assert_eq!(pascal("credit-note"), "CreditNote");
    }

    #[test]
    fn topics_give_their_leading_segments() {
        let t = |n: &str| stems(&cand(ConceptLayer::Event, n, 1));
        assert_eq!(t("invoice.paid"), [("invoice".to_owned(), false)]);
        assert_eq!(t("billing.invoice.paid").len(), 2);
        assert_eq!(t("invoice"), [("invoice".to_owned(), true)]);
    }

    #[test]
    fn one_layer_is_not_a_concept_and_two_are() {
        let one = [
            cand(ConceptLayer::Code, "Invoice", 1),
            cand(ConceptLayer::Code, "InvoiceDTO", 2),
        ];
        assert!(group(&one, &Decisions::new()).is_empty());
        let two = [
            cand(ConceptLayer::Code, "Invoice", 1),
            cand(ConceptLayer::Data, "invoices", 2),
        ];
        let got = group(&two, &Decisions::new());
        assert_eq!(got.len(), 1);
        let levels: Vec<_> = got[0].members.iter().map(|m| (m.layer, m.level)).collect();
        assert_eq!(
            levels,
            [
                (ConceptLayer::Data, ConceptLevel::Likely),
                (ConceptLayer::Code, ConceptLevel::Exact)
            ]
        );
    }

    #[test]
    fn near_schemas_with_a_conflict_ask_and_the_answer_sticks() {
        let a = schema(
            "Invoice",
            1,
            &[("id", "string"), ("total", "integer"), ("due", "string")],
        );
        // Two of four names shared (0.5), `total` typed differently.
        let b = schema(
            "Bill",
            2,
            &[("id", "string"), ("total", "string"), ("payer", "string")],
        );
        let c = [a, b];
        let got = group(&c, &Decisions::new());
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].id, "bill~invoice");
        assert_eq!(got[0].status, ConceptStatus::NeedsDecision);

        let mut d = Decisions::new();
        d.insert(
            "bill~invoice".into(),
            (ConceptDecisionKind::KeepSeparate, "no".into()),
        );
        let got = group(&c, &d);
        assert_eq!(got[0].status, ConceptStatus::Settled);
        assert_eq!(got[0].decision, Some(ConceptDecisionKind::KeepSeparate));

        // Same concept: the two stems merge once another layer gives the merged concept a
        // second layer, and its members are overridden.
        d.insert(
            "bill~invoice".into(),
            (ConceptDecisionKind::SameConcept, "yes".into()),
        );
        let mut c2 = c.to_vec();
        c2.push(cand(ConceptLayer::Data, "bills", 3));
        let got = group(&c2, &d);
        let merged = got
            .iter()
            .find(|x| x.id == "bill")
            .expect("bill absorbs invoice");
        assert_eq!(merged.members.len(), 3);
        assert!(
            merged
                .members
                .iter()
                .filter(|m| m.name == "Invoice")
                .all(|m| m.level == ConceptLevel::Overridden)
        );
    }

    #[test]
    fn schemas_that_overlap_are_one_concept_without_asking() {
        let f = [
            ("id", "string"),
            ("total", "integer"),
            ("due", "string"),
            ("payer", "string"),
        ];
        let a = schema("Invoice", 1, &f);
        let b = schema("Bill", 2, &[f[0], f[1], f[2], f[3], ("note", "string")]);
        let mut c = vec![a, b];
        c.push(cand(ConceptLayer::Data, "invoices", 3));
        let got = group(&c, &Decisions::new());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "bill");
        assert_eq!(got[0].members.len(), 3);
    }

    fn arb() -> impl Strategy<Value = Vec<Cand>> {
        let name = prop::sample::select(vec![
            "Invoice",
            "invoices",
            "InvoiceDTO",
            "invoice.paid",
            "Order",
            "orders",
            "OrderEntity",
            "order.created",
            "credit_note",
            "CreditNote",
            "Bill",
            "Model",
        ]);
        let layer = prop::sample::select(vec![
            ConceptLayer::Contract,
            ConceptLayer::Data,
            ConceptLayer::Event,
            ConceptLayer::Code,
            ConceptLayer::Docs,
        ]);
        let fields = prop::collection::vec(
            (
                prop::sample::select(vec!["id", "total", "due", "payer", "note"]),
                prop::sample::select(vec!["string", "integer"]),
            ),
            0..5,
        );
        prop::collection::vec(
            (layer, name, 1i64..6, fields).prop_map(|(layer, name, node, f)| Cand {
                fields: f
                    .into_iter()
                    .map(|(n, t)| (n.to_owned(), t.to_owned()))
                    .collect(),
                ..cand(layer, name, node)
            }),
            0..24,
        )
    }

    proptest! {
        // XS-28's property: the grouping depends on the set of names, not on the order they arrive.
        #[test]
        fn grouping_is_independent_of_input_order(c in arb(), seed in any::<u64>()) {
            let mut d = Decisions::new();
            d.insert("invoice".into(), (ConceptDecisionKind::SameConcept, "r".into()));
            let json = |c: &[Cand]| serde_json::to_string(&group(c, &d)).unwrap();
            let mut shuffled = c.clone();
            // A deterministic shuffle from the seed.
            let mut s = seed | 1;
            for i in (1..shuffled.len()).rev() {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                shuffled.swap(i, (s % (i as u64 + 1)) as usize);
            }
            prop_assert_eq!(json(&c), json(&shuffled));
        }
    }
}
