//! Ask in Rust (phase 6): the tool adapter and its handle table (AI-02), the engine that answers
//! without a model (AI-03), the run API that streams it (AI-04) and the citation checker (AI-12).

pub mod agent;
pub mod budget;
pub mod cite;
pub mod engine;
#[cfg(test)]
mod eval;
pub mod history;
pub mod inspect;
pub mod pack;
pub mod prompt;
pub mod runs;
pub mod tools;
