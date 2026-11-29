//! The working tree's facts (IDX-24): which links the uncommitted source files would open and
//! close on top of HEAD's state, computed in memory and written nowhere.
//!
//! This is the only place the indexer reads checked-out files, so it is the one place a path can be
//! made to point outside the repository. Every read goes through [`read_confined`]: the path is
//! relative, free of `..`, and no component of it, nor the file, is a symlink (symlinks are never
//! followed, even to a target inside the repository); the file is a regular file of at most
//! [`MAX_FILE_BYTES`], is opened without waiting on special files, and is the one that was seen.
//! At most [`MAX_FILES`] files are read per call.
//!
//! The index is opened read-only, the fact cache is only read, and the replay lives in memory.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use bstr::BStr;
use cartograph_core::Explain;
use cartograph_facts::replay::Change;
use cartograph_facts::{FactCache, Replay};
use cartograph_git::{GitError, ObjectId, Repo};
use cartograph_parse::{BlobFacts, SkipReason, extractor_for};
use cartograph_store::rusqlite::{self, OptionalExtension};
use cartograph_store::{Index, State, StoreError};
use gix_ignore::glob::pattern::Case;
use gix_ignore::search::Ignore;

use crate::extract::{Facts, extractor_of};
use crate::sync::{Workspace, oid, peek_snapshot, rehydrate_at};
use crate::timeline::namespaced;

/// A file bigger than this is not read (IDX-24).
pub const MAX_FILE_BYTES: u64 = 1_000_000;
/// At most this many files are read in one call (IDX-24, proposed).
pub const MAX_FILES: usize = 5_000;
/// Folders deeper than this are not entered.
const MAX_DEPTH: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("{0:?} isn't a repository of this workspace")]
    UnknownRepo(String),
    #[error("{0:?} has no working tree")]
    Bare(String),
    #[error("the workspace has no index to compare with")]
    NoIndex,
    #[error("the index is at {indexed}, not at HEAD ({head})")]
    IndexBehind { indexed: String, head: String },
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("can't read the index")]
    Sqlite(#[from] rusqlite::Error),
    #[error("can't read the repository folder")]
    Io(#[from] std::io::Error),
}

impl Explain for WorktreeError {
    fn what(&self) -> String {
        match self {
            Self::Git(e) => e.what(),
            Self::Store(e) => e.what(),
            _ => self.to_string(),
        }
    }
    fn why(&self) -> String {
        match self {
            Self::UnknownRepo(_) => "the workspace file lists the repositories".into(),
            Self::Bare(_) => "a bare repository has no files checked out".into(),
            Self::NoIndex => "nothing was indexed yet".into(),
            Self::IndexBehind { .. } => {
                "the working tree's changes are applied on the state at HEAD".into()
            }
            Self::Git(e) => e.why(),
            Self::Store(e) => e.why(),
            Self::Sqlite(e) => e.to_string(),
            Self::Io(e) => e.to_string(),
        }
    }
    fn action(&self) -> String {
        match self {
            Self::UnknownRepo(_) => "pass a repository name from `cartograph status`".into(),
            Self::Bare(_) => "use a ref instead".into(),
            Self::NoIndex | Self::IndexBehind { .. } => "cartograph index".into(),
            Self::Git(e) => e.action(),
            Self::Store(e) => e.action(),
            Self::Sqlite(_) | Self::Io(_) => "check the folder's permissions".into(),
        }
    }
}

/// What a read of one working-tree path came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Read {
    Bytes(Vec<u8>),
    /// Nothing there.
    Missing,
    /// Over [`MAX_FILE_BYTES`].
    TooLarge,
    /// A symlink (the path, or a folder on it), a folder, a socket or another special file.
    NotRegular,
    /// The path is not a plain relative path inside the root, or it resolves outside it.
    Outside,
}

/// Reads `rel`, a `/`-separated path relative to `root`, which must be canonical. Never follows a
/// symlink and never reads outside `root` (see the module's rules).
pub fn read_confined(root: &Path, rel: &str) -> std::io::Result<Read> {
    let Some(path) = confined(root, rel) else {
        return Ok(Read::Outside);
    };
    // Each component is looked at without following it: a symlink anywhere on the way ends the
    // read, so the path can only name what is under the root.
    let mut cur = root.to_owned();
    let mut last = None;
    for c in path.strip_prefix(root).expect("built from it").components() {
        cur.push(c);
        last = match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Ok(Read::NotRegular),
            Ok(m) => Some(m),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
            // A file where a folder is expected.
            Err(e) if e.raw_os_error() == Some(20) => return Ok(Read::Missing),
            Err(e) => return Err(e),
        };
    }
    let Some(seen) = last else {
        return Ok(Read::Outside);
    };
    if !seen.is_file() {
        return Ok(Read::NotRegular);
    }
    if seen.len() > MAX_FILE_BYTES {
        return Ok(Read::TooLarge);
    }
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
        Err(e) => return Err(e),
    };
    // What was opened is what was looked at, and it is still under the root: a folder swapped for a
    // symlink between the looks and the open lands outside and is refused.
    let opened = file.metadata()?;
    if !opened.is_file() || !same_file(&seen, &opened) {
        return Ok(Read::NotRegular);
    }
    match std::fs::canonicalize(&path) {
        Ok(c) if c.starts_with(root) => {}
        Ok(_) => return Ok(Read::Outside),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
        Err(e) => return Err(e),
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Ok(Read::TooLarge);
    }
    Ok(Read::Bytes(bytes))
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len()
}

/// `root` joined with `rel`, when `rel` is a non-empty `/`-separated run of plain names.
fn confined(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains(['\0', '\\']) || rel.starts_with('/') {
        return None;
    }
    let mut out = root.to_owned();
    for seg in rel.split('/') {
        let mut parts = Path::new(seg).components();
        match (parts.next(), parts.next()) {
            (Some(Component::Normal(n)), None) if n == seg => out.push(n),
            _ => return None,
        }
    }
    Some(out)
}

/// A link a working-tree change opens or closes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeltaLink {
    /// `import` or `package`.
    pub kind: String,
    /// Paths as the index names them (with the repository's name first in a workspace of several).
    pub src: String,
    pub dst: String,
}

/// How a file of the working tree differs from HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileState {
    Modified,
    Untracked,
    Deleted,
}

/// The links a dirty working tree opens and closes on top of HEAD (IDX-24).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    pub opened: Vec<DeltaLink>,
    pub closed: Vec<DeltaLink>,
    /// The source files that differ from HEAD, repository-relative, sorted by path.
    pub files: Vec<(String, FileState)>,
    /// How many files were read.
    pub read: usize,
    /// More than [`MAX_FILES`] files had to be read: those past the cap, in path order, are not in
    /// the delta.
    pub capped: bool,
}

/// What the uncommitted source files of repository `repo` of the workspace open and close in the
/// links, applied as one step on the state at HEAD. The index is at HEAD (else
/// [`WorktreeError::IndexBehind`]). Nothing is written: the index is opened read-only and `cache`
/// is only read.
pub fn working_tree_delta(
    ws: &Workspace,
    repo: &str,
    cache: &FactCache,
) -> Result<Delta, WorktreeError> {
    let Some(spec) = ws.repos.iter().find(|r| r.name == repo) else {
        return Err(WorktreeError::UnknownRepo(repo.to_owned()));
    };
    let git = Repo::open(&spec.path)?;
    if git.is_bare() {
        return Err(WorktreeError::Bare(repo.to_owned()));
    }
    let root = std::fs::canonicalize(&spec.path)?;
    let path = ws.index_path();
    if !path.exists() {
        return Err(WorktreeError::NoIndex);
    }
    let ix = Index::open_read(&path)?;
    if ix.state != State::Current {
        return Err(WorktreeError::NoIndex);
    }
    let conn = &ix.conn;
    let row: Option<(i64, Option<Vec<u8>>)> = conn
        .query_row(
            "SELECT id, indexed_commit FROM repo WHERE name = ?1 AND removed = 0",
            [repo],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((repo_id, Some(indexed))) = row else {
        return Err(WorktreeError::NoIndex);
    };
    let head = git.head()?;
    if oid(&indexed) != Some(head) {
        return Err(WorktreeError::IndexBehind {
            indexed: oid(&indexed).map_or_else(String::new, |o| o.to_hex().to_string()),
            head: head.to_hex().to_string(),
        });
    }
    let meta = |k: &str| -> rusqlite::Result<Option<String>> {
        conn.query_row(
            "SELECT CAST(value AS TEXT) FROM meta WHERE key = ?1",
            [k],
            |r| r.get(0),
        )
        .optional()
    };
    let prefixed = meta("repo_prefix")?.is_some_and(|v| v != "0");
    let prefix = prefixed.then_some(spec.name.as_str());
    let watermark: i64 = meta("watermark_seq")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(-1);

    // The files HEAD has, with their blobs, as the index holds them.
    let mut tracked: HashMap<String, ObjectId> = HashMap::new();
    let mut st = conn.prepare(
        "SELECT fp.path, fv.blob FROM file_path fp JOIN file f ON f.id = fp.file
         JOIN file_version fv ON fv.file = fp.file AND fv.to_seq IS NULL
         WHERE f.repo = ?1 AND fp.to_seq IS NULL",
    )?;
    let mut rows = st.query([repo_id])?;
    while let Some(r) = rows.next()? {
        let p: String = r.get(0)?;
        let rel = match prefix {
            Some(pre) => match p.strip_prefix(pre).and_then(|x| x.strip_prefix('/')) {
                Some(x) => x.to_owned(),
                None => continue,
            },
            None => p,
        };
        if let Some(o) = oid(&r.get::<_, Vec<u8>>(1)?) {
            tracked.insert(rel, o);
        }
    }
    drop(rows);
    drop(st);

    let globs: Vec<String> = ws.contracts.iter().map(|c| c.path.clone()).collect();
    let keeps = |p: &str| spec.keeps_with(&ws.exclude, &globs, p);

    let mut delta = Delta::default();
    let mut changes: Vec<Dirty> = Vec::new();
    let mut budget = MAX_FILES;
    // The tracked files first: each is looked at by path, never found by a walk, so an ignore
    // rule can't hide a change to a file git tracks.
    let mut paths: Vec<&String> = tracked.keys().filter(|p| keeps(p)).collect();
    paths.sort();
    for p in paths {
        if budget == 0 {
            delta.capped = true;
            break;
        }
        budget -= 1;
        delta.read += 1;
        match read_confined(&root, p)? {
            Read::Bytes(b) => {
                let id = git.blob_id(&b)?;
                if id != tracked[p] {
                    changes.push(Dirty::new(p.clone(), FileState::Modified, Some((b, id))));
                }
            }
            Read::Missing | Read::NotRegular => {
                changes.push(Dirty::new(p.clone(), FileState::Deleted, None));
            }
            // Too large to read, or not ours to read: HEAD's version stands.
            Read::TooLarge | Read::Outside => {}
        }
    }
    // The untracked ones: a walk that skips what .gitignore ignores.
    if !delta.capped {
        let found = walk(&root, &keeps, &|p| tracked.contains_key(p), &mut budget)?;
        delta.capped = found.capped;
        for p in found.files {
            delta.read += 1;
            if let Read::Bytes(b) = read_confined(&root, &p)? {
                let id = git.blob_id(&b)?;
                changes.push(Dirty::new(p, FileState::Untracked, Some((b, id))));
            }
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));

    // Facts in memory: from the cache when the content is a blob it has seen, else parsed here.
    let mut virtual_step: Vec<Change> = Vec::new();
    for Dirty {
        path: p,
        state,
        content,
    } in &changes
    {
        delta.files.push((p.clone(), *state));
        let Some((_, kind)) = extractor_for(p) else {
            continue;
        };
        let facts = match content {
            Some((b, id)) => {
                let ex = extractor_of(kind);
                Some(Arc::new(
                    cache
                        .get(id.as_bytes(), kind, ex.version())
                        .unwrap_or_else(|| {
                            if b.len() as u64 > ex.max_bytes(kind) {
                                BlobFacts::Skipped(SkipReason::TooLarge)
                            } else {
                                ex.extract(kind, b)
                            }
                        }),
                ))
            }
            _ => None,
        };
        virtual_step.push((namespaced(prefix, p), facts));
    }

    // HEAD's state, then the one step.
    let mut facts = Facts::new();
    let tree = rehydrate_at(conn, &mut facts, None)?;
    let restored = peek_snapshot(ws, conn)?
        .filter(|(at, _)| *at == watermark)
        .and_then(|(_, body)| Replay::restore(&tree, 0, &body));
    let mut replay = restored.unwrap_or_else(|| {
        let mut r = Replay::default();
        r.apply(&tree, 0);
        r
    });
    replay.clear_events();
    replay.apply(&virtual_step, 1);
    let link = |l: &cartograph_facts::replay::Link| DeltaLink {
        kind: l.0.as_str().to_owned(),
        src: l.1.clone(),
        dst: l.2.clone(),
    };
    delta.opened = replay.opened.iter().map(|(l, _)| link(l)).collect();
    delta.closed = replay.closed.iter().map(|i| link(&i.link)).collect();
    delta.opened.sort();
    delta.closed.sort();
    Ok(delta)
}

/// A file that differs from HEAD, with its content and git's id for it (none when deleted).
struct Dirty {
    path: String,
    state: FileState,
    content: Option<(Vec<u8>, ObjectId)>,
}

impl Dirty {
    fn new(path: String, state: FileState, content: Option<(Vec<u8>, ObjectId)>) -> Self {
        Self {
            path,
            state,
            content,
        }
    }
}

struct Found {
    files: Vec<String>,
    capped: bool,
}

/// The untracked files `keeps` accepts under `root`, in path order, honoring `.gitignore` files
/// (in each folder, and `.git/info/exclude`). Symlinks and `.git` are skipped, never entered.
/// Takes at most `budget` of them.
fn walk(
    root: &Path,
    keeps: &dyn Fn(&str) -> bool,
    is_tracked: &dyn Fn(&str) -> bool,
    budget: &mut usize,
) -> std::io::Result<Found> {
    let mut search = gix_ignore::Search::default();
    if let Read::Bytes(b) = read_confined(root, ".git/info/exclude")? {
        let _ =
            search.add_patterns_buffer(&b, root.join(".git/info/exclude"), None, Ignore::default());
    }
    let ignored = |search: &gix_ignore::Search, rel: &str, dir: bool| {
        search
            .pattern_matching_relative_path(BStr::new(rel), Some(dir), Case::Sensitive)
            .is_some_and(|m| !m.pattern.is_negative())
    };
    let mut out = Found {
        files: Vec::new(),
        capped: false,
    };
    // Folders still to look at, as relative paths, the next one last.
    let mut todo: Vec<(String, usize)> = vec![(String::new(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        let at = if dir.is_empty() {
            root.to_owned()
        } else {
            match confined(root, &dir) {
                Some(p) => p,
                None => continue,
            }
        };
        let gitignore = if dir.is_empty() {
            ".gitignore".to_owned()
        } else {
            format!("{dir}/.gitignore")
        };
        if let Read::Bytes(b) = read_confined(root, &gitignore)? {
            let _ = search.add_patterns_buffer(
                &b,
                root.join(&gitignore),
                Some(root),
                Ignore::default(),
            );
        }
        let Ok(rd) = std::fs::read_dir(&at) else {
            continue;
        };
        let mut entries: Vec<(String, std::fs::FileType)> = rd
            .filter_map(Result::ok)
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.file_type().ok()?)))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut subdirs = Vec::new();
        for (name, ty) in entries {
            // Symlinks are never followed or read; `.git` is git's own.
            if ty.is_symlink() || name == ".git" {
                continue;
            }
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            if ty.is_dir() {
                if depth < MAX_DEPTH
                    && !matches!(
                        name.as_str(),
                        "node_modules" | "dist" | "build" | "vendor" | ".next"
                    )
                    && !ignored(&search, &rel, true)
                {
                    subdirs.push((rel, depth + 1));
                }
            } else if ty.is_file()
                && keeps(&rel)
                && !is_tracked(&rel)
                && !ignored(&search, &rel, false)
            {
                if *budget == 0 {
                    out.capped = true;
                    return Ok(out);
                }
                *budget -= 1;
                out.files.push(rel);
            }
        }
        // Next in name order.
        todo.extend(subdirs.into_iter().rev());
    }
    out.files.sort();
    Ok(out)
}

/// Whether `path` stays under `root` by name alone (no `..`, no root, no prefix): a test hook for
/// the path rules, which [`read_confined`] applies.
#[doc(hidden)]
pub fn is_plain_relative(root: &Path, rel: &str) -> bool {
    confined(root, rel).is_some()
}
