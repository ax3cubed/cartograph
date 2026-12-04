//! Helpers the fuzz targets share. A target is a few lines: decode the bytes, call one production
//! entry point, and assert only what must always hold (no panic is implicit).

use cartograph_parse::{BlobFacts, extractor_for};

/// The input as text, or `None` when it isn't UTF-8 (callers read files as text first).
pub fn text(data: &[u8]) -> Option<&str> {
    std::str::from_utf8(data).ok()
}

/// Runs the extractor that owns `path` over `data`, as the indexer does, and checks that what it
/// produced survives the fact cache's encoding.
pub fn extract(path: &str, data: &[u8]) {
    let Some((extractor, kind)) = extractor_for(path) else {
        panic!("no extractor handles {path}");
    };
    let facts = extractor.extract(kind, data);
    assert!(
        BlobFacts::decode(&facts.encode()).is_some(),
        "extracted facts don't decode"
    );
}

// The CLI is a binary crate, so its `cartograph://` link parser (I7) is compiled in from the source
// file itself: the target fuzzes the shipped code, not a copy. `link.rs` reaches `crate::output`.
#[allow(dead_code, clippy::all)]
#[path = "../../crates/cartograph-cli/src/output.rs"]
pub mod output;
#[allow(dead_code, clippy::all)]
#[path = "../../crates/cartograph-cli/src/link.rs"]
pub mod link;
