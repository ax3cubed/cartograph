//! AI-06: Ask history in the workspace's `ask.db`, beside the activity tables (I5). It survives a
//! rebuild of the index and `clean --all`, and holds questions, answers and code-derived tool
//! results, so it is mode 0600 and never holds a key.
//!
//! A run writes a `running` row when it starts, so a crash leaves a visible stub, and the whole
//! turn when it ends (done, stopped or failed). Forgetting deletes rows with `secure_delete` on,
//! then VACUUMs and truncates the WAL, so the bytes of a forgotten question are gone from the file.
//! Question and answer text is untrusted data: it is stored and returned as text, never run.

use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use cartograph_api::types::{
    ApiError, AskTurn, Citation, Envelope, ErrorCode, McpToolName, Sentence, Thread, ToolCall,
};
use cartograph_core::{LinkId, NodeId};
use cartograph_store::rusqlite::{self, Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::tools::{CallLog, Handle, HandleKind};
use crate::routes::{App, error, json as json_response};

/// Threads per page of `GET …/ask/threads`.
pub const PAGE: usize = 30;
/// Tool arguments and handles kept per turn, in bytes; past it a call keeps its counts, not its args.
pub const MAX_TURN_BYTES: usize = 256 * 1024;
/// A title is the question's start, in characters.
const TITLE: usize = 80;

/// The tables of Ask history, created next to the activity tables.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS ask_thread (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  created_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS ask_turn (
  id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  question TEXT NOT NULL,
  at_text TEXT,
  status TEXT NOT NULL,
  plan TEXT,
  answer TEXT NOT NULL,
  nodes TEXT NOT NULL,
  links TEXT NOT NULL,
  handles TEXT NOT NULL,
  model TEXT,
  fact_hash TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ms INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS ask_turn_thread ON ask_turn (thread_id, seq);
CREATE TABLE IF NOT EXISTS ask_tool_call (
  turn_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  call_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  args TEXT NOT NULL,
  rows INTEGER NOT NULL,
  handles TEXT NOT NULL,
  ms INTEGER NOT NULL,
  PRIMARY KEY (turn_id, seq)
) STRICT, WITHOUT ROWID;
-- AI-17: what the model was given, brotli-compressed JSON, written when the turn ends.
CREATE TABLE IF NOT EXISTS ask_context (
  turn_id TEXT PRIMARY KEY,
  body BLOB NOT NULL
) STRICT;
";

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    Stopped,
    Failed,
}

impl End {
    fn as_str(self) -> &'static str {
        match self {
            End::Done => "done",
            End::Stopped => "stopped",
            End::Failed => "failed",
        }
    }
}

/// What a finished turn writes.
pub struct Finished<'a> {
    pub end: End,
    pub plan: Option<String>,
    pub answer: &'a [Sentence],
    pub nodes: &'a [String],
    pub links: &'a [String],
    pub handles: Value,
    pub calls: &'a [CallLog],
    pub model: Option<String>,
    pub fact_hash: String,
    pub ms: u64,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Replaces anything shaped like an API key or a bearer value: a key pasted into a question must
/// not reach the file (G4). A word is a key when it starts like one and runs on without a break.
pub fn scrub(s: &str) -> String {
    const PREFIXES: [&str; 5] = ["sk-", "sk_", "AIza", "xai-", "gsk_"];
    let mut out = String::with_capacity(s.len());
    let mut bearer = false;
    for (i, w) in s.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let body = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
        let key_like = body.len() >= 16
            && (PREFIXES.iter().any(|p| body.starts_with(p))
                || (body.len() >= 32 && body.bytes().all(|b| b.is_ascii_hexdigit())));
        if key_like || (bearer && body.len() >= 8) {
            out.push_str("[key]");
        } else {
            out.push_str(w);
        }
        bearer = w.eq_ignore_ascii_case("bearer") || w.eq_ignore_ascii_case("bearer:");
    }
    out
}

/// A running row at the start of a turn, in its thread (made now if it is new).
pub fn begin(
    data: &Path,
    ws: &str,
    thread: &str,
    turn: &str,
    question: &str,
    at: Option<&str>,
) -> rusqlite::Result<()> {
    let Some(mut c) = crate::activity::open(data, ws)? else {
        return Ok(());
    };
    let tx = c.transaction()?;
    let t = now_ms();
    tx.execute(
        "INSERT OR IGNORE INTO ask_thread (id, title, created_at) VALUES (?1, ?2, ?3)",
        params![thread, cut(&scrub(question), TITLE), t],
    )?;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM ask_turn WHERE thread_id = ?1",
        [thread],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO ask_turn
           (id, thread_id, seq, question, at_text, status, plan, answer, nodes, links, handles,
            model, fact_hash, started_at, ms)
         VALUES (?1, ?2, ?3, ?4, ?5, 'running', NULL, '[]', '[]', '[]', '[]', NULL, '', ?6, 0)",
        params![turn, thread, seq, scrub(question), at, t],
    )?;
    tx.commit()
}

/// The whole turn, when it ends.
pub fn finish(data: &Path, ws: &str, turn: &str, f: &Finished) -> rusqlite::Result<()> {
    let Some(mut c) = crate::activity::open(data, ws)? else {
        return Ok(());
    };
    let answer: Vec<Sentence> = f
        .answer
        .iter()
        .map(|s| Sentence {
            text: scrub(&s.text),
            ..s.clone()
        })
        .collect();
    let handles = serde_json::to_string(&f.handles).unwrap_or_else(|_| "[]".into());
    let mut budget = MAX_TURN_BYTES;
    let handles = if handles.len() > budget {
        "[]".to_owned()
    } else {
        budget -= handles.len();
        handles
    };
    let tx = c.transaction()?;
    tx.execute(
        "UPDATE ask_turn SET status = ?2, plan = ?3, answer = ?4, nodes = ?5, links = ?6,
           handles = ?7, model = ?8, fact_hash = ?9, ms = ?10 WHERE id = ?1",
        params![
            turn,
            f.end.as_str(),
            f.plan,
            serde_json::to_string(&answer).unwrap_or_else(|_| "[]".into()),
            json!(f.nodes).to_string(),
            json!(f.links).to_string(),
            handles,
            f.model,
            f.fact_hash,
            f.ms as i64,
        ],
    )?;
    tx.execute("DELETE FROM ask_tool_call WHERE turn_id = ?1", [turn])?;
    for (i, call) in f.calls.iter().enumerate() {
        let mut args = call.args.to_string();
        if args.len() > budget {
            args = "{}".into();
        }
        budget -= args.len();
        tx.execute(
            "INSERT INTO ask_tool_call (turn_id, seq, call_id, tool, args, rows, handles, ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                turn,
                i as i64,
                call.call_id,
                call.tool,
                args,
                call.rows,
                json!(call.handles).to_string(),
                call.ms,
            ],
        )?;
    }
    tx.commit()
}

/// Ends a turn that never reached its answer (the run failed before or without one).
pub fn end_bare(data: &Path, ws: &str, turn: &str, end: End, ms: u64) -> rusqlite::Result<()> {
    let Some(c) = crate::activity::open(data, ws)? else {
        return Ok(());
    };
    c.execute(
        "UPDATE ask_turn SET status = ?2, ms = ?3 WHERE id = ?1 AND status = 'running'",
        params![turn, end.as_str(), ms as i64],
    )?;
    Ok(())
}

fn tool_of(s: &str) -> McpToolName {
    serde_json::from_value(Value::String(s.to_owned())).unwrap_or(McpToolName::Find)
}

fn turn_of(c: &Connection, r: &rusqlite::Row<'_>) -> rusqlite::Result<AskTurn> {
    let id: String = r.get("id")?;
    let list = |col: &str| -> rusqlite::Result<Value> {
        Ok(serde_json::from_str(&r.get::<_, String>(col)?).unwrap_or(Value::Null))
    };
    // A turn stored before unsupported sentences were removed marks them `"supported": false`;
    // they are not part of the answer now.
    let mut stored = list("answer")?;
    if let Some(all) = stored.as_array_mut() {
        all.retain(|s| s["supported"] != false);
    }
    let answer: Vec<Sentence> = serde_json::from_value(stored).unwrap_or_default();
    let handles: Vec<Handle> = serde_json::from_value(list("handles")?).unwrap_or_default();
    let mut citations: Vec<Citation> = Vec::new();
    for s in &answer {
        for h in &s.cites {
            if citations.iter().any(|c| &c.handle == h) {
                continue;
            }
            let row = handles.iter().find(|x| &x.handle == h);
            citations.push(Citation {
                handle: h.clone(),
                node: row
                    .filter(|x| x.kind == HandleKind::Node)
                    .map(|x| NodeId(x.id.clone())),
                link: row
                    .filter(|x| x.kind == HandleKind::Link)
                    .map(|x| LinkId(x.id.clone())),
                commit: row
                    .filter(|x| x.kind == HandleKind::Commit)
                    .map(|x| x.id.clone()),
                checked: row.is_some(),
            });
        }
    }
    let mut q = c.prepare_cached(
        "SELECT call_id, tool, args, rows, handles, ms FROM ask_tool_call
         WHERE turn_id = ?1 ORDER BY seq",
    )?;
    let calls = q
        .query_map([&id], |k| {
            Ok(ToolCall {
                call_id: k.get(0)?,
                tool: tool_of(&k.get::<_, String>(1)?),
                args: serde_json::from_str(&k.get::<_, String>(2)?).unwrap_or(Value::Null),
                rows: k.get(3)?,
                handles: serde_json::from_str(&k.get::<_, String>(4)?).unwrap_or_default(),
                ms: k.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(AskTurn {
        id,
        question: r.get("question")?,
        at: r.get("at_text")?,
        answer,
        tool_calls: calls,
        citations,
        model: r.get("model")?,
        fact_hash: r.get("fact_hash")?,
        stale: false,
    })
}

fn thread_of(c: &Connection, id: String, title: String, created: i64) -> rusqlite::Result<Thread> {
    let mut q = c.prepare_cached("SELECT * FROM ask_turn WHERE thread_id = ?1 ORDER BY seq")?;
    let turns = q
        .query_map([&id], |r| turn_of(c, r))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Thread {
        id,
        title,
        created_at: cartograph_query::rfc3339(created / 1000),
        turns,
    })
}

/// One page of threads, newest first, from the row `skip`; and whether more follow.
pub fn list(
    data: &Path,
    ws: &str,
    skip: usize,
    limit: usize,
) -> rusqlite::Result<(Vec<Thread>, bool)> {
    let Some(c) = crate::activity::open_existing(data, ws)? else {
        return Ok((vec![], false));
    };
    let mut q = c.prepare(
        "SELECT id, title, created_at FROM ask_thread
         ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2",
    )?;
    let rows = q
        .query_map(params![limit as i64 + 1, skip as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = rows.len() > limit;
    let threads = rows
        .into_iter()
        .take(limit)
        .map(|(id, title, at)| thread_of(&c, id, title, at))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((threads, more))
}

/// One thread with its turns.
pub fn get(data: &Path, ws: &str, id: &str) -> rusqlite::Result<Option<Thread>> {
    let Some(c) = crate::activity::open_existing(data, ws)? else {
        return Ok(None);
    };
    let row = c
        .query_row(
            "SELECT id, title, created_at FROM ask_thread WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    row.map(|(id, title, at)| thread_of(&c, id, title, at))
        .transpose()
}

/// Deletes one thread's rows; `false` when there was no such thread. `secure_delete` is on, so
/// the freed bytes are overwritten.
pub fn delete(data: &Path, ws: &str, id: &str) -> rusqlite::Result<bool> {
    let Some(mut c) = crate::activity::open_existing(data, ws)? else {
        return Ok(false);
    };
    let tx = c.transaction()?;
    tx.execute(
        "DELETE FROM ask_tool_call WHERE turn_id IN (SELECT id FROM ask_turn WHERE thread_id = ?1)",
        [id],
    )?;
    tx.execute(
        "DELETE FROM ask_context WHERE turn_id IN (SELECT id FROM ask_turn WHERE thread_id = ?1)",
        [id],
    )?;
    tx.execute("DELETE FROM ask_turn WHERE thread_id = ?1", [id])?;
    let n = tx.execute("DELETE FROM ask_thread WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(n > 0)
}

/// Forget: every Ask row goes (activity and jobs stay: they are SRV-13's), then the file is
/// vacuumed with `secure_delete` on and the WAL truncated.
pub fn forget(data: &Path, ws: &str) -> rusqlite::Result<()> {
    let Some(c) = crate::activity::open_existing(data, ws)? else {
        return Ok(());
    };
    c.execute_batch(
        "PRAGMA secure_delete = ON;
         DELETE FROM ask_tool_call; DELETE FROM ask_context; DELETE FROM ask_turn; DELETE FROM ask_thread;",
    )?;
    c.execute_batch("VACUUM;")?;
    c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

// ------------------------------------------------------------------ routes

#[derive(serde::Deserialize)]
pub struct ListParams {
    limit: Option<usize>,
    cursor: Option<String>,
}

fn internal(e: &dyn std::fmt::Display) -> Response {
    // The SQLite message names paths and statements: it goes to the log, never to the body.
    tracing::error!(error = %e, "ask history failed");
    error(&ApiError::new(
        ErrorCode::Internal,
        "Ask history couldn't be read or written",
        "the history file is busy or damaged",
        "try again; if it keeps failing run cartograph doctor",
    ))
}

fn no_workspace() -> Response {
    error(&ApiError::new(
        ErrorCode::NotFound,
        "no such workspace",
        "the workspace isn't registered here",
        "pick one from GET /api/v1/workspaces",
    ))
}

fn no_thread() -> Response {
    error(&ApiError::new(
        ErrorCode::NotFound,
        "no such thread",
        "it was never asked here, or it was forgotten",
        "pick one from GET …/ask/threads",
    ))
}

fn empty() -> Response {
    let mut res = Response::new(axum::body::Body::empty());
    *res.status_mut() = StatusCode::NO_CONTENT;
    res
}

async fn blocking<T: Send + 'static>(
    app: &Arc<App>,
    ws: &str,
    f: impl FnOnce(&Path, &str) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T, Response> {
    if !app.workspace_ids().iter().any(|w| w == ws) {
        return Err(no_workspace());
    }
    let (data, ws) = (app.data_dir.clone(), ws.to_owned());
    match tokio::task::spawn_blocking(move || f(&data, &ws)).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(internal(&e)),
        Err(e) => Err(internal(&e)),
    }
}

/// `GET /api/v1/w/{ws}/ask/threads`: newest first, [`PAGE`] at a time; the cursor is the number
/// of threads already sent.
pub async fn get_threads(
    State(app): State<Arc<App>>,
    UrlPath(ws): UrlPath<String>,
    q: Result<Query<ListParams>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(p)) = q else {
        return error(&ApiError::new(
            ErrorCode::BadRequest,
            "the query string is malformed",
            "limit is a number and cursor is the one the previous page gave",
            "leave both out for the first page",
        ));
    };
    let skip = p.cursor.and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
    let limit = p.limit.unwrap_or(PAGE).clamp(1, PAGE);
    match blocking(&app, &ws, move |d, w| list(d, w, skip, limit)).await {
        Ok((threads, more)) => {
            let next = more.then(|| (skip + threads.len()).to_string());
            let mut env = Envelope::new(0, threads);
            env.next_cursor = next;
            json_response(StatusCode::OK, &env)
        }
        Err(r) => r,
    }
}

/// `GET /api/v1/w/{ws}/ask/threads/{id}`.
pub async fn get_thread(
    State(app): State<Arc<App>>,
    UrlPath((ws, id)): UrlPath<(String, String)>,
) -> Response {
    match blocking(&app, &ws, move |d, w| get(d, w, &id)).await {
        Ok(Some(t)) => json_response(StatusCode::OK, &Envelope::new(0, t)),
        Ok(None) => no_thread(),
        Err(r) => r,
    }
}

/// `DELETE /api/v1/w/{ws}/ask/threads/{id}`: forget one thread.
pub async fn delete_thread(
    State(app): State<Arc<App>>,
    UrlPath((ws, id)): UrlPath<(String, String)>,
) -> Response {
    match blocking(&app, &ws, move |d, w| delete(d, w, &id)).await {
        Ok(true) => empty(),
        Ok(false) => no_thread(),
        Err(r) => r,
    }
}

/// `DELETE /api/v1/w/{ws}/ask/threads`: forget the workspace's Ask history.
pub async fn forget_all(
    State(app): State<Arc<App>>,
    UrlPath(ws): UrlPath<String>,
    body: axum::body::Bytes,
) -> Response {
    // The one write that takes no id and no body: anything sent with it is refused, never ignored
    // (closed schemas, HD-04), so a stray request body can't forget the history.
    if !body.is_empty() {
        return error(&ApiError::new(
            ErrorCode::BadRequest,
            "this request takes no body",
            "DELETE …/ask/threads forgets every thread and accepts no fields",
            "send it with an empty body",
        ));
    }
    match blocking(&app, &ws, forget).await {
        Ok(()) => empty(),
        Err(r) => r.into_response(),
    }
}

#[cfg(test)]
mod tests;
