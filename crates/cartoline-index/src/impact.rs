//! What `impact` needs from the workspace's repositories (XS-21): paths made safe, a ref turned
//! into the files it changes, the working tree turned into the files that differ from HEAD.
//!
//! The query layer reads the index only, so everything that touches a repository is done here and
//! handed on as `repo:path` names.
//!
//! - A path is normalised by name alone (`.`, `..` and doubled slashes resolved, a path that
//!   climbs out refused). An absolute path must lie inside a registered repository and is made
//!   relative to it; nothing is read from disk, so a symlink can't redirect it.
//! - A ref is resolved with `gix` in each repository, never by a shell, and only a plain name with
//!   `~` and `^` steps is accepted ([`valid_ref`]). A ref beyond the indexed branch gets an
//!   overlay (IDX-24) and its files are those its commits change; a ref already on the indexed
//!   branch names a commit, whose files the index knows.
//! - The working tree is read by [`working_tree_delta`], which writes nothing.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use cartoline_core::Explain;
use cartoline_facts::FactCache;
use cartoline_git::Repo;
use cartoline_parse::extractor_for;
use cartoline_store::rusqlite::{OptionalExtension, params};
use cartoline_store::{Index, StoreError};

use crate::overlay::{BranchId, OverlayError, overlay, valid_ref};
use crate::sync::{Workspace, oid};
use crate::worktree::{WorktreeError, working_tree_delta};

/// Paths one request names.
const MAX_PATHS: usize = 1_000;

#[derive(Debug, thiserror::Error)]
pub enum ImpactError {
    #[error("{0:?} can't be used as a path")]
    BadPath(String),
    #[error("{0:?} is outside every repository of this workspace")]
    Outside(String),
    #[error("more than {MAX_PATHS} paths")]
    TooMany,
    #[error(transparent)]
    Overlay(#[from] OverlayError),
    #[error(transparent)]
    Worktree(#[from] WorktreeError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("can't read the index")]
    Sqlite(#[from] cartoline_store::rusqlite::Error),
}

impl Explain for ImpactError {
    fn what(&self) -> String {
        match self {
            Self::Overlay(e) => e.what(),
            Self::Worktree(e) => e.what(),
            Self::Store(e) => e.what(),
            _ => self.to_string(),
        }
    }
    fn why(&self) -> String {
        match self {
            Self::BadPath(_) => {
                "a path is text without control characters, and stays inside its repository".into()
            }
            Self::Outside(_) => "impact reads only the repositories the workspace registers".into(),
            Self::TooMany => "one request names at most 1,000 paths".into(),
            Self::Overlay(e) => e.why(),
            Self::Worktree(e) => e.why(),
            Self::Store(e) => e.why(),
            Self::Sqlite(e) => e.to_string(),
        }
    }
    fn action(&self) -> String {
        match self {
            Self::BadPath(_) | Self::Outside(_) => {
                "pass paths relative to a repository, or absolute paths inside one".into()
            }
            Self::TooMany => "pass the paths you changed, or use since".into(),
            Self::Overlay(e) => e.action(),
            Self::Worktree(e) => e.action(),
            Self::Store(e) => e.action(),
            Self::Sqlite(_) => "check the data folder's permissions".into(),
        }
    }
}

/// Resolves `.` and `..` by name. None when the path climbs above its start.
fn lexical(path: &Path) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(n) => out.push(n.to_str()?.to_owned()),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                out.pop()?;
            }
            Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// The paths of a request, made safe. A node id (`n12`), a `repo:path` and a bare name pass as
/// written, once checked for control characters. A relative path is normalised and may not climb
/// out. An absolute path must lie inside a registered repository and becomes `repo:relative`.
pub fn normalise_paths(ws: &Workspace, paths: &[String]) -> Result<Vec<String>, ImpactError> {
    if paths.len() > MAX_PATHS {
        return Err(ImpactError::TooMany);
    }
    let roots: Vec<(String, PathBuf)> = ws
        .repos
        .iter()
        .filter_map(|r| Some((r.name.clone(), std::fs::canonicalize(&r.path).ok()?)))
        .collect();
    let mut out = Vec::new();
    for p in paths {
        if p.is_empty() || p.len() > 1024 || p.chars().any(char::is_control) {
            return Err(ImpactError::BadPath(p.chars().take(100).collect()));
        }
        let is_id = p.strip_prefix('n').is_some_and(|d| {
            !d.is_empty() && d.len() <= 18 && d.bytes().all(|b| b.is_ascii_digit())
        });
        // A Windows drive or UNC prefix (`C:\x`, `\\?\C:\x`) makes it a path, not `repo:path`.
        let prefixed = matches!(Path::new(p).components().next(), Some(Component::Prefix(_)));
        if is_id || (p.contains(':') && !p.starts_with('/') && !prefixed) {
            // `repo:path` still must not climb.
            if let Some((_, rest)) = p.split_once(':')
                && rest.split('/').any(|s| s == "..")
            {
                return Err(ImpactError::BadPath(p.chars().take(100).collect()));
            }
            out.push(p.clone());
            continue;
        }
        let path = Path::new(p);
        // Rooted, not only absolute: on Windows `\etc\passwd` has no drive, so isn't absolute, but
        // it names a folder on the current drive, never one inside the workspace.
        if path.has_root() {
            let head: PathBuf = path
                .components()
                .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
                .collect();
            let rest: PathBuf = path
                .components()
                .skip_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
                .collect();
            let parts = lexical(&rest).ok_or_else(|| ImpactError::BadPath(p.clone()))?;
            let mut normal = head;
            normal.extend(&parts);
            // The path may not exist (a deleted file): canonicalize its nearest existing parent.
            let mut base = normal.clone();
            let mut tail = Vec::new();
            while !base.exists() {
                match (base.file_name().map(|n| n.to_owned()), base.parent()) {
                    (Some(n), Some(parent)) => {
                        tail.push(n);
                        base = parent.to_path_buf();
                    }
                    _ => break,
                }
            }
            let mut full = std::fs::canonicalize(&base).unwrap_or(base);
            full.extend(tail.iter().rev());
            let Some((name, rel)) = roots
                .iter()
                .find_map(|(n, root)| Some((n, full.strip_prefix(root).ok()?.to_owned())))
            else {
                return Err(ImpactError::Outside(p.chars().take(200).collect()));
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel.is_empty() {
                return Err(ImpactError::BadPath(p.clone()));
            }
            out.push(format!("{name}:{rel}"));
        } else {
            let parts = lexical(path).ok_or_else(|| ImpactError::BadPath(p.clone()))?;
            if parts.is_empty() {
                return Err(ImpactError::BadPath(p.clone()));
            }
            out.push(parts.join("/"));
        }
    }
    Ok(out)
}

/// What a ref changes: the files of the branch overlays made for it, and the commits of the
/// indexed branch it names.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RefChanges {
    /// `repo:path`, sorted.
    pub files: Vec<String>,
    /// Shas on the indexed branch.
    pub commits: Vec<String>,
    /// The overlays the ref has now: repository and branch.
    pub overlays: Vec<(String, BranchId)>,
}

/// The files `rev` changes in each repository of the workspace that has it: for a branch beyond
/// the indexed one, the files its commits after the merge base change (and its overlay is made or
/// brought up to date, IDX-24); for a ref on the indexed branch, that commit.
///
/// `rev` is resolved with `gix` inside each registered repository; a repository without it is
/// skipped, and it is an error if none has it.
pub fn changes_of_ref(
    ws: &Workspace,
    rev: &str,
    cache: &mut FactCache,
) -> Result<RefChanges, ImpactError> {
    if !valid_ref(rev) {
        return Err(OverlayError::BadRef(rev.chars().take(200).collect()).into());
    }
    let mut out = RefChanges::default();
    let mut files = BTreeSet::new();
    let mut found = false;
    for spec in &ws.repos {
        let Ok(git) = Repo::open(&spec.path) else {
            continue;
        };
        let Ok(head) = git.resolve(rev) else { continue };
        found = true;
        match overlay(ws, &spec.name, rev, cache) {
            Ok(id) => {
                files.extend(overlay_files(ws, &spec.name, &git, id)?);
                out.overlays.push((spec.name.clone(), id));
            }
            Err(OverlayError::Merged(_)) => out.commits.push(head.to_string()),
            Err(e) => return Err(e.into()),
        }
    }
    if !found {
        return Err(OverlayError::NoRef(rev.chars().take(200).collect()).into());
    }
    out.files = files.into_iter().collect();
    out.commits.sort();
    out.commits.dedup();
    Ok(out)
}

/// The source files the commits of overlay `id` change, as `repo:path`: the paths the indexer
/// would extract from, read from the repository's first-parent walk between the base and the head.
fn overlay_files(
    ws: &Workspace,
    repo: &str,
    git: &Repo,
    id: BranchId,
) -> Result<BTreeSet<String>, ImpactError> {
    let Some(spec) = ws.repos.iter().find(|r| r.name == repo) else {
        return Ok(BTreeSet::new());
    };
    let ix = Index::open_read(&ws.index_path())?;
    let row: Option<(Vec<u8>, Vec<u8>)> = ix
        .conn
        .query_row(
            "SELECT head, base FROM branch WHERE id = ?1",
            params![id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((head, base)) = row else {
        return Ok(BTreeSet::new());
    };
    let (Some(head), Some(base)) = (oid(&head), oid(&base)) else {
        return Ok(BTreeSet::new());
    };
    let globs: Vec<String> = ws.contracts.iter().map(|c| c.path.clone()).collect();
    let keep = |p: &str| spec.keeps_with(&ws.exclude, &globs, p);
    let mut files = BTreeSet::new();
    for step in git
        .walk_first_parent(Some(base), head, keep)
        .map_err(OverlayError::Git)?
    {
        let step = step.map_err(OverlayError::Git)?;
        for c in step.changes {
            if extractor_for(&c.path).is_some() {
                files.insert(format!("{repo}:{}", c.path));
            }
        }
    }
    Ok(files)
}

/// The files of each repository that differ from HEAD in the working tree, as `repo:path`. The
/// index and the cache are read and never written. A repository whose index isn't at HEAD, or
/// that has no working tree, is an error.
pub fn changes_of_working_tree(
    ws: &Workspace,
    cache: &FactCache,
) -> Result<Vec<String>, ImpactError> {
    let mut files = BTreeSet::new();
    for spec in &ws.repos {
        match working_tree_delta(ws, &spec.name, cache) {
            Ok(d) => files.extend(
                d.files
                    .into_iter()
                    .map(|(p, _)| format!("{}:{p}", spec.name)),
            ),
            // A repository that isn't cloned here has nothing to differ.
            Err(WorktreeError::Git(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(files.into_iter().collect())
}
