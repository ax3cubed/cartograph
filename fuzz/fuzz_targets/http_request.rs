#![no_main]
use libfuzzer_sys::fuzz_target;

// A3: the bytes of a request through the app's real router, middleware included. The first byte
// chooses which of Host, token and Origin are filled in when the input leaves them out, so the
// later checks and the handlers are reached, not only the first refusal. A 5xx is a bug.
thread_local!(static APP: cartograph_server::fuzzing::Harness = cartograph_server::fuzzing::Harness::new());

fuzz_target!(|data: &[u8]| {
    let Some((flags, rest)) = data.split_first() else { return };
    let status = APP.with(|h| h.api(*flags, rest));
    assert!(status < 500, "the server answered {status}");
});
