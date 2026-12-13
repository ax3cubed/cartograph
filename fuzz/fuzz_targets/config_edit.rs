#![no_main]
use libfuzzer_sys::fuzz_target;

// F1: `cartoline agents install` edits the user's own config files (JSON with comments, TOML,
// markdown). Whatever is in them, an edit refuses or gives text; a second install changes nothing.
fuzz_target!(|data: &[u8]| {
    if let Some(t) = cartoline_fuzz::text(data) {
        cartoline_server::agents::fuzz_edit(t);
    }
});
