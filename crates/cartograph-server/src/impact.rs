//! Resolving what `impact` was asked about (XS-21): the one place a request's paths, ref or working
//! tree meet the workspace's repositories. HTTP, MCP and the CLI all come through here, so a ref is
//! resolved with `gix` and never a shell, and a path is checked against the registered repositories
//! the same way for each.
//!
//! The query layer is handed names of files and shas only. Nothing here writes the index except the
//! overlay a ref gets (IDX-24); the working tree is read in memory and written nowhere.

use std::path::Path;

use cartograph_core::{Explain, paths};
use cartograph_facts::FactCache;
use cartograph_index::impact::{changes_of_ref, changes_of_working_tree, normalise_paths};
use cartograph_index::sync::Workspace;
use cartograph_query::{ImpactInput, QueryError};

fn refuse(what: String, why: String, action: String) -> QueryError {
    QueryError::BadRequest { what, why, action }
}

fn bad(e: &dyn Explain) -> QueryError {
    refuse(e.what(), e.why(), e.action())
}

/// `input` with its paths made safe and a ref or the working tree turned into the files they
/// change. A `since` and a node list pass as they are, apart from their paths.
pub(crate) fn resolve(
    data: &Path,
    ws: &str,
    input: ImpactInput,
) -> Result<ImpactInput, QueryError> {
    match input {
        ImpactInput::Since(_) | ImpactInput::Changed { .. } => Ok(input),
        ImpactInput::Nodes(refs) => {
            // Without a registered workspace there is no repository to anchor an absolute path
            // in: those are refused, and relative paths are only checked.
            let w = crate::sync::workspace(data, ws).unwrap_or_default();
            Ok(ImpactInput::Nodes(
                normalise_paths(&w, &refs).map_err(|e| bad(&e))?,
            ))
        }
        ImpactInput::Ref(rev) => {
            let w = workspace(data, ws)?;
            let mut cache = cache(data)?;
            let c = changes_of_ref(&w, &rev, &mut cache).map_err(|e| bad(&e))?;
            Ok(ImpactInput::Changed {
                files: c.files,
                commits: c.commits,
            })
        }
        ImpactInput::WorkingTree => {
            let w = workspace(data, ws)?;
            let cache = cache(data)?;
            let files = changes_of_working_tree(&w, &cache).map_err(|e| bad(&e))?;
            Ok(ImpactInput::Changed {
                files,
                commits: Vec::new(),
            })
        }
    }
}

fn workspace(data: &Path, ws: &str) -> Result<Workspace, QueryError> {
    crate::sync::workspace(data, ws).map_err(|p| refuse(p.what, p.why, p.action))
}

fn cache(data: &Path) -> Result<FactCache, QueryError> {
    FactCache::open(&paths::facts_cache(data)).map_err(|e| {
        refuse(
            "can't open the fact cache".into(),
            e.to_string(),
            "delete the cache folder in the data folder; it is only a cache".into(),
        )
    })
}
