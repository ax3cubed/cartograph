use super::*;

fn roots() -> Vec<String> {
    vec!["/work/acme-billing".to_owned()]
}

#[test]
fn planted_secrets_are_all_removed() {
    let planted = [
        "https://token123@github.com/acme/secret-repo.git",
        "git@github.com:acme/secret-repo.git",
        "/work/acme-billing/src/payments/stripe_webhook.ts",
        "payroll_calc.go",
        "fix the CEO salary bug",
        "const apiKey = hunter2;",
        "dev@acme.example",
        "0123456789abcdef0123456789abcdef01234567",
    ];
    let text = format!(
        "can't read {} from {} and {} (file {}); parse error near `{}` in '{}' by {} at {}",
        planted[2],
        planted[0],
        planted[1],
        planted[3],
        planted[5],
        planted[4],
        planted[6],
        planted[7]
    );
    let out = scrub(&text, &roots());
    for p in planted {
        assert!(!out.contains(p), "{p} survived in {out}");
    }
    for word in ["acme", "stripe", "payroll", "hunter2", "salary"] {
        assert!(!out.contains(word), "{word} survived in {out}");
    }
    assert!(out.contains("<repo-1>/<depth-3>.ts"), "{out}");
    assert!(out.contains("can't read"), "{out}");
}

#[test]
fn scrubbing_is_idempotent_and_golden() {
    let once = scrub(
        "open /work/acme-billing/a/b.ts and /etc/x/y/z.py: bad object 0a1b2c3d4e5f60718293",
        &roots(),
    );
    assert_eq!(scrub(&once, &roots()), once);
    insta::assert_snapshot!(once);
}

#[test]
fn utc_is_civil_time() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(1_767_225_600), "2026-01-01T00:00:00Z");
    assert_eq!(utc(1_709_164_800 + 86_399), "2024-02-29T23:59:59Z");
}

#[test]
fn a_word_field_cannot_carry_free_text() {
    assert_eq!(word("index"), "index");
    assert_eq!(word("/home/me/repo"), "unknown");
    assert_eq!(word("Src Code"), "unknown");
}
