#![no_main]
use cartograph_facts::scip::{Limits, read};
use libfuzzer_sys::fuzz_target;

// H4: a SCIP index is third-party output. The limits are the production ones, so memory stays
// bounded by them; the fuzz input is already capped at 2 MB.
fuzz_target!(|data: &[u8]| {
    let _ = read(data, &Limits::default(), |_, _| Ok(()));
});
