//! AI-07 and AI-08 through the binary: `cartograph ai providers`, the provider file's errors and
//! the absence of any login flow. Every run has its own CARTOGRAPH_HOME and HOME.

use std::process::{Command, Output};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_cartograph");

fn run(data: &std::path::Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("CARTOGRAPH_HOME", data)
        .env("HOME", data)
        .env_remove("CARTOGRAPH_AI_KEY")
        .env_remove("CARTOGRAPH_AI_BASE_URL")
        .output()
        .unwrap()
}

#[test]
fn providers_lists_built_ins_and_custom_entries_with_key_state() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("providers.toml"),
        "version = 1\n[[provider]]\nid = \"lmstudio\"\nkind = \"openai_compatible\"\n\
         base_url = \"http://127.0.0.1:1234\"\nauth = \"none\"\n",
    )
    .unwrap();
    let o = run(d.path(), &["ai", "providers", "--json"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let rows = v["providers"].as_array().unwrap();
    let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["anthropic", "openai", "google", "xai", "ollama", "lmstudio"]
    );
    assert!(
        rows.iter()
            .all(|r| r["key_saved"].is_boolean() && r["source"].is_string())
    );
    assert_eq!(rows[5]["origin"], "custom");
}

#[test]
fn a_bad_providers_file_names_its_line_and_column() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("providers.toml"),
        "version = 1\n[[provider]]\nid = \n",
    )
    .unwrap();
    let o = run(d.path(), &["ai", "providers"]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("providers.toml:3:"), "{err}");
}

/// G1: no OAuth kind, no login page. The built binary carries neither word.
#[test]
fn the_binary_has_no_oauth_or_claude_ai_login_flow() {
    let bytes = std::fs::read(BIN).unwrap();
    // The binary's string table runs identifiers together ("Info" then "auth"), so a hit counts
    // only at the start of a word, as "OAuth" or "oauth_token" would be.
    let has = |needle: &[u8]| {
        bytes
            .windows(needle.len() + 1)
            .any(|w| !w[0].is_ascii_alphabetic() && w[1..].eq_ignore_ascii_case(needle))
    };
    assert!(!has(b"claude.ai"), "the binary names claude.ai");
    assert!(!has(b"oauth"), "the binary names oauth");
}
