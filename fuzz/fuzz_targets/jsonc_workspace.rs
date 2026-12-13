#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(t) = cartoline_fuzz::text(data) {
        let _ = cartoline_discovery::workspace::parse_workspace_str(t);
    }
});
