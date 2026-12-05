//! AI-17: the retrieval inspector. What a turn's model was given (the system prompt, the tool
//! definitions, the findings block by block, the budget) and what became of every row, kept in
//! `ask_context` when the turn ends, so a turn from last week reads as it ran. One row read and a
//! decompress serve it; it is never part of a thread listing.
//!
//! The nonce (AI-11) is never stored: the blocks are written with it already replaced by `NONCE`,
//! and the response is scanned again for anything shaped like one. The messages are not stored;
//! they are rebuilt from the date and the blocks. Handle labels went through the AI-19 gate on
//! the way in, as everything else the prompt carries does. Every string here is repo text: it is
//! returned as JSON and the app renders it as text.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use cartograph_api::types::{
    ApiError, ContextBlock, ContextHandle, ContextHandleKind, ContextMessage, ContextTokens,
    ContextTool, Envelope, ErrorCode, HandleOutcome, RemovedSentence, TurnContext, Usage,
};
use cartograph_store::rusqlite::{self, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::prompt::{self, NONCE_SHOWN};
use super::tools::{CallLog, Handle, HandleKind};
use crate::routes::{App, error, json as json_response};

/// A stored context is refused past this many bytes once decompressed.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Brotli quality: the text is repetitive, and the write happens once per turn.
const QUALITY: u32 = 5;

/// What the agent loop saw when it built the first request.
pub struct Captured {
    pub system: String,
    pub tools: Vec<ContextTool>,
    pub date: String,
    /// The findings the model saw, then the question; the nonce already replaced.
    pub blocks: Vec<ContextBlock>,
    /// Handles that had a row but did not fit the budget.
    pub dropped: Vec<String>,
    pub seeds: Vec<String>,
    /// The Ultra packer's score by handle.
    pub scores: Vec<(String, f64)>,
    pub ultra: bool,
    pub budget: u32,
    pub estimated: u32,
    pub left_out: u32,
    pub reported: Option<u32>,
    pub usage: Option<Usage>,
}

/// What `ask_context` holds, compressed: the response without its messages, and the date they
/// were built for.
#[derive(Serialize, Deserialize)]
struct Stored {
    date: String,
    context: TurnContext,
}

fn kind_of(k: HandleKind) -> ContextHandleKind {
    match k {
        HandleKind::Node => ContextHandleKind::Node,
        HandleKind::Link => ContextHandleKind::Link,
        HandleKind::Commit => ContextHandleKind::Commit,
        HandleKind::Operation => ContextHandleKind::Operation,
    }
}

/// The context of a turn that ended: `cap` is what the model saw (`None` when none ran), `table`
/// the turn's handles, `log` its calls and `cited` the handles its answer cites.
fn build(
    cap: Option<&Captured>,
    table: &[Handle],
    log: &[CallLog],
    cited: &HashSet<&str>,
    left_out: u32,
    removed: &[RemovedSentence],
) -> Stored {
    let dropped: HashSet<&str> = cap
        .map(|c| c.dropped.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let handles = table
        .iter()
        .map(|h| {
            let outcome = if cited.contains(h.handle.as_str()) {
                HandleOutcome::Cited
            } else if dropped.contains(h.handle.as_str()) {
                HandleOutcome::Dropped
            } else if cap.is_some() && h.label.chars().count() > prompt::NAME_CAP {
                HandleOutcome::Cut
            } else {
                HandleOutcome::Context
            };
            let reached_by = h.reached_by.clone().or_else(|| {
                log.iter()
                    .find(|l| l.handles.contains(&h.handle))
                    .map(|l| l.tool.clone())
                    .or_else(|| Some("engine".to_owned()))
            });
            ContextHandle {
                handle: h.handle.clone(),
                kind: kind_of(h.kind),
                id: h.id.clone(),
                label: prompt::gate(&h.label),
                from: h.from,
                to: h.to,
                outcome,
                reached_by,
                score: cap.and_then(|c| {
                    c.scores
                        .iter()
                        .find(|(k, _)| k == &h.handle)
                        .map(|(_, s)| *s)
                }),
            }
        })
        .collect();
    let context = TurnContext {
        system: cap.map(|c| c.system.clone()).unwrap_or_default(),
        tools: cap.map(|c| c.tools.clone()).unwrap_or_default(),
        handles,
        blocks: cap.map(|c| c.blocks.clone()).unwrap_or_default(),
        messages: Vec::new(),
        budget: cap.map_or(0, |c| c.budget),
        tokens: ContextTokens {
            estimated: cap.map_or(0, |c| c.estimated),
            reported: cap.and_then(|c| c.reported),
        },
        left_out,
        ultra: cap.is_some_and(|c| c.ultra),
        seeds: cap.map(|c| c.seeds.clone()).unwrap_or_default(),
        usage: cap.and_then(|c| c.usage.clone()),
        removed: removed.to_vec(),
    };
    Stored {
        date: cap.map(|c| c.date.clone()).unwrap_or_default(),
        context,
    }
}

/// The messages as the first request carried them, from the stored date and blocks.
fn messages(s: &Stored) -> Vec<ContextMessage> {
    let Some(q) = s.context.blocks.iter().find(|b| b.handle.is_none()) else {
        return Vec::new();
    };
    let mut content = format!(
        "Date: {}\nData tag nonce: {NONCE_SHOWN}\nFindings:\n",
        s.date
    );
    for b in s.context.blocks.iter().filter(|b| b.handle.is_some()) {
        content.push_str(&b.text);
        content.push('\n');
    }
    content.push_str("Question:\n");
    content.push_str(&q.text);
    vec![ContextMessage {
        role: "user".into(),
        content,
    }]
}

fn pack(s: &Stored) -> Vec<u8> {
    let json = serde_json::to_vec(s).unwrap_or_default();
    let mut out = Vec::new();
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 1 << 16, QUALITY, 22);
        let _ = w.write_all(&json);
    }
    out
}

fn unpack(bytes: &[u8]) -> Option<Stored> {
    let mut json = Vec::new();
    brotli_decompressor::Decompressor::new(bytes, 1 << 16)
        .take(MAX_BYTES)
        .read_to_end(&mut json)
        .ok()?;
    serde_json::from_slice(&json).ok()
}

/// Writes the turn's context, compressed. The turn's own row is [`super::history::finish`]'s.
#[allow(clippy::too_many_arguments)]
pub fn save(
    data: &Path,
    ws: &str,
    turn: &str,
    cap: Option<&Captured>,
    table: &[Handle],
    log: &[CallLog],
    cited: &HashSet<&str>,
    left_out: u32,
    removed: &[RemovedSentence],
) -> rusqlite::Result<()> {
    let Some(c) = crate::activity::open(data, ws)? else {
        return Ok(());
    };
    let body = pack(&build(cap, table, log, cited, left_out, removed));
    c.execute(
        "INSERT OR REPLACE INTO ask_context (turn_id, body) VALUES (?1, ?2)",
        params![turn, body],
    )?;
    Ok(())
}

/// One turn's context as the endpoint serves it; `None` when the turn has none stored.
pub fn load(data: &Path, ws: &str, turn: &str) -> rusqlite::Result<Option<TurnContext>> {
    let Some(c) = crate::activity::open_existing(data, ws)? else {
        return Ok(None);
    };
    let body: Option<Vec<u8>> = c
        .query_row(
            "SELECT body FROM ask_context WHERE turn_id = ?1",
            [turn],
            |r| r.get(0),
        )
        .optional()?;
    let Some(mut s) = body.as_deref().and_then(unpack) else {
        return Ok(None);
    };
    s.context.messages = messages(&s);
    Ok(Some(hide(s.context)))
}

/// The last gate before the body leaves: no nonce, whatever was stored.
fn hide(mut c: TurnContext) -> TurnContext {
    let h = |t: &mut String| *t = prompt::redact_nonce(t, "");
    h(&mut c.system);
    for b in &mut c.blocks {
        h(&mut b.text);
        h(&mut b.label);
    }
    for m in &mut c.messages {
        h(&mut m.content);
    }
    for x in &mut c.handles {
        h(&mut x.label);
    }
    c
}

fn no_context() -> Response {
    error(&ApiError::new(
        ErrorCode::NotFound,
        "no context for this turn",
        "the turn was never asked here, was forgotten, or is still running",
        "pick a finished turn from GET …/ask/threads",
    ))
}

/// `GET /api/v1/w/{ws}/ask/turns/{id}/context`.
pub async fn get_context(
    State(app): State<Arc<App>>,
    UrlPath((ws, id)): UrlPath<(String, String)>,
) -> Response {
    if !app.workspace_ids().iter().any(|w| w == &ws) {
        return error(&ApiError::new(
            ErrorCode::NotFound,
            "no such workspace",
            "the workspace isn't registered here",
            "pick one from GET /api/v1/workspaces",
        ));
    }
    let data = app.data_dir.clone();
    match tokio::task::spawn_blocking(move || load(&data, &ws, &id)).await {
        Ok(Ok(Some(c))) => json_response(StatusCode::OK, &Envelope::new(0, c)),
        Ok(Ok(None)) => no_context(),
        Ok(Err(e)) => internal(&e),
        Err(e) => internal(&e),
    }
}

fn internal(e: &dyn std::fmt::Display) -> Response {
    // The SQLite message names paths and statements: it goes to the log, never to the body.
    tracing::error!(error = %e, "ask context failed");
    error(&ApiError::new(
        ErrorCode::Internal,
        "the turn's context couldn't be read",
        "the history file is busy or damaged",
        "try again; if it keeps failing run cartograph doctor",
    ))
}

#[cfg(test)]
mod tests;
