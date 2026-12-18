//! Shared types for every Cartoline crate: ids, the error contract (E1, E2), the data folder (B1)
//! and logging.

pub mod error;
pub mod failure;
pub mod fault;
pub mod ids;
pub mod logging;
pub mod paths;
pub mod reach;
pub mod secrets;
pub mod yaml;

pub use error::{ExitCode, Explain, Report};
pub use ids::{LinkId, NodeId, Oid, RepoId, Seq};

/// The product name lives here and nowhere else (ruling N1, decided: "cartoline").
pub const PRODUCT: &str = "cartoline";
