#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartograph_fuzz::extract("api/openapi.yaml", data);
    cartograph_fuzz::extract("api/openapi.json", data);
    let _ = cartograph_parse::openapi::parse(data, None);
    let _ = cartograph_parse::openapi::response_schemas(data);
});
