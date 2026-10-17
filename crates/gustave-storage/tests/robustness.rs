//! Robustness of the loader against random, mutated and hostile files (property-based
//! fuzzing on stable Rust; the `fuzz/` directory holds the equivalent `cargo-fuzz` target).
//!
//! The loader must never panic, never loop, and either refuse the file with an error or
//! return a valid document.

use gustave_storage::{LoadLimits, StorageError, load, load_with_limits};
use proptest::prelude::*;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

fn fixture_bytes() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1/sample.gustave"))
        .expect("fixture")
}

fn write_tmp(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("f.gustave");
    std::fs::write(&path, bytes).expect("write");
    (dir, path)
}

/// Loads and, when the file is accepted, checks the document is consistent.
fn load_checked(path: &Path) {
    if let Ok(doc) = load(path) {
        let mut names = std::collections::HashSet::new();
        for o in doc.objects() {
            assert!(names.insert(o.name.clone()), "duplicate name accepted");
        }
    }
}

/// Hostile column values (SQLite is dynamically typed: any type fits any column).
fn sql_value() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("NULL".to_string()),
        any::<i64>().prop_map(|i| i.to_string()),
        Just("1e308".to_string()),
        Just("x'00ff'".to_string()),
        "[ -~]{0,40}".prop_map(|s| format!("'{}'", s.replace('\'', "''"))),
        Just("'{\"value\": {\"quantity\": \"12 parsecs\"}}'".to_string()),
        Just("'{\"value\": {\"ref\": 3}}'".to_string()),
        Just("'{\"a\": {\"json\": \"{not json\"}}'".to_string()),
        Just("'{\"a\": null}'".to_string()),
        Just("'[\"not-a-uuid\"]'".to_string()),
        Just(format!("'{}{}'", "[".repeat(5000), "]".repeat(5000))),
        Just(format!(
            "'{{\"a\": {}1{}}}'",
            "[".repeat(200),
            "]".repeat(200)
        )),
    ]
}

/// Number of cases per property (`PROPTEST_CASES` for long fuzzing runs).
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(128)
}

const COLUMNS: [&str; 7] = ["seq", "id", "kind", "name", "suppressed", "inputs", "props"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn random_bytes_are_refused(bytes in prop::collection::vec(any::<u8>(), 0..4096)) {
        let (_d, path) = write_tmp(&bytes);
        prop_assert!(load(&path).is_err());
    }

    #[test]
    fn sqlite_header_with_garbage_is_refused(tail in prop::collection::vec(any::<u8>(), 0..8192)) {
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.extend(tail);
        let (_d, path) = write_tmp(&bytes);
        prop_assert!(load(&path).is_err());
    }

    #[test]
    fn mutated_fixtures_never_panic(
        flips in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..16),
        truncate in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut bytes = fixture_bytes();
        for (i, b) in flips {
            let i = i.index(bytes.len());
            bytes[i] ^= b | 1;
        }
        if let Some(t) = truncate {
            bytes.truncate(t.index(bytes.len()));
        }
        let (_d, path) = write_tmp(&bytes);
        load_checked(&path);
    }

    #[test]
    fn hostile_rows_are_refused_cleanly(
        edits in prop::collection::vec((0..COLUMNS.len(), sql_value()), 1..4),
        drop_constraints in any::<bool>(),
        duplicate in any::<bool>(),
    ) {
        let (_d, path) = write_tmp(&fixture_bytes());
        let c = Connection::open(&path).expect("open");
        if drop_constraints {
            // Same columns, no types, no constraints.
            c.execute_batch(
                "CREATE TABLE o2 AS SELECT * FROM objects; DROP TABLE objects;
                 ALTER TABLE o2 RENAME TO objects;",
            ).expect("rebuild");
        }
        if duplicate {
            let _ = c.execute_batch("INSERT INTO objects SELECT * FROM objects LIMIT 1;");
        }
        for (col, value) in edits {
            let sql = format!(
                "UPDATE objects SET {} = {value} WHERE rowid = (SELECT min(rowid) FROM objects)",
                COLUMNS[col]
            );
            let _ = c.execute_batch(&sql); // constraint violations are fine too
        }
        drop(c);
        load_checked(&path);
    }

    #[test]
    fn hostile_metadata_is_refused_cleanly(key in 0..6usize, value in sql_value()) {
        let (_d, path) = write_tmp(&fixture_bytes());
        let c = Connection::open(&path).expect("open");
        let keys = ["id", "title", "schema_version", "length_unit", "angle_unit", "extra"];
        let _ = c.execute_batch(&format!(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('{}', {value})",
            keys[key]
        ));
        drop(c);
        load_checked(&path);
    }
}

#[test]
fn missing_tables_and_versions_are_refused() {
    let (_d, path) = write_tmp(&fixture_bytes());
    let c = Connection::open(&path).expect("open");
    c.execute_batch("DROP TABLE meta;").expect("drop");
    drop(c);
    assert!(load(&path).is_err());

    let (_d, path) = write_tmp(&fixture_bytes());
    let c = Connection::open(&path).expect("open");
    c.execute_batch("PRAGMA user_version = 0;").expect("v0");
    drop(c);
    assert!(matches!(load(&path), Err(StorageError::Corrupt(_))));

    let (_d, path) = write_tmp(&fixture_bytes());
    let c = Connection::open(&path).expect("open");
    c.execute_batch("PRAGMA user_version = -5;").expect("neg");
    drop(c);
    assert!(load(&path).is_err());
}

#[test]
fn deep_json_is_refused_without_stack_overflow() {
    let (_d, path) = write_tmp(&fixture_bytes());
    let c = Connection::open(&path).expect("open");
    let deep = format!(
        "{{\"a\": {{\"json\": {}1{}}}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    c.execute("UPDATE objects SET props = ?1 WHERE name = 'Box1'", [deep])
        .expect("update");
    drop(c);
    assert!(matches!(load(&path), Err(StorageError::Corrupt(_))));
}

#[test]
fn limits_are_enforced() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1/sample.gustave");
    let tight = |f: fn(&mut LoadLimits)| {
        let mut l = LoadLimits::default();
        f(&mut l);
        load_with_limits(&path, l)
    };
    assert!(matches!(
        tight(|l| l.max_objects = 2),
        Err(StorageError::Limit(_))
    ));
    assert!(matches!(
        tight(|l| l.max_row_bytes = 16),
        Err(StorageError::Limit(_))
    ));
    assert!(matches!(
        tight(|l| l.max_meta_bytes = 4),
        Err(StorageError::Limit(_))
    ));
    assert!(load_with_limits(&path, LoadLimits::default()).is_ok());
}
