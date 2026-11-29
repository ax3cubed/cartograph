//! Links as of a branch overlay (IDX-24): main as of the overlay's base, with the overlay's rows
//! applied. What `impact <ref>` (XS-21) reads for a ref that isn't the indexed branch.
//!
//! Only the replay's links are overlaid (kinds `import` and `package`); see the indexer's
//! `overlay` module. Links are given by path, since a file that exists only on the branch has no
//! node in the index.

use std::collections::BTreeSet;

use cartograph_store::rusqlite::{self, OptionalExtension, params};

use crate::resolve::hex;
use crate::{QueryError, Snapshot};

/// One branch overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayInfo {
    pub id: i64,
    pub repo: String,
    /// The ref as it was asked for. Untrusted text.
    pub reference: String,
    pub head: String,
    pub base: String,
    /// The commits between the base and the head.
    pub steps: u32,
}

/// A link between two paths.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PathLink {
    /// `import` or `package`.
    pub kind: String,
    pub src: String,
    /// A file, or `dir/` for a Go package folder.
    pub dst: String,
    /// The overlay opened it; otherwise it is main's.
    pub overlay: bool,
}

fn gone() -> QueryError {
    QueryError::NotFound {
        what: "no such branch overlay".into(),
        action: "make it first, with an overlay of the ref".into(),
    }
}

impl Snapshot<'_> {
    /// The overlays whose base is still a step of the index, newest used first.
    pub fn overlays(&self) -> Result<Vec<OverlayInfo>, QueryError> {
        let mut st = self.conn().prepare_cached(
            "SELECT b.id, r.name, b.ref, b.head, b.base, b.steps FROM branch b
             JOIN repo r ON r.id = b.repo
             JOIN commits c ON c.seq = b.base_seq AND c.repo = b.repo AND c.sha = b.base
             ORDER BY b.used DESC, b.id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(OverlayInfo {
                id: r.get(0)?,
                repo: r.get(1)?,
                reference: r.get(2)?,
                head: hex(r.get_ref(3)?.as_blob()?),
                base: hex(r.get_ref(4)?.as_blob()?),
                steps: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The import and package links live at step `seq` of the indexed timeline, by path.
    pub fn path_links(&self, seq: i64) -> Result<Vec<PathLink>, QueryError> {
        let mut st = self.conn().prepare_cached(
            "SELECT l.kind,
               CASE ns.kind WHEN 'file' THEN (SELECT fp.path FROM file_path fp WHERE fp.file = ns.file
                  AND fp.from_seq <= ?1 AND (fp.to_seq IS NULL OR fp.to_seq > ?1))
                ELSE substr(ns.key, 8) || '/' END,
               CASE nd.kind WHEN 'file' THEN (SELECT fp.path FROM file_path fp WHERE fp.file = nd.file
                  AND fp.from_seq <= ?1 AND (fp.to_seq IS NULL OR fp.to_seq > ?1))
                ELSE substr(nd.key, 8) || '/' END
             FROM link l
             JOIN interval i ON i.link = l.id AND i.from_seq <= ?1 AND (i.to_seq IS NULL OR i.to_seq > ?1)
             JOIN node ns ON ns.id = l.src JOIN node nd ON nd.id = l.dst
             WHERE l.kind IN ('import', 'package')",
        )?;
        let rows = st.query_map([seq], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut out = BTreeSet::new();
        for row in rows {
            if let (kind, Some(src), Some(dst)) = row? {
                out.insert(PathLink {
                    kind,
                    src,
                    dst,
                    overlay: false,
                });
            }
        }
        Ok(out.into_iter().collect())
    }

    /// The links of branch overlay `branch` at its `step`-th commit (its head when `None`; 0 is
    /// the base): main's links at the base, less the ones the overlay hides there, plus the ones
    /// it opens. Sorted.
    pub fn links_as_of_overlay(
        &self,
        branch: i64,
        step: Option<u32>,
    ) -> Result<Vec<PathLink>, QueryError> {
        let row: Option<(i64, u32)> = self
            .conn()
            .query_row(
                "SELECT b.base_seq, b.steps FROM branch b
                 JOIN commits c ON c.seq = b.base_seq AND c.repo = b.repo AND c.sha = b.base
                 WHERE b.id = ?1",
                [branch],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((base_seq, steps)) = row else {
            return Err(gone());
        };
        let n = step.unwrap_or(steps);
        if n > steps {
            return Err(QueryError::bad(
                "the overlay has fewer commits",
                format!("it has {steps} commits after its base"),
                format!("ask for a step from 0 to {steps}"),
            ));
        }
        let live = |c: &rusqlite::Connection, mask: bool| -> rusqlite::Result<BTreeSet<_>> {
            c.prepare_cached(
                "SELECT kind, src, dst FROM overlay_interval
                 WHERE branch = ?1 AND mask = ?2 AND from_n <= ?3 AND (to_n IS NULL OR to_n > ?3)",
            )?
            .query_map(params![branch, mask, n], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect()
        };
        let hidden = live(self.conn(), true)?;
        let opened = live(self.conn(), false)?;
        let mut out: BTreeSet<PathLink> = self
            .path_links(base_seq)?
            .into_iter()
            .filter(|l| !hidden.contains(&(l.kind.clone(), l.src.clone(), l.dst.clone())))
            .collect();
        out.extend(opened.into_iter().map(|(kind, src, dst)| PathLink {
            kind,
            src,
            dst,
            overlay: true,
        }));
        Ok(out.into_iter().collect())
    }
}
