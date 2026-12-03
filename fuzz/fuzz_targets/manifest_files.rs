#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for p in ["package.json", "go.mod", "pyproject.toml", "composer.json"] {
        cartograph_fuzz::extract(p, data);
    }
});
