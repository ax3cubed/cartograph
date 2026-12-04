#![no_main]
use cartograph_index::links::http::{normalise, normalise_path, normalise_route};
use libfuzzer_sys::fuzz_target;

// Paths and URLs come from the repo's source. Normalising answers within its limits for any text.
fuzz_target!(|data: &[u8]| {
    let Some(t) = cartograph_fuzz::text(data) else { return };
    let (method, rest) = t.split_once('\n').unwrap_or(("get", t));
    let _ = normalise_path(rest, true);
    let _ = normalise_path(rest, false);
    let _ = normalise_route(method, rest);
    let _ = normalise(method, rest);
});
