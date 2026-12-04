#![no_main]
use libfuzzer_sys::fuzz_target;

// F1: JSON-RPC frames and headers through the `/mcp` handler, with the right token and an open
// session when the first byte says so. A 5xx is a bug.
thread_local!(static APP: cartograph_server::fuzzing::Harness = cartograph_server::fuzzing::Harness::new());

fuzz_target!(|data: &[u8]| {
    let Some((flags, rest)) = data.split_first() else { return };
    let status = APP.with(|h| h.mcp(*flags, rest));
    assert!(status < 500, "the server answered {status}");
});
