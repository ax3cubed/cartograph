#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartoline_fuzz::extract("proto/a.proto", data);
    let _ = cartoline_parse::proto::read(data);
});
