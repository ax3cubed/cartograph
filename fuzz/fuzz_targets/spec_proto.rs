#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    cartograph_fuzz::extract("proto/a.proto", data);
    let _ = cartograph_parse::proto::read(data);
});
