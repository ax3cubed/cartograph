#![no_main]
use libfuzzer_sys::fuzz_target;

// G05: search text is quoted word by word, so it is never FTS5 syntax. Both searches must answer.
fuzz_target!(|data: &[u8]| {
    if let Some(t) = cartograph_fuzz::text(data) {
        let _ = cartograph_store::search::fuzz_search(t);
    }
});
