#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartoline_fuzz::extract("events/asyncapi.yaml", data);
    cartoline_fuzz::extract("events/asyncapi.json", data);
});
