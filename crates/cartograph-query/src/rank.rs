//! AI-16: personalised PageRank over the links live at one step, for Ask's budget packer. The
//! undirected CSR of a step is cached per (generation, step), four entries, so a thread's
//! follow-ups reuse it.

use std::sync::Arc;

use cartograph_api::types::Node;

use crate::{At, QueryError, Snapshot};

pub(crate) const DAMPING: f64 = 0.85;
pub(crate) const ITERATIONS: usize = 20;
/// Steps whose CSR is kept.
const CACHED: usize = 4;

/// Links live at one step, both ways, by dense node index.
pub(crate) struct Csr {
    off: Vec<u32>,
    adj: Vec<u32>,
}

/// The cache key: (file epoch, generation, step).
pub(crate) type CsrKey = (u64, u64, u32);

/// A small most-recently-used list.
#[derive(Default)]
pub(crate) struct CsrCache(Vec<(CsrKey, Arc<Csr>)>);

impl CsrCache {
    fn get(&mut self, key: CsrKey) -> Option<Arc<Csr>> {
        let i = self.0.iter().position(|(k, _)| *k == key)?;
        let hit = self.0.remove(i);
        let csr = hit.1.clone();
        self.0.push(hit);
        Some(csr)
    }

    fn put(&mut self, key: CsrKey, csr: Arc<Csr>) {
        self.0.retain(|(k, _)| *k != key);
        if self.0.len() == CACHED {
            self.0.remove(0);
        }
        self.0.push((key, csr));
    }
}

impl Csr {
    pub(crate) fn new(n: usize, links: impl Iterator<Item = (u32, u32)> + Clone) -> Self {
        let mut off = vec![0u32; n + 1];
        for (a, b) in links.clone() {
            off[a as usize + 1] += 1;
            off[b as usize + 1] += 1;
        }
        for i in 0..n {
            off[i + 1] += off[i];
        }
        let mut fill = off.clone();
        let mut adj = vec![0u32; off[n] as usize];
        for (a, b) in links {
            adj[fill[a as usize] as usize] = b;
            fill[a as usize] += 1;
            adj[fill[b as usize] as usize] = a;
            fill[b as usize] += 1;
        }
        Self { off, adj }
    }

    /// Personalised PageRank from `seeds` (distinct node indexes): 20 power iterations, damping
    /// 0.85. A node with no links keeps no mass, as in the TypeScript `rank`; the result is
    /// scaled to sum to 1, which keeps its order.
    pub(crate) fn rank(&self, seeds: &[u32]) -> Vec<f64> {
        let n = self.off.len() - 1;
        let mut home = vec![0.0; n];
        for &s in seeds {
            home[s as usize] = 1.0 / seeds.len() as f64;
        }
        let mut r = home.clone();
        let mut next = vec![0.0; n];
        for _ in 0..ITERATIONS {
            for (x, h) in next.iter_mut().zip(&home) {
                *x = (1.0 - DAMPING) * h;
            }
            for i in 0..n {
                let (a, b) = (self.off[i] as usize, self.off[i + 1] as usize);
                if a < b {
                    let share = DAMPING * r[i] / (b - a) as f64;
                    for &o in &self.adj[a..b] {
                        next[o as usize] += share;
                    }
                }
            }
            std::mem::swap(&mut r, &mut next);
        }
        let sum: f64 = r.iter().sum();
        if sum > 0.0 {
            r.iter_mut().for_each(|x| *x /= sum);
        }
        r
    }
}

/// What a ranking covered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    /// Seeds that named a node.
    pub seeds: usize,
    /// Nodes that scored above zero and are not seeds.
    pub candidates: usize,
}

impl Snapshot<'_> {
    /// Hands `each` the nodes near `seeds` (node ids) at `at`, best first, seeds and unreached
    /// nodes left out, until it returns false. Ties go in node order.
    pub fn personalised_rank(
        &self,
        seeds: &[String],
        at: &At,
        mut each: impl FnMut(Node, f64) -> bool,
    ) -> Result<Ranked, QueryError> {
        let g = self.adjacency()?;
        let seq = self.resolve_at(at)?.seq as u32;
        let key = (g.key.0, g.key.1, seq);
        let cached = self
            .store
            .csr
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key);
        let csr = match cached {
            Some(c) => c,
            None => {
                let live = g
                    .edges
                    .iter()
                    .filter(|e| e.live(seq))
                    .map(|e| (e.src, e.dst));
                let c = Arc::new(Csr::new(g.row.len(), live));
                self.store
                    .csr
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .put(key, c.clone());
                c
            }
        };
        let mut idx: Vec<u32> = seeds
            .iter()
            .filter_map(|s| s.strip_prefix('n')?.parse::<i64>().ok())
            .filter_map(|row| g.index.get(&row).copied())
            .collect();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() {
            return Ok(Ranked::default());
        }
        let score = csr.rank(&idx);
        let mut order: Vec<u32> = (0..score.len() as u32)
            .filter(|&i| score[i as usize] > 0.0 && idx.binary_search(&i).is_err())
            .collect();
        order.sort_by(|&a, &b| {
            score[b as usize]
                .total_cmp(&score[a as usize])
                .then(a.cmp(&b))
        });
        for &i in &order {
            let node = self.wire_node(g.row[i as usize], u64::from(seq))?;
            if !each(node, score[i as usize]) {
                break;
            }
        }
        Ok(Ranked {
            seeds: idx.len(),
            candidates: order.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn rank_sums_to_one_and_is_never_negative(
            n in 2usize..40,
            links in prop::collection::vec((0u32..40, 0u32..40), 0..120),
            seed in 0u32..40,
        ) {
            let links: Vec<(u32, u32)> =
                links.into_iter().map(|(a, b)| (a % n as u32, b % n as u32)).collect();
            let csr = Csr::new(n, links.iter().copied());
            let r = csr.rank(&[seed % n as u32]);
            prop_assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-9);
            prop_assert!(r.iter().all(|x| *x >= 0.0));
        }
    }

    #[test]
    fn cache_keeps_the_four_most_recent() {
        let mut c = CsrCache::default();
        let csr = Arc::new(Csr::new(0, std::iter::empty()));
        for s in 0..4 {
            c.put((0, 0, s), csr.clone());
        }
        assert!(c.get((0, 0, 0)).is_some()); // 0 is now the newest
        c.put((0, 0, 4), csr);
        assert!(c.get((0, 0, 1)).is_none());
        assert!(c.get((0, 0, 0)).is_some() && c.get((0, 0, 4)).is_some());
    }

    #[test]
    fn a_path_ranks_by_distance_from_the_seed() {
        let csr = Csr::new(4, [(0, 1), (1, 2), (2, 3)].into_iter());
        let r = csr.rank(&[0]);
        assert!(r[1] > r[2] && r[2] > r[3]);
    }
}
