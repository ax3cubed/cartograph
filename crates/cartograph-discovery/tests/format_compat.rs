//! HD-14 for the two committed files: `cartograph.yaml` and `cartograph.overrides.yaml`, both
//! `version: 1`. The golden of each version lives in `tests/golden/`, written by hand: they are
//! the sample of what a release accepts, so a release that adds `version: 2` keeps these two and
//! adds `cartograph.v2.yaml` and `cartograph.overrides.v2.yaml` beside them, and every golden of
//! a version this build reads must keep parsing (add it to `MANIFESTS` / `OVERRIDES`).
//!
//! A version this build doesn't read is refused with the upgrade line and exit code 1 (E2). There
//! is no "read-only" case for these files: a newer file is either read or refused.
//!
//! The JSON Schema of each file is generated from the types the binary parses with
//! (`schema_json`), so the schema that ships is the schema the parser uses; the committed copies
//! beside the sources are checked against it by unit tests.

use std::path::{Path, PathBuf};

use cartograph_core::{ExitCode, Explain};
use cartograph_discovery::{DiscoveryError, manifest, overrides};

/// Every golden whose version this build reads, oldest first.
const MANIFESTS: &[(u64, &str)] = &[(1, "cartograph.v1.yaml")];
const OVERRIDES: &[(u64, &str)] = &[(1, "cartograph.overrides.v1.yaml")];

fn golden(name: &str) -> String {
    let p: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn bumped(text: &str, version: u64) -> String {
    assert!(text.starts_with("version: 1\n"));
    text.replacen("version: 1", &format!("version: {version}"), 1)
}

fn validator(schema: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&serde_json::from_str(schema).unwrap()).unwrap()
}

#[test]
fn every_manifest_golden_parses_and_validates_against_the_shipped_schema() {
    let v = validator(&manifest::schema_json());
    for (version, name) in MANIFESTS {
        let text = golden(name);
        assert!(text.starts_with(&format!("version: {version}\n")), "{name}");
        manifest::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let json: serde_json::Value = serde_norway::from_str(&text).unwrap();
        assert!(v.is_valid(&json), "{name} fails the schema");
    }
}

#[test]
fn every_override_golden_parses_and_validates_against_the_shipped_schema() {
    let v = validator(&overrides::schema_json());
    for (version, name) in OVERRIDES {
        let text = golden(name);
        assert!(text.starts_with(&format!("version: {version}\n")), "{name}");
        overrides::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let json: serde_json::Value = serde_norway::from_str(&text).unwrap();
        assert!(v.is_valid(&json), "{name} fails the schema");
    }
}

#[test]
fn a_newer_manifest_is_refused_with_the_upgrade_line_and_exit_1() {
    let text = bumped(&golden("cartograph.v1.yaml"), 2);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cartograph.yaml");
    std::fs::write(&path, &text).unwrap();
    let e = manifest::parse(&text).unwrap_err();
    assert!(e.message.contains("version 2"), "{}", e.message);
    assert!(e.fix.contains("upgrade cartograph"), "{}", e.fix);
    let e = manifest::read(&path).unwrap_err();
    assert!(matches!(e, DiscoveryError::Manifest { .. }));
    assert!(e.action().contains("upgrade cartograph"));
    assert_eq!(e.exit_code(), ExitCode::Error);
    assert_eq!(i32::from(e.exit_code()), 1);
}

#[test]
fn a_newer_override_file_is_refused_with_the_upgrade_line() {
    let text = bumped(&golden("cartograph.overrides.v1.yaml"), 2);
    let e = overrides::parse(&text).unwrap_err();
    assert!(e.message.contains("version 2"), "{}", e.message);
    assert!(e.fix.contains("upgrade cartograph"), "{}", e.fix);
}

#[test]
fn a_missing_or_zero_version_is_refused_too() {
    for (text, name) in [
        (golden("cartograph.v1.yaml"), "cartograph.yaml"),
        (golden("cartograph.overrides.v1.yaml"), "overrides"),
    ] {
        for broken in [text.replacen("version: 1\n", "", 1), bumped(&text, 0)] {
            let bad = if name == "overrides" {
                overrides::parse(&broken).is_err()
            } else {
                manifest::parse(&broken).is_err()
            };
            assert!(bad, "{name}: {broken}");
        }
    }
}

#[test]
fn the_schemas_pin_the_version_this_build_reads() {
    for schema in [manifest::schema_json(), overrides::schema_json()] {
        let v = validator(&schema);
        let json: serde_json::Value = serde_json::from_str(&schema).unwrap();
        let version = &json["properties"]["version"];
        assert!(version.is_object(), "no version property: {schema}");
        let newer = serde_json::json!({"version": 2});
        assert!(!v.is_valid(&newer), "the schema accepts version 2");
    }
}
