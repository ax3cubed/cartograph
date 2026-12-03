#![no_main]
use libfuzzer_sys::fuzz_target;

// A cursor is text the client sends back. Whatever it is, parsing answers or refuses; and a cursor
// this layer hands out always parses back to the page it names.
fuzz_target!(|data: &[u8]| {
    let Some(text) = cartograph_fuzz::text(data) else { return };
    let (limit, cursor) = text.split_once('\n').unwrap_or(("", text));
    let limit = limit.parse::<u32>().ok();
    let Ok(page) = cartograph_query::Page::parse(limit, Some(cursor)) else { return };
    let paged = page.take((0..300).collect::<Vec<u32>>());
    if let Some(next) = paged.next_cursor {
        assert!(cartograph_query::Page::parse(limit, Some(&next)).is_ok());
    }
});
