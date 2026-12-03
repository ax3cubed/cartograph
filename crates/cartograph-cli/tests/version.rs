//! HD-13 / A4: `cartograph --version` is the app's version string. package.json (the app),
//! the workspace Cargo.toml (the binary) and the CLI agree, so a release can't ship a binary whose
//! app says a different version.

use std::process::Command;

fn between<'a>(text: &'a str, start: &str) -> &'a str {
    let rest = &text[text.find(start).unwrap_or_else(|| panic!("no {start}")) + start.len()..];
    &rest[..rest.find('"').unwrap()]
}

#[test]
fn version_flag_equals_the_apps_version() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let pkg = std::fs::read_to_string(format!("{root}/package.json")).unwrap();
    let app = between(&pkg, "\"version\": \"");

    let cargo = std::fs::read_to_string(format!("{root}/Cargo.toml")).unwrap();
    let workspace = between(&cargo, "\nversion = \"");
    assert_eq!(workspace, app, "Cargo.toml and package.json disagree");

    let out = Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let said = String::from_utf8(out.stdout).unwrap();
    assert_eq!(said.trim(), format!("cartograph {app}"));
}
