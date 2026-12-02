//! AI-14: token budgets, estimates, usage and cost. Local and offline: there is no tokenizer and no
//! price list; the estimate is characters over a per-model factor that learns from what providers
//! report (kept in ask.db), and money shows only for a registry entry that carries prices.

use std::path::Path;

use cartograph_api::types::Usage;
use cartograph_store::rusqlite::{self, OptionalExtension, params};

/// The budget of a normal run, in tokens.
pub const BASE: u32 = 8_000;
/// Ultra never goes past this, whatever the window.
pub const ULTRA_CAP: u32 = 100_000;
/// The window when the registry and the provider don't say (today's constant).
pub const DEFAULT_WINDOW: u32 = 64_000;
/// Characters per token before a model has reported anything.
pub const BASE_FACTOR: f64 = 4.0;
/// Once the estimates behind a ratio pass this, both sums halve, so it follows recent turns.
const DECAY_AT: i64 = 5_000_000;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS ask_token_ratio (
  model TEXT PRIMARY KEY,
  reported INTEGER NOT NULL,
  estimated INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS ask_usage (
  turn_id TEXT PRIMARY KEY,
  model TEXT NOT NULL,
  prompt INTEGER NOT NULL,
  completion INTEGER NOT NULL,
  cache_read INTEGER NOT NULL,
  cache_write INTEGER NOT NULL,
  estimated INTEGER NOT NULL,
  budget INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

/// Dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    pub input: f64,
    pub output: f64,
    pub cached: f64,
}

impl Prices {
    /// `None` unless both input and output are priced; a missing cached price is the input price.
    pub fn new(input: Option<f64>, output: Option<f64>, cached: Option<f64>) -> Option<Self> {
        let (input, output) = (input?, output?);
        Some(Self {
            input,
            output,
            cached: cached.unwrap_or(input),
        })
    }
}

/// The context budget: 8,000, or for ultra half the window up to 100,000.
pub fn budget(ultra: bool, window: Option<u32>) -> u32 {
    if ultra {
        (window.unwrap_or(DEFAULT_WINDOW) / 2).min(ULTRA_CAP)
    } else {
        BASE
    }
}

/// Tokens for this many characters, rounded up.
pub fn estimate(chars: usize, factor: f64) -> u32 {
    (chars as f64 / factor).ceil() as u32
}

/// How many leading blocks fit in `room`; the estimate of the kept blocks never exceeds it.
pub fn fit(costs: &[u32], room: u32) -> usize {
    let mut used = 0u32;
    costs
        .iter()
        .take_while(|&&c| {
            used = used.saturating_add(c);
            used <= room
        })
        .count()
}

/// Dollars for a run's usage. Input read from or written to the cache isn't charged twice.
pub fn cost(u: &Usage, p: &Prices) -> f64 {
    let fresh = u
        .prompt_tokens
        .saturating_sub(u.cached_tokens)
        .saturating_sub(u.cache_write_tokens);
    (f64::from(fresh + u.cache_write_tokens) * p.input
        + f64::from(u.cached_tokens) * p.cached
        + f64::from(u.completion_tokens) * p.output)
        / 1e6
}

/// Characters per token for a model: the base, scaled by how its reports compared with the
/// estimates so far (clamped, so one odd turn can't run away with it).
pub fn factor(data: &Path, ws: &str, model: &str) -> f64 {
    let row = crate::activity::open_existing(data, ws)
        .ok()
        .flatten()
        .and_then(|c| {
            c.query_row(
                "SELECT reported, estimated FROM ask_token_ratio WHERE model = ?1",
                [model],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        });
    match row {
        Some((rep, est)) if rep > 0 && est > 0 => {
            BASE_FACTOR / (rep as f64 / est as f64).clamp(0.25, 4.0)
        }
        _ => BASE_FACTOR,
    }
}

/// Stores a turn's usage and folds its first request into the model's ratio. `estimated` and
/// `first_reported` are for that first request, made at `factor`; the ratio is kept against the
/// base factor so it doesn't compound.
#[allow(clippy::too_many_arguments)]
pub fn record(
    data: &Path,
    ws: &str,
    turn: &str,
    model: &str,
    u: &Usage,
    estimated: u32,
    budget: u32,
    first_reported: Option<u32>,
    factor: f64,
) -> rusqlite::Result<()> {
    let Some(c) = crate::activity::open(data, ws)? else {
        return Ok(());
    };
    c.execute(
        "INSERT OR REPLACE INTO ask_usage VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            turn,
            model,
            u.prompt_tokens,
            u.completion_tokens,
            u.cached_tokens,
            u.cache_write_tokens,
            estimated,
            budget
        ],
    )?;
    if let Some(rep) = first_reported.filter(|r| *r > 0 && estimated > 0) {
        // What the base factor would have estimated.
        let base = (f64::from(estimated) * factor / BASE_FACTOR).round() as i64;
        c.execute(
            "INSERT INTO ask_token_ratio VALUES (?1, ?2, ?3)
             ON CONFLICT(model) DO UPDATE SET reported = reported + ?2, estimated = estimated + ?3",
            params![model, i64::from(rep), base],
        )?;
        c.execute(
            "UPDATE ask_token_ratio SET reported = reported / 2, estimated = estimated / 2
             WHERE model = ?1 AND estimated > ?2",
            params![model, DECAY_AT],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
