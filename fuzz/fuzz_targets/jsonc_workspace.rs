#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(t) = cartograph_fuzz::text(data) {
        let _ = cartograph_discovery::workspace::parse_workspace_str(t);
    }
});
