//! AI-16: Ultra's budget packer. The evidence nodes are the seeds; the rest of the graph is ranked
//! by personalised PageRank over the links live at the turn's date (cartograph-query), and rows
//! are added best first while the estimate fits. Each gets a handle tagged `pagerank`, and what
//! didn't fit is counted. A row goes into the context as any other finding does, through AI-11's
//! delimiters; the evidence stays at the front, and the question is last (prompt order).

use cartograph_query::{At, Snapshot};

use super::budget;
use super::prompt::{self, Data};
use super::tools::{HandleKind, HandleTable};

/// What packing added.
#[derive(Debug, Default, PartialEq)]
pub struct Packed {
    /// The handles of the rows added, best first.
    pub added: Vec<String>,
    /// Ranked rows that did not fit, or got no handle.
    pub left_out: u32,
    /// The score of each row added, by handle (AI-17).
    pub scores: Vec<(String, f64)>,
}

/// Tokens of one finding line as the prompt will carry it.
pub fn cost(nonce: &str, handle: &str, label: &str, factor: f64) -> u32 {
    let line = format!("[{handle}] {label}");
    budget::estimate(
        prompt::spotlight(nonce, &Data::Name(&line)).chars().count() + 1,
        factor,
    )
}

/// Adds the nodes nearest the table's node rows while `room` tokens last. Stops at the first row
/// that does not fit, as the TypeScript packer did, so the set is a prefix of the ranking.
pub fn pack(
    snap: &Snapshot<'_>,
    table: &mut HandleTable,
    at: &At,
    nonce: &str,
    factor: f64,
    room: u32,
) -> Packed {
    let seeds: Vec<String> = table
        .rows()
        .iter()
        .filter(|h| h.kind == HandleKind::Node)
        .map(|h| h.id.clone())
        .collect();
    let mut added = Vec::new();
    let mut scores = Vec::new();
    let mut used = 0u32;
    let ranked = snap.personalised_rank(&seeds, at, |node, score| {
        let next = format!("e{}", table.rows().len() + 1);
        let c = cost(nonce, &next, &node.path, factor);
        if budget::fit(&[c], room.saturating_sub(used)) == 0 {
            return false;
        }
        let Some(h) = table.intern(HandleKind::Node, &node.id.0, &node.path, 0, None) else {
            return false;
        };
        table.set_reached(&h, "pagerank");
        used += c;
        scores.push((h.clone(), score));
        added.push(h);
        true
    });
    let candidates = ranked.map_or(0, |r| r.candidates);
    Packed {
        left_out: candidates.saturating_sub(added.len()) as u32,
        added,
        scores,
    }
}
