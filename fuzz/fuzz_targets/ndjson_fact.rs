#![no_main]
use libfuzzer_sys::fuzz_target;

// H4: an adapter is third-party code, and its stdout is lines of JSON. The real reader and the
// real line check run over it; the facts it accepts are bounded by the production limits.
fuzz_target!(|data: &[u8]| {
    let _ = cartograph_facts::adapters::subprocess::fuzz_ndjson(data);
});
