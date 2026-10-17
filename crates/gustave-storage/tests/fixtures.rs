//! Reference files of schema version 1 (`tests/fixtures/v1/`) and the migration framework.
//!
//! The fixtures were written by the v1 writer and are committed: every future version must
//! keep reading them (directly or through migrations). Regenerate only on purpose with
//! `cargo test -p gustave-storage --test fixtures -- --ignored generate_v1_fixtures`.

use gustave_document::{Document, SCHEMA_VERSION};
use gustave_storage::migrate::{Migration, migrate_to, upgrade_file_with};
use gustave_storage::{
    StorageError, Store, file_version, get_blob, list_blobs, load, put_blob, save,
    save_incremental, upgrade_file,
};
use gustave_testkit::{DocBuilder, IdGen, assert_snapshot, sample_document};
use rusqlite::{Connection, Transaction};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/v1")
        .join(name)
}

/// Copy of a fixture in a temporary directory (fixtures are never modified).
fn copy(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join(name);
    std::fs::copy(fixture(name), &path).expect("copy fixture");
    (dir, path)
}

fn empty_document() -> Document {
    DocBuilder::new("Vide")
        .ids(IdGen::Seeded(1))
        .units("in", "rad")
        .build()
}

const BLOBS: [&[u8]; 2] = [b"mesh data", &[0, 1, 2, 255, 254, 0, 0, 7]];

fn describe(doc: &Document) -> String {
    let objects: Vec<_> = doc.objects().collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "meta": doc.meta,
        "objects": objects,
    }))
    .expect("json")
}

#[test]
#[ignore = "writes the committed v1 fixtures"]
fn generate_v1_fixtures() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1");
    std::fs::create_dir_all(&dir).expect("dir");
    for name in ["sample.gustave", "blobs.gustave", "empty.gustave"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    save(&sample_document(), &dir.join("sample.gustave")).expect("sample");
    save(&sample_document(), &dir.join("blobs.gustave")).expect("blobs");
    for b in BLOBS {
        put_blob(&dir.join("blobs.gustave"), b).expect("blob");
    }
    save(&empty_document(), &dir.join("empty.gustave")).expect("empty");
    for name in ["sample.gustave", "blobs.gustave", "empty.gustave"] {
        // Compact, deterministic page layout.
        let c = Connection::open(dir.join(name)).expect("open");
        c.execute_batch("VACUUM;").expect("vacuum");
    }
}

#[test]
fn v1_fixtures_load_identically() {
    for (name, expected) in [
        ("sample.gustave", sample_document()),
        ("blobs.gustave", sample_document()),
        ("empty.gustave", empty_document()),
    ] {
        let path = fixture(name);
        assert_eq!(file_version(&path).expect("version"), 1, "{name}");
        let doc = load(&path).expect(name);
        assert_eq!(doc, expected, "{name}");
    }
    assert_snapshot!(
        "v1-sample",
        describe(&load(&fixture("sample.gustave")).expect("load"))
    );
    let blobs = fixture("blobs.gustave");
    assert_eq!(list_blobs(&blobs).expect("list").len(), 2);
    for b in BLOBS {
        let h = gustave_storage::blob_hash(b);
        assert_eq!(get_blob(&blobs, &h).expect("get").as_deref(), Some(b));
    }
}

#[test]
fn v1_fixtures_open_and_save_without_rewrite() {
    for name in ["sample.gustave", "blobs.gustave", "empty.gustave"] {
        let (_d, path) = copy(name);
        let report = upgrade_file(&path).expect("upgrade");
        assert!(report.applied.is_empty(), "v1 is current");
        let (mut store, doc) = Store::open(&path).expect("open");
        let r = store.save(&doc).expect("save");
        assert_eq!(r.rows_changed, 0, "{name}: {r:?}");
        assert_eq!(save_incremental(&doc, &path).expect("save").rows_changed, 0);
    }
}

fn rename_note(tx: &Transaction<'_>) -> Result<(), StorageError> {
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, props FROM objects")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?
    };
    for (id, props) in rows {
        let mut v: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&props).map_err(|e| StorageError::Corrupt(e.to_string()))?;
        if let Some(note) = v.shift_remove("note") {
            v.insert("comment".into(), note);
            tx.execute(
                "UPDATE objects SET props = ?1 WHERE id = ?2",
                [serde_json::Value::Object(v).to_string(), id],
            )?;
        }
    }
    Ok(())
}

fn add_meta(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('units_system', 'si')",
        [],
    )?;
    Ok(())
}

fn fail(_: &Transaction<'_>) -> Result<(), StorageError> {
    Err(StorageError::Corrupt("simulated failure".into()))
}

/// Synthetic future chain, to exercise the framework on real v1 files.
const TEST_CHAIN: &[Migration] = &[
    Migration {
        from: 2,
        description: "add units_system",
        apply: add_meta,
    },
    Migration {
        from: 1,
        description: "rename note → comment",
        apply: rename_note,
    },
];

#[test]
fn migration_chain_upgrades_v1_files() {
    let (_d, path) = copy("sample.gustave");
    let report = upgrade_file_with(&path, TEST_CHAIN, 3).expect("upgrade");
    assert_eq!((report.from, report.to), (1, 3));
    assert_eq!(
        report.applied,
        vec![
            "1 → 2: rename note → comment".to_string(),
            "2 → 3: add units_system".to_string()
        ]
    );
    let c = Connection::open(&path).expect("open");
    let version: u32 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("v");
    assert_eq!(version, 3);
    let meta_version: String = c
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .expect("meta");
    assert_eq!(meta_version, "3");
    let props: String = c
        .query_row("SELECT props FROM objects WHERE name = 'Box1'", [], |r| {
            r.get(0)
        })
        .expect("props");
    assert!(props.contains("\"comment\"") && !props.contains("\"note\""));
    // This build only knows version 1: the upgraded file is refused, not misread.
    assert!(matches!(
        load(&path),
        Err(StorageError::TooNew {
            found: 3,
            supported: SCHEMA_VERSION
        })
    ));
}

#[test]
fn failed_migration_leaves_the_file_untouched() {
    let (_d, path) = copy("sample.gustave");
    let before = std::fs::read(&path).expect("read");
    let chain = [
        TEST_CHAIN[1],
        Migration {
            from: 2,
            description: "boom",
            apply: fail,
        },
    ];
    let err = upgrade_file_with(&path, &chain, 3).expect_err("fails");
    assert!(
        matches!(&err, StorageError::Migration { from: 1, message } if message.contains("2 → 3")),
        "{err}"
    );
    assert_eq!(std::fs::read(&path).expect("read"), before);
    // In-memory chains roll back as a whole too.
    let mut c = Connection::open(&path).expect("open");
    assert!(migrate_to(&mut c, &chain, 3).is_err());
    let v: u32 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("v");
    assert_eq!(v, 1);
    // A gap in the chain is reported.
    let err = migrate_to(&mut c, &TEST_CHAIN[..1], 3).expect_err("gap");
    assert!(
        err.to_string().contains("no migration from version 1"),
        "{err}"
    );
}

#[test]
fn newer_files_are_refused_everywhere() {
    let (_d, path) = copy("sample.gustave");
    Connection::open(&path)
        .expect("open")
        .execute_batch("PRAGMA user_version = 99;")
        .expect("bump");
    let before = std::fs::read(&path).expect("read");
    let too_new = |r: Result<(), StorageError>| {
        assert!(
            matches!(r, Err(StorageError::TooNew { found: 99, .. })),
            "{r:?}"
        )
    };
    too_new(load(&path).map(|_| ()));
    too_new(Store::open(&path).map(|_| ()));
    too_new(save_incremental(&sample_document(), &path).map(|_| ()));
    too_new(save(&sample_document(), &path));
    too_new(upgrade_file(&path).map(|_| ()));
    assert_eq!(std::fs::read(&path).expect("read"), before);
}
