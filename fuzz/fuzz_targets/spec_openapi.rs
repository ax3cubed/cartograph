#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartoline_fuzz::extract("api/openapi.yaml", data);
    cartoline_fuzz::extract("api/openapi.json", data);
    let _ = cartoline_parse::openapi::parse(data, None);
    let _ = cartoline_parse::openapi::response_schemas(data);
});
