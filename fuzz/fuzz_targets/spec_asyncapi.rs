#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartograph_fuzz::extract("events/asyncapi.yaml", data);
    cartograph_fuzz::extract("events/asyncapi.json", data);
});
