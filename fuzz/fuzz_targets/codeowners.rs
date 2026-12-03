#![no_main]
use libfuzzer_sys::fuzz_target;

// A CODEOWNERS file is repo content. It never fails to parse, and matching a path is bounded.
fuzz_target!(|data: &[u8]| {
    let Some(t) = cartograph_fuzz::text(data) else { return };
    let rules = cartograph_index::owners::Rules::parse(t);
    for path in ["src/a.ts", "docs/guide/x.md", "a/b/c/d/e.go", ".github/CODEOWNERS", "\u{e9}/\u{4e2d}.rs"] {
        let _ = rules.owners_of(path);
    }
    for line in rules.lines().iter().take(20) {
        let _ = rules.owners_of(&line.pattern);
    }
});
