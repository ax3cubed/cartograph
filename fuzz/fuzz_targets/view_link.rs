#![no_main]
use libfuzzer_sys::fuzz_target;

// I7: a cartograph:// link comes from another person. It parses to view state only or is refused.
fuzz_target!(|data: &[u8]| {
    let Some(t) = cartograph_fuzz::text(data) else { return };
    let names = ["shop".to_owned(), "my team".to_owned()];
    if let Ok(link) = cartograph_fuzz::link::parse(t, &names) {
        assert!(names.contains(&link.workspace));
        assert!(link.state.len() <= cartograph_fuzz::link::KEYS.len());
        let _ = link.url("http://127.0.0.1:1", "t");
    }
});
