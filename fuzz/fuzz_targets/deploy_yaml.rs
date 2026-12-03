#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for p in [
        "docker-compose.yml",
        "k8s/deploy.yaml",
        "values.yaml",
        ".env.example",
    ] {
        cartograph_fuzz::extract(p, data);
    }
});
