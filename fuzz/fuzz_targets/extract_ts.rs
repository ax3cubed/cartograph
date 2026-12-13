#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartoline_fuzz::extract("src/a.ts", data);
    cartoline_fuzz::extract("src/a.tsx", data);
    cartoline_fuzz::extract("src/a.js", data);
});
