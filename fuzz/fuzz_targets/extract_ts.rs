#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartograph_fuzz::extract("src/a.ts", data);
    cartograph_fuzz::extract("src/a.tsx", data);
    cartograph_fuzz::extract("src/a.js", data);
});
