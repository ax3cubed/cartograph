//! Branch overlays (IDX-24, B5): what a ref's own commits change in the links, held beside the
//! indexed branch instead of in a second index.
//!
//! An overlay is the ref's first-parent commits after its merge base with the indexed branch. The
//! replay is brought to the state at the base (from the head state by undoing the steps since, when
//! the base is near it and the snapshot is there, otherwise by an as-of scan of `file_version`),
//! then the ref's commits are applied in order. Each link that opens or closes in them is a row of
//! `overlay_interval`, in the overlay's own time (step 0 is the base, step n the nth commit):
//!
//! - a link the base lacks that the overlay has opens as a row with `mask = 0`;
//! - a link the base has that the overlay drops is a row with `mask = 1` (it hides main's link),
//!   which is how "the overlay rows win" (B5) is represented.
//!
//! So main as of `base_seq` plus the rows is the set of links of a from-scratch index of the ref.
//! Only the replay's links (kinds `import` and `package`) are overlaid: the cross-service passes
//! read whole histories and have no incremental form yet.
//!
//! The cost is about the diff: the rows of a branch are the links its commits opened and closed.
//! A ref that moves on the same base appends its new commits; a ref whose base moved, or whose
//! history was rewritten, is rebuilt. A sync drops the overlays whose ref is gone or merged
//! ([`reconcile`]), at the price of one row lookup when there are none.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use cartograph_core::Explain;
use cartograph_facts::FactCache;
use cartograph_facts::Replay;
use cartograph_facts::replay::{Change, Interval, Link};
use cartograph_git::{CommitStep, GitError, ObjectId, Repo};
use cartograph_parse::{BlobFacts, extractor_for};
use cartograph_store::rusqlite::{self, Connection, OptionalExtension, params};
use cartograph_store::writer::bump_generation;
use cartograph_store::{Index, StoreError};

use crate::extract::{Facts, extract};
use crate::sync::{
    SyncError, SyncOptions, Workspace, acquire, first_parent_chain, oid, peek_snapshot,
    rehydrate_at, sync,
};
use crate::timeline::namespaced;

/// A branch overlay: the `branch` row's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BranchId(pub i64);

/// Overlays kept per repository; past it the least recently used goes (proposed).
pub const MAX_OVERLAYS: i64 = 20;
/// The base is rebuilt from the head state by undoing steps when it is at most this many steps
/// before the watermark; further back, the tree as of the base is read from the index instead.
pub const UNDO_MAX_STEPS: i64 = 2_000;
/// A ref with more commits after its merge base than this isn't overlaid (proposed): that is a
/// history, not a branch.
pub const MAX_OVERLAY_COMMITS: usize = 10_000;
/// A ref is at most this many bytes (proposed).
const MAX_REF_BYTES: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum OverlayError {
    #[error("{0:?} can't be used as a ref")]
    BadRef(String),
    #[error("{0:?} isn't a repository of this workspace")]
    UnknownRepo(String),
    #[error("{0:?} doesn't name a commit in the repository")]
    NoRef(String),
    #[error("{0:?} is part of the indexed branch already")]
    Merged(String),
    #[error("{0:?} has no first-parent history in common with the indexed branch")]
    NoMergeBase(String),
    #[error("{0:?} has more than {MAX_OVERLAY_COMMITS} commits after its merge base")]
    TooLong(String),
    #[error("the merge base isn't in the index, even after a sync")]
    BaseNotIndexed,
    #[error("another process holds the writer lock")]
    Busy,
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error("can't write the index")]
    Sqlite(#[from] rusqlite::Error),
}

impl Explain for OverlayError {
    fn what(&self) -> String {
        match self {
            Self::Git(e) => e.what(),
            Self::Store(e) => e.what(),
            Self::Sync(e) => e.what(),
            _ => self.to_string(),
        }
    }
    fn why(&self) -> String {
        match self {
            Self::BadRef(_) => {
                "a ref is a branch, tag or commit name, with ~ and ^ after it: letters, digits, \
                 '.', '_', '-' and '/'"
                    .into()
            }
            Self::UnknownRepo(_) => "the workspace file lists the repositories".into(),
            Self::NoRef(_) => "no branch, tag or commit of that name exists there".into(),
            Self::Merged(_) => {
                "its commits are in the indexed branch, so there is no overlay".into()
            }
            Self::NoMergeBase(_) => "an overlay is the commits after the two histories meet".into(),
            Self::TooLong(_) => {
                "a branch overlay is meant for a pull request, not a history".into()
            }
            Self::BaseNotIndexed => "the index is behind or was rebuilt while this ran".into(),
            Self::Busy => "a sync or another overlay is writing".into(),
            Self::Git(e) => e.why(),
            Self::Store(e) => e.why(),
            Self::Sync(e) => e.why(),
            Self::Sqlite(e) => e.to_string(),
        }
    }
    fn action(&self) -> String {
        match self {
            Self::BadRef(_) | Self::NoRef(_) => "pass a branch name such as feature/x".into(),
            Self::UnknownRepo(_) => "pass a repository name from `cartograph status`".into(),
            Self::Merged(_) | Self::NoMergeBase(_) | Self::TooLong(_) => "pick another ref".into(),
            Self::BaseNotIndexed | Self::Busy => "cartograph index".into(),
            Self::Git(e) => e.action(),
            Self::Store(e) => e.action(),
            Self::Sync(e) => e.action(),
            Self::Sqlite(_) => "check the free disk space and the data folder's permissions".into(),
        }
    }
}

/// Whether `rev` may go to `rev-parse`: a name, then `~` and `^` steps. Everything else a rev can
/// say (`:/text` searches history, `@{n}` reads the reflog, `rev:path`, ranges) is refused, so a
/// ref from a request can't make the walk expensive or reach beyond a commit.
pub fn valid_ref(rev: &str) -> bool {
    !rev.is_empty()
        && rev.len() <= MAX_REF_BYTES
        && !rev.starts_with(['-', '/'])
        && !rev.contains("..")
        && rev.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-' | b'~' | b'^')
        })
}

/// One `branch` row.
struct Row {
    id: i64,
    head: Vec<u8>,
    base: Vec<u8>,
    base_seq: i64,
    steps: i64,
}

enum Attempt {
    Done(BranchId),
    /// The index must catch up first (it is missing, behind, or was left part way).
    NeedsSync,
}

/// The overlay of `rev` in repository `repo` of the workspace, made or brought up to date (IDX-24).
///
/// `rev` is resolved by `rev-parse` inside the repository, never by a shell. The merge base of
/// the ref and the indexed branch is looked for on the ref's first-parent chain; when it is past
/// the indexed commit the workspace is synced first.
pub fn overlay(
    ws: &Workspace,
    repo: &str,
    rev: &str,
    cache: &mut FactCache,
) -> Result<BranchId, OverlayError> {
    if !valid_ref(rev) {
        return Err(OverlayError::BadRef(
            rev.chars().take(MAX_REF_BYTES).collect(),
        ));
    }
    let Some(spec) = ws.repos.iter().find(|r| r.name == repo) else {
        return Err(OverlayError::UnknownRepo(repo.to_owned()));
    };
    let git = Repo::open(&spec.path)?;
    let head = match git.resolve(rev) {
        Ok(h) => h,
        Err(_) => {
            // A deleted ref has no overlay (IDX-24).
            forget(ws, repo, rev)?;
            return Err(OverlayError::NoRef(rev.to_owned()));
        }
    };
    for round in 0..2 {
        let Some(lock) = acquire(ws, true)? else {
            return Err(OverlayError::Busy);
        };
        match attempt(ws, repo, rev, &git, head, cache)? {
            Attempt::Done(id) => return Ok(id),
            Attempt::NeedsSync if round == 0 => {
                drop(lock);
                sync(
                    ws,
                    &SyncOptions {
                        wait: true,
                        ..SyncOptions::default()
                    },
                    cache,
                )?;
            }
            Attempt::NeedsSync => return Err(OverlayError::BaseNotIndexed),
        }
    }
    Err(OverlayError::BaseNotIndexed)
}

/// Drops the overlay of `rev`, if there is one.
fn forget(ws: &Workspace, repo: &str, rev: &str) -> Result<(), OverlayError> {
    if !ws.index_path().exists() {
        return Ok(());
    }
    let Some(_lock) = acquire(ws, true)? else {
        return Ok(());
    };
    let ix = Index::open_write(&ws.index_path())?;
    let id: Option<i64> = ix
        .conn
        .query_row(
            "SELECT b.id FROM branch b JOIN repo r ON r.id = b.repo WHERE r.name = ?1 AND b.ref = ?2",
            params![repo, rev],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = id {
        in_transaction(&ix.conn, |c| delete_branch(c, id))?;
    }
    Ok(())
}

fn in_transaction<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match f(conn).and_then(|v| bump_generation(conn).map(|()| v)) {
        Ok(v) => {
            conn.execute_batch("COMMIT")?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn delete_branch(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM overlay_interval WHERE branch = ?1", [id])?;
    conn.execute("DELETE FROM overlay_commit WHERE branch = ?1", [id])?;
    conn.execute("DELETE FROM branch WHERE id = ?1", [id])?;
    Ok(())
}

/// After a sync: drops the overlays whose ref no longer resolves, whose head is now part of the
/// indexed branch, or whose base is no longer a step of the index (IDX-24). `tips` is each synced
/// repository's id, handle and indexed tip. With no overlays this is one lookup.
pub(crate) fn reconcile(
    conn: &Connection,
    tips: &[(i64, &Repo, ObjectId)],
) -> rusqlite::Result<()> {
    let any: Option<i64> = conn
        .query_row("SELECT 1 FROM branch LIMIT 1", [], |r| r.get(0))
        .optional()?;
    if any.is_none() {
        return Ok(());
    }
    let rows: Vec<(i64, i64, String, Vec<u8>, i64)> = conn
        .prepare("SELECT id, repo, ref, base, base_seq FROM branch")?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    for (id, repo, rev, base, base_seq) in rows {
        let Some((_, git, tip)) = tips.iter().find(|t| t.0 == repo) else {
            continue;
        };
        let base_ok: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM commits WHERE seq = ?1 AND repo = ?2 AND sha = ?3",
                params![base_seq, repo, base],
                |r| r.get(0),
            )
            .optional()?;
        let live = valid_ref(&rev)
            && git
                .resolve(&rev)
                .is_ok_and(|h| !git.is_ancestor(h, *tip).unwrap_or(false));
        if base_ok.is_none() || !live {
            delete_branch(conn, id)?;
        }
    }
    Ok(())
}

/// The planning and the writing, under the writer lock.
fn attempt(
    ws: &Workspace,
    repo_name: &str,
    rev: &str,
    git: &Repo,
    head: ObjectId,
    cache: &mut FactCache,
) -> Result<Attempt, OverlayError> {
    let path = ws.index_path();
    if !path.exists() {
        return Ok(Attempt::NeedsSync);
    }
    let ix = Index::open_write(&path)?;
    let conn = &ix.conn;
    let meta = |k: &str| -> rusqlite::Result<Option<String>> {
        conn.query_row(
            "SELECT CAST(value AS TEXT) FROM meta WHERE key = ?1",
            [k],
            |r| r.get(0),
        )
        .optional()
    };
    if meta("state")?.as_deref() != Some("complete") {
        return Ok(Attempt::NeedsSync);
    }
    let spec = ws
        .repos
        .iter()
        .find(|r| r.name == repo_name)
        .expect("checked by the caller");
    let row: Option<(i64, Option<Vec<u8>>)> = conn
        .query_row(
            "SELECT id, indexed_commit FROM repo WHERE name = ?1 AND removed = 0",
            [repo_name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((repo_id, Some(indexed))) = row else {
        return Ok(Attempt::NeedsSync);
    };
    let existing: Option<Row> = conn
        .query_row(
            "SELECT id, head, base, base_seq, steps FROM branch WHERE repo = ?1 AND ref = ?2",
            params![repo_id, rev],
            |r| {
                Ok(Row {
                    id: r.get(0)?,
                    head: r.get(1)?,
                    base: r.get(2)?,
                    base_seq: r.get(3)?,
                    steps: r.get(4)?,
                })
            },
        )
        .optional()?;

    // The indexed branch's tip as git has it now, which may be ahead of the index.
    let main_tip = match &spec.branch {
        Some(b) => crate::freshness::branch_tip(git, b),
        None => git.head(),
    }?;
    if git.is_ancestor(head, main_tip)? {
        if let Some(r) = existing {
            in_transaction(conn, |c| delete_branch(c, r.id))?;
        }
        return Err(OverlayError::Merged(rev.to_owned()));
    }
    let chain: HashSet<ObjectId> = if oid(&indexed) == Some(main_tip) {
        conn.prepare("SELECT sha FROM commits WHERE repo = ?1")?
            .query_map([repo_id], |r| r.get::<_, Vec<u8>>(0))?
            .filter_map(|b| b.ok().and_then(|b| oid(&b)))
            .collect()
    } else {
        first_parent_chain(git, main_tip)?
    };
    // The merge base on the ref's first-parent chain: the first commit it shares with the indexed
    // branch's.
    let (after, base) = git.first_parent_until(head, |id| chain.contains(id))?;
    let Some(base) = base else {
        return Err(OverlayError::NoMergeBase(rev.to_owned()));
    };
    if after.len() > MAX_OVERLAY_COMMITS {
        return Err(OverlayError::TooLong(rev.to_owned()));
    }
    let base_seq: Option<i64> = conn
        .query_row(
            "SELECT seq FROM commits WHERE repo = ?1 AND sha = ?2",
            params![repo_id, base.as_bytes()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(base_seq) = base_seq else {
        return Ok(Attempt::NeedsSync);
    };
    // Oldest first.
    let shas: Vec<ObjectId> = after.into_iter().rev().collect();

    let used: i64 = conn.query_row("SELECT coalesce(max(used), 0) + 1 FROM branch", [], |r| {
        r.get(0)
    })?;
    // What of an existing overlay still holds: the same head (nothing to do), the same base with
    // the old head on the new chain (append), or neither (rebuild).
    let same_base = |r: &Row| r.base == base.as_bytes() && r.base_seq == base_seq;
    let mode = match &existing {
        Some(r) if same_base(r) && r.head == head.as_bytes() => {
            conn.execute(
                "UPDATE branch SET used = ?2 WHERE id = ?1",
                params![r.id, used],
            )?;
            return Ok(Attempt::Done(BranchId(r.id)));
        }
        Some(r)
            if same_base(r)
                && r.steps >= 1
                && usize::try_from(r.steps).is_ok_and(|n| {
                    n < shas.len() && shas.get(n - 1).is_some_and(|s| s.as_bytes() == r.head)
                }) =>
        {
            Mode::Append(r.id, r.steps)
        }
        Some(r) => Mode::Rebuild(r.id),
        None => Mode::Create,
    };

    let prefixed = meta("repo_prefix")?.is_some_and(|v| v != "0");
    let prefix = prefixed.then_some(spec.name.as_str());
    let watermark: i64 = meta("watermark_seq")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(-1);

    let mut facts = Facts::new();
    let mut replay = state_at(ws, conn, &mut facts, base_seq, watermark)?;

    // The ref's commits, with their facts from the shared cache.
    let globs: Vec<String> = ws.contracts.iter().map(|c| c.path.clone()).collect();
    let keep = |p: &str| spec.keeps_with(&ws.exclude, &globs, p);
    let steps: Vec<CommitStep> = git
        .walk_first_parent(Some(base), head, keep)?
        .collect::<Result<_, _>>()?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(crate::default_workers())
        .build()
        .expect("a thread pool");
    extract(
        git,
        steps
            .iter()
            .flat_map(|s| &s.changes)
            .filter_map(|c| Some((c.new?, extractor_for(&c.path)?.1))),
        cache,
        &pool,
        &mut facts,
    )?;
    let mut closed: Vec<Interval> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let changes: Vec<Change> = step
            .changes
            .iter()
            .map(|c| {
                let f = c.new.and_then(|o| {
                    let kind = extractor_for(&c.path)?.1;
                    facts.get(&(o, kind)).map(Arc::clone)
                });
                (namespaced(prefix, &c.path), f)
            })
            .collect();
        replay.apply(&changes, i as u64 + 1);
        closed.append(&mut replay.closed);
        replay.opened.clear();
        replay.unresolved_opened.clear();
        replay.unresolved_closed.clear();
    }
    let open: Vec<(Link, u64)> = replay.open().map(|(l, s)| (l.clone(), s)).collect();
    let rows = overlay_rows(closed, open);
    drop((replay, facts));

    in_transaction(conn, |c| {
        let (id, written) = match mode {
            Mode::Create => {
                c.execute(
                    "INSERT INTO branch (repo, ref, head, base, base_seq, steps, used)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        repo_id,
                        rev,
                        head.as_bytes(),
                        base.as_bytes(),
                        base_seq,
                        steps.len() as i64,
                        used
                    ],
                )?;
                (c.last_insert_rowid(), 0)
            }
            Mode::Rebuild(id) => {
                c.execute("DELETE FROM overlay_interval WHERE branch = ?1", [id])?;
                c.execute("DELETE FROM overlay_commit WHERE branch = ?1", [id])?;
                c.execute(
                    "UPDATE branch SET head = ?2, base = ?3, base_seq = ?4, steps = ?5, used = ?6
                     WHERE id = ?1",
                    params![
                        id,
                        head.as_bytes(),
                        base.as_bytes(),
                        base_seq,
                        steps.len() as i64,
                        used
                    ],
                )?;
                (id, 0)
            }
            Mode::Append(id, old) => {
                c.execute(
                    "UPDATE branch SET head = ?2, steps = ?3, used = ?4 WHERE id = ?1",
                    params![id, head.as_bytes(), steps.len() as i64, used],
                )?;
                (id, old as u64)
            }
        };
        for (i, s) in steps.iter().enumerate().skip(written as usize) {
            c.prepare_cached(
                "INSERT INTO overlay_commit (branch, n, sha, time, author, summary)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                id,
                i as i64 + 1,
                s.sha.as_bytes(),
                s.time,
                s.author,
                cartograph_core::secrets::mask(&s.summary)
            ])?;
        }
        write_rows(c, id, base_seq, written, &rows)?;
        // The least recently used goes past the cap.
        loop {
            let n: i64 = c.query_row(
                "SELECT count(*) FROM branch WHERE repo = ?1",
                [repo_id],
                |r| r.get(0),
            )?;
            if n <= MAX_OVERLAYS {
                break;
            }
            let oldest: i64 = c.query_row(
                "SELECT id FROM branch WHERE repo = ?1 AND id != ?2 ORDER BY used LIMIT 1",
                params![repo_id, id],
                |r| r.get(0),
            )?;
            delete_branch(c, oldest)?;
        }
        Ok(BranchId(id))
    })
    .map(Attempt::Done)
    .map_err(Into::into)
}

enum Mode {
    Create,
    /// The overlay's row id and the commits it already holds.
    Append(i64, i64),
    Rebuild(i64),
}

/// One link's presence in the overlay's time, as a row: opens it (`mask` false) or hides main's
/// link (`mask` true) during `[from, to)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OverlayRow {
    link: Link,
    mask: bool,
    from: u64,
    to: Option<u64>,
}

/// The rows for the presences of each link: a link that was there at step 0 is main's, and its
/// gaps are masks; a link first there later opens by rows of its own.
fn overlay_rows(closed: Vec<Interval>, open: Vec<(Link, u64)>) -> Vec<OverlayRow> {
    let mut by_link: BTreeMap<Link, Vec<(u64, Option<u64>)>> = BTreeMap::new();
    for i in closed {
        by_link
            .entry(i.link)
            .or_default()
            .push((i.from, Some(i.to)));
    }
    for (l, from) in open {
        by_link.entry(l).or_default().push((from, None));
    }
    let mut rows = Vec::new();
    for (link, mut presences) in by_link {
        presences.sort_unstable();
        let mut it = presences.into_iter();
        let Some(first) = it.next() else { continue };
        if first.0 == 0 {
            // Main's link: absent from where it closed until it comes back.
            let mut gap = first.1;
            for (from, to) in it {
                if let Some(g) = gap {
                    rows.push(OverlayRow {
                        link: link.clone(),
                        mask: true,
                        from: g,
                        to: Some(from),
                    });
                }
                gap = to;
            }
            if let Some(g) = gap {
                rows.push(OverlayRow {
                    link,
                    mask: true,
                    from: g,
                    to: None,
                });
            }
        } else {
            for (from, to) in std::iter::once(first).chain(it) {
                rows.push(OverlayRow {
                    link: link.clone(),
                    mask: false,
                    from,
                    to,
                });
            }
        }
    }
    rows.sort();
    rows
}

/// Writes the rows of the commits after the first `written`: rows that start later are new, rows
/// that started before and end later were open and get their end.
fn write_rows(
    c: &Connection,
    branch: i64,
    base_seq: i64,
    written: u64,
    rows: &[OverlayRow],
) -> rusqlite::Result<()> {
    for r in rows {
        let (kind, src, dst) = (r.link.0.as_str(), &r.link.1, &r.link.2);
        if r.from > written {
            let link = if r.mask {
                main_link(c, base_seq, kind, src, dst)?
            } else {
                None
            };
            c.prepare_cached(
                "INSERT INTO overlay_interval (branch, kind, src, dst, link, mask, from_n, to_n)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                branch,
                kind,
                src,
                dst,
                link,
                r.mask,
                r.from as i64,
                r.to.map(|t| t as i64)
            ])?;
        } else if let Some(to) = r.to.filter(|t| *t > written) {
            c.prepare_cached(
                "UPDATE overlay_interval SET to_n = ?7
                 WHERE branch = ?1 AND kind = ?2 AND src = ?3 AND dst = ?4 AND mask = ?5
                   AND from_n = ?6",
            )?
            .execute(params![
                branch,
                kind,
                src,
                dst,
                r.mask,
                r.from as i64,
                to as i64
            ])?;
        }
    }
    Ok(())
}

/// Main's link of that kind between the files (or package folders) at those paths as of
/// `base_seq`, if the index has one.
fn main_link(
    c: &Connection,
    base_seq: i64,
    kind: &str,
    src: &str,
    dst: &str,
) -> rusqlite::Result<Option<i64>> {
    let node = |path: &str| -> rusqlite::Result<Option<i64>> {
        match path.strip_suffix('/') {
            Some(dir) => c
                .query_row(
                    "SELECT id FROM node WHERE key = ?1",
                    [format!("module:{dir}")],
                    |r| r.get(0),
                )
                .optional(),
            None => c
                .query_row(
                    "SELECT n.id FROM file_path fp JOIN node n ON n.file = fp.file AND n.kind = 'file'
                     WHERE fp.path = ?1 AND fp.from_seq <= ?2
                       AND (fp.to_seq IS NULL OR fp.to_seq > ?2)",
                    params![path, base_seq],
                    |r| r.get(0),
                )
                .optional(),
        }
    };
    let (Some(s), Some(d)) = (node(src)?, node(dst)?) else {
        return Ok(None);
    };
    c.query_row(
        "SELECT id FROM link WHERE kind = ?1 AND src = ?2 AND dst = ?3",
        params![kind, s, d],
        |r| r.get(0),
    )
    .optional()
}

/// The replay at `base_seq`, with every link open from step 0 and no event left to drain.
///
/// Near the watermark and with the sync's snapshot at hand, the replay is the one at the watermark
/// with the steps since undone: the files they changed go back to their versions at the base, in
/// one step. Otherwise the tree as of the base is read from the index by range and resolved.
fn state_at(
    ws: &Workspace,
    conn: &Connection,
    facts: &mut Facts,
    base_seq: i64,
    watermark: i64,
) -> Result<Replay, OverlayError> {
    let near = watermark - base_seq <= UNDO_MAX_STEPS;
    if near
        && let Some((at, body)) = peek_snapshot(ws, conn)?
        && at == watermark
    {
        let tree = rehydrate_at(conn, facts, None)?;
        if let Some(mut replay) = Replay::restore(&tree, 0, &body) {
            if base_seq != watermark {
                let undo = undo_changes(conn, facts, base_seq)?;
                replay.apply(&undo, 0);
                replay.clear_events();
            }
            return Ok(replay);
        }
        facts.clear();
    }
    let tree = rehydrate_at(conn, facts, Some(base_seq))?;
    let mut replay = Replay::default();
    replay.apply(&tree, 0);
    replay.clear_events();
    Ok(replay)
}

/// What takes the tree at the watermark back to the tree at `base_seq`: for every file lineage
/// that changed since, its path and facts at the base, or none where it wasn't there.
fn undo_changes(
    conn: &Connection,
    facts: &mut Facts,
    base_seq: i64,
) -> rusqlite::Result<Vec<Change>> {
    let touched = "WITH touched AS (
         SELECT file FROM file_version WHERE from_seq > ?1 OR to_seq > ?1
         UNION SELECT file FROM file_path WHERE from_seq > ?1 OR to_seq > ?1)";
    let mut target: BTreeMap<String, Option<Arc<BlobFacts>>> = BTreeMap::new();
    // Where the changed files are now: those paths are gone at the base unless a base row says so.
    let mut st = conn.prepare(&format!(
        "{touched} SELECT fp.path FROM touched t
         JOIN file_path fp ON fp.file = t.file AND fp.to_seq IS NULL
         JOIN file_version fv ON fv.file = t.file AND fv.to_seq IS NULL"
    ))?;
    let mut rows = st.query([base_seq])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(0)?;
        if extractor_for(&path).is_some() {
            target.insert(path, None);
        }
    }
    let mut st = conn.prepare(&format!(
        "{touched} SELECT fp.path, fv.blob FROM touched t
         JOIN file_path fp ON fp.file = t.file AND fp.from_seq <= ?1
           AND (fp.to_seq IS NULL OR fp.to_seq > ?1)
         JOIN file_version fv ON fv.file = t.file AND fv.from_seq <= ?1
           AND (fv.to_seq IS NULL OR fv.to_seq > ?1)"
    ))?;
    let mut rows = st.query([base_seq])?;
    let mut fact_of = conn.prepare(
        "SELECT pl.payload FROM fact f JOIN extractor e ON e.id = f.extractor
         JOIN fact_payload pl ON pl.id = f.payload_id WHERE f.blob = ?1 AND e.name = ?2",
    )?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(0)?;
        let Some((_, kind)) = extractor_for(&path) else {
            continue;
        };
        let Some(o) = oid(r.get_ref(1)?.as_blob()?) else {
            continue;
        };
        let f = match facts.get(&(o, kind)) {
            Some(f) => Arc::clone(f),
            None => {
                let payload: Option<Vec<u8>> = fact_of
                    .query_row(params![o.as_bytes(), kind], |r| r.get(0))
                    .optional()?;
                let Some(f) = payload.as_deref().and_then(BlobFacts::decode) else {
                    continue;
                };
                let f = Arc::new(f);
                facts.insert((o, kind), Arc::clone(&f));
                f
            }
        };
        target.insert(path, Some(f));
    }
    Ok(target.into_iter().collect())
}
