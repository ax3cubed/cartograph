#![no_main]
use cartograph_store::Index;
use libfuzzer_sys::fuzz_target;

// B3: a damaged index must reach a StoreError (G02), never a crash. One scratch file per process.
fuzz_target!(|data: &[u8]| {
    let path = std::env::temp_dir().join(format!("cartograph-fuzz-{}.sqlite", std::process::id()));
    if std::fs::write(&path, data).is_err() {
        return;
    }
    let _ = Index::probe(&path);
    let _ = Index::open_read(&path);
    let _ = Index::open_write_checking(&path);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(cartograph_store::sidecar(&path, suffix));
    }
});
