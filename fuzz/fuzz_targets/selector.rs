#![no_main]
use cartograph_discovery::rules::{
    MinConfidence, Rule, RuleType, Selector, Severity, compile, fill, groups, validate,
};
use libfuzzer_sys::fuzz_target;

// B3: a rule's selectors are patterns a user writes, or a teammate commits. The two path regexes
// are the input (split on a newline): validating them and filling `$N` into the far end must
// finish, and a regex that compiles must match within its size limits.
fuzz_target!(|data: &[u8]| {
    let Some(t) = cartograph_fuzz::text(data) else { return };
    let (from, to) = t.split_once('\n').unwrap_or((t, ""));
    let sel = |p: &str| Selector {
        path: (!p.is_empty()).then(|| p.to_owned()),
        tags: vec!["t".into()],
        service: None,
    };
    let rule = Rule {
        name: "r".into(),
        kind: RuleType::Forbid,
        severity: Severity::Error,
        from: sel(from),
        to: sel(to),
        link: Vec::new(),
        min_confidence: MinConfidence::Likely,
        reason: None,
    };
    let _ = validate(std::slice::from_ref(&rule));
    if let Ok(re) = compile(from)
        && let Some(caps) = re.captures("src/orders/api/handler.ts")
        && let Ok(far) = compile(&fill(to, &groups(&caps)))
    {
        let _ = far.is_match("src/orders/api/handler.ts");
    }
});
