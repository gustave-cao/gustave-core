//! SQLite container for `.gustave` documents.
//!
//! A `.gustave` file is a single SQLite database (public-domain, stable format) with:
//! - `meta(key, value)` — document metadata;
//! - `objects(seq, id, kind, name, suppressed, inputs, props)` — the object graph, properties
//!   in the canonical JSON form of [`gustave_document::Value`];
//! - `blobs(hash, size, data)` — content-addressed binary data (BLAKE3), e.g. imported
//!   geometry, meshes, thumbnails.
//!
//! # Saving
//!
//! - [`save`] is atomic: the file is copied next to the target, updated, then renamed over
//!   it. Only the rows that changed are written in the copy.
//! - [`save_incremental`] updates the file **in place** in one SQLite transaction (atomic
//!   and crash-safe through SQLite's rollback journal), writing only the objects, metadata
//!   and blobs that changed, without copying the file: the cost is proportional to the
//!   changes, not to the file size (large blobs are never rewritten).
//! - [`Store`] keeps the state of the last save in memory, so that a save does not even
//!   need to read the file back to find what changed; it also stages blobs.
//!
//! Every save returns (or can return) a [`SaveReport`] measuring what was written.
//!
//! # Versions and migrations
//!
//! `PRAGMA user_version` holds the schema version of the file. [`load`] refuses newer
//! files and migrates older ones **in memory** (the file is not modified);
//! [`upgrade_file`] migrates a file on disk atomically. See [`migrate`].
//!
//! # Robustness
//!
//! Files are untrusted input: loading never panics and refuses corrupted or hostile files
//! with an error ([`StorageError::Corrupt`], [`StorageError::Limit`]…). Sizes are bounded
//! by [`LoadLimits`]; JSON nesting is bounded by the JSON parser (depth 128). The crate is
//! exercised by property-based robustness tests (random and mutated files) and by
//! `cargo-fuzz` targets in `fuzz/`.

pub mod migrate;
mod rows;
mod store;

pub use migrate::{Migration, UpgradeReport, file_version, upgrade_file};
pub use store::Store;

use gustave_document::{Document, SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// SQLite `application_id` identifying Gustave files ("GSTV").
pub const APPLICATION_ID: i32 = 0x4753_5456;

/// Storage errors.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StorageError {
    /// SQLite error.
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    /// I/O error.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// The file is not a Gustave document.
    #[error("not a Gustave document: {0}")]
    NotGustave(String),
    /// Corrupted content.
    #[error("corrupted document: {0}")]
    Corrupt(String),
    /// Document model error.
    #[error(transparent)]
    Doc(#[from] gustave_document::DocError),
    /// The file was written by a newer version of Gustave.
    #[error("document schema version {found} is newer than the supported version {supported}")]
    TooNew {
        /// Version of the file.
        found: u32,
        /// Newest version this build reads.
        supported: u32,
    },
    /// A migration step failed or no migration path exists.
    #[error("cannot migrate from schema version {from}: {message}")]
    Migration {
        /// Version of the file.
        from: u32,
        /// Reason.
        message: String,
    },
    /// A size limit of [`LoadLimits`] is exceeded.
    #[error("limit exceeded: {0}")]
    Limit(String),
}

/// Size limits applied when loading (protection against hostile files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadLimits {
    /// Maximum number of objects.
    pub max_objects: u64,
    /// Maximum size of one object's serialized properties or inputs (bytes).
    pub max_row_bytes: u64,
    /// Maximum size of one metadata value (bytes).
    pub max_meta_bytes: u64,
}

impl Default for LoadLimits {
    fn default() -> Self {
        Self {
            max_objects: 5_000_000,
            max_row_bytes: 256 * 1024 * 1024,
            max_meta_bytes: 1024 * 1024,
        }
    }
}

/// What a save wrote (measured: `rows_changed` is counted by SQLite itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveReport {
    /// Objects added since the last save.
    pub objects_inserted: usize,
    /// Objects whose content changed (rewritten).
    pub objects_updated: usize,
    /// Objects whose position only changed (`seq` updated).
    pub objects_reordered: usize,
    /// Objects removed.
    pub objects_deleted: usize,
    /// Objects left untouched.
    pub objects_unchanged: usize,
    /// Whether the metadata rows were rewritten.
    pub meta_written: bool,
    /// Blobs written (new content only).
    pub blobs_written: usize,
    /// Bytes of blob data written.
    pub blob_bytes_written: u64,
    /// Rows inserted, updated or deleted, as counted by SQLite.
    pub rows_changed: u64,
    /// Bytes copied before writing (atomic copy-and-rename saves only).
    pub bytes_copied: u64,
    /// Migrations applied to the existing file before writing.
    pub migrations: Vec<String>,
}

impl SaveReport {
    /// Objects written (inserted + updated).
    pub fn objects_written(&self) -> usize {
        self.objects_inserted + self.objects_updated
    }
}

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS objects (
    seq INTEGER NOT NULL,
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    suppressed INTEGER NOT NULL DEFAULT 0,
    inputs TEXT NOT NULL DEFAULT '[]',
    props TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS blobs (hash TEXT PRIMARY KEY, size INTEGER NOT NULL, data BLOB NOT NULL);
";

/// Content hash of a blob (`b3:<hex>`).
pub fn blob_hash(data: &[u8]) -> String {
    format!("b3:{}", blake3::hash(data).to_hex())
}

/// Saves a document atomically (copy, update, rename), keeping existing blobs of the
/// target file. An older file is migrated in the copy.
pub fn save(doc: &Document, path: &Path) -> Result<(), StorageError> {
    save_atomic(doc, path).map(|_| ())
}

/// [`save`], returning what was written.
pub fn save_atomic(doc: &Document, path: &Path) -> Result<SaveReport, StorageError> {
    let tmp = tmp_path(path);
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    let mut copied = 0;
    if path.exists() {
        copied = std::fs::copy(path, &tmp)?;
    }
    let result = (|| -> Result<SaveReport, StorageError> {
        let mut conn = open_rw(&tmp)?;
        let migrations = migrate::migrate_connection(&mut conn, migrate::MIGRATIONS)?;
        let mut report = rows::write_document(&mut conn, doc, None, &[])?.0;
        report.bytes_copied = copied;
        report.migrations = migrations;
        conn.close().map_err(|(_, e)| e)?;
        Ok(report)
    })();
    match result {
        Ok(report) => {
            std::fs::rename(&tmp, path)?;
            Ok(report)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Saves a document **in place**, in one SQLite transaction, writing only what changed
/// (compared with the file's current content). Creates the file if needed. An older file
/// is migrated first, in the same transaction.
pub fn save_incremental(doc: &Document, path: &Path) -> Result<SaveReport, StorageError> {
    let mut conn = open_rw(path)?;
    let migrations = migrate::migrate_connection(&mut conn, migrate::MIGRATIONS)?;
    let mut report = rows::write_document(&mut conn, doc, None, &[])?.0;
    report.migrations = migrations;
    conn.close().map_err(|(_, e)| e)?;
    Ok(report)
}

/// Loads a document with the default [`LoadLimits`].
pub fn load(path: &Path) -> Result<Document, StorageError> {
    load_with_limits(path, LoadLimits::default())
}

/// Loads a document. A file of an older schema version is migrated in memory (the file
/// itself is left unchanged; see [`upgrade_file`]).
pub fn load_with_limits(path: &Path, limits: LoadLimits) -> Result<Document, StorageError> {
    let conn = open_ro(path)?;
    let version = migrate::connection_version(&conn)?;
    if version == SCHEMA_VERSION {
        return rows::read_document(&conn, limits);
    }
    if version > SCHEMA_VERSION {
        return Err(StorageError::TooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    let mut mem = Connection::open_in_memory()?;
    {
        let backup = rusqlite::backup::Backup::new(&conn, &mut mem)?;
        backup.run_to_completion(256, std::time::Duration::ZERO, None)?;
    }
    migrate::migrate_connection(&mut mem, migrate::MIGRATIONS)?;
    rows::read_document(&mem, limits)
}

/// Stores a blob in an existing `.gustave` file; returns its hash.
pub fn put_blob(path: &Path, data: &[u8]) -> Result<String, StorageError> {
    let conn = open_rw(path)?;
    let hash = blob_hash(data);
    conn.execute(
        "INSERT OR IGNORE INTO blobs (hash, size, data) VALUES (?1, ?2, ?3)",
        params![hash, data.len() as i64, data],
    )?;
    Ok(hash)
}

/// Reads a blob by hash, verifying its integrity.
pub fn get_blob(path: &Path, hash: &str) -> Result<Option<Vec<u8>>, StorageError> {
    let conn = open_ro(path)?;
    let data: Option<Vec<u8>> = conn
        .query_row("SELECT data FROM blobs WHERE hash = ?1", [hash], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(d) = &data {
        if blob_hash(d) != hash {
            return Err(StorageError::Corrupt(format!(
                "blob {hash} fails its integrity check"
            )));
        }
    }
    Ok(data)
}

/// Lists blob hashes and sizes.
pub fn list_blobs(path: &Path) -> Result<Vec<(String, u64)>, StorageError> {
    let conn = open_ro(path)?;
    let mut stmt = conn.prepare("SELECT hash, size FROM blobs ORDER BY hash")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Opens (or creates) a container for writing. A new file gets the current version.
pub(crate) fn open_rw(path: &Path) -> Result<Connection, StorageError> {
    let conn = Connection::open(path)?;
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let has_tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    if has_tables > 0 && app_id != APPLICATION_ID {
        return Err(StorageError::NotGustave(path.display().to_string()));
    }
    if has_tables == 0 {
        conn.execute_batch(&format!(
            "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {SCHEMA_VERSION};"
        ))?;
    }
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

/// Opens an existing container read-only and checks its application id.
pub(crate) fn open_ro(path: &Path) -> Result<Connection, StorageError> {
    if !path.exists() {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} does not exist", path.display()),
        )));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    check_app_id(&conn, path)?;
    Ok(conn)
}

fn check_app_id(conn: &Connection, path: &Path) -> Result<(), StorageError> {
    let app_id: i32 = conn
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .map_err(|_| StorageError::NotGustave(path.display().to_string()))?;
    if app_id != APPLICATION_ID {
        return Err(StorageError::NotGustave(path.display().to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_document::{Object, Value};
    use gustave_testkit::{DocBuilder, sample_document};

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("part.gustave");
        let doc = sample_document();
        save(&doc, &path).expect("save");
        let back = load(&path).expect("load");
        assert_eq!(doc, back);
        // Save again over the existing file (atomic replace): nothing to write.
        let report = save_atomic(&back, &path).expect("save twice");
        assert_eq!(report.objects_written(), 0);
        assert_eq!(report.rows_changed, 0);
        assert!(report.bytes_copied > 0);
        assert_eq!(load(&path).expect("load"), doc);
    }

    #[test]
    fn blobs_are_content_addressed_and_survive_saves() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("part.gustave");
        save(&sample_document(), &path).expect("save");
        let h1 = put_blob(&path, b"mesh data").expect("put");
        let h2 = put_blob(&path, b"mesh data").expect("put");
        assert_eq!(h1, h2);
        save(&sample_document(), &path).expect("resave");
        assert_eq!(
            get_blob(&path, &h1).expect("get").as_deref(),
            Some(&b"mesh data"[..])
        );
        assert_eq!(list_blobs(&path).expect("list").len(), 1);
        assert!(get_blob(&path, "b3:00").expect("get").is_none());
    }

    #[test]
    fn rejects_foreign_files() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("other.db");
        let c = Connection::open(&path).expect("open");
        c.execute_batch("CREATE TABLE t (x INTEGER);")
            .expect("create");
        drop(c);
        assert!(matches!(load(&path), Err(StorageError::NotGustave(_))));
        assert!(matches!(
            save(&sample_document(), &path),
            Err(StorageError::NotGustave(_))
        ));
        let txt = dir.path().join("x.gustave");
        std::fs::write(&txt, "not sqlite").expect("write");
        assert!(load(&txt).is_err());
    }

    #[test]
    fn incremental_save_writes_only_changes() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("part.gustave");
        let mut b = DocBuilder::new("Many");
        for i in 0..200 {
            b = b.param(&format!("p{i}"), &format!("{i} mm"));
        }
        let mut doc = b.build();
        let first = save_incremental(&doc, &path).expect("first");
        assert_eq!(first.objects_inserted, 200);
        assert!(first.meta_written);

        let again = save_incremental(&doc, &path).expect("again");
        assert_eq!(again.objects_written(), 0);
        assert_eq!(again.objects_unchanged, 200);
        assert_eq!(again.rows_changed, 0);
        assert!(!again.meta_written);

        let id = doc.by_name("p7").expect("p7").id;
        doc.transact("edit", "test", |tx| {
            tx.set(id, "value", Some(Value::Expr("70 mm".into())))?;
            tx.add(Object::new("core.parameter", "extra").with("value", Value::Int(1)))?;
            Ok::<_, gustave_document::DocError>(())
        })
        .expect("edit");
        let edit = save_incremental(&doc, &path).expect("edit save");
        assert_eq!(edit.objects_updated, 1);
        assert_eq!(edit.objects_inserted, 1);
        assert_eq!(edit.objects_unchanged, 199);
        // One delete + one insert for the update, one insert for the new object.
        assert_eq!(edit.rows_changed, 3);
        assert_eq!(load(&path).expect("load"), doc);

        let gone = doc.by_name("p3").expect("p3").id;
        doc.transact("rm", "test", |tx| {
            tx.remove(gone)?;
            Ok::<_, gustave_document::DocError>(())
        })
        .expect("rm");
        let rm = save_incremental(&doc, &path).expect("rm save");
        assert_eq!(rm.objects_deleted, 1);
        // `seq` only has to increase: the following objects are not renumbered.
        assert_eq!(rm.objects_written(), 0);
        assert_eq!(rm.objects_reordered, 0);
        assert_eq!(rm.rows_changed, 1);
        assert_eq!(load(&path).expect("load"), doc);
    }

    #[test]
    fn rollback_bar_insertions_and_moves_roundtrip_with_few_rows() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("tree.gustave");
        let mut b = DocBuilder::new("Tree");
        for i in 0..20 {
            b = b.param(&format!("p{i}"), &format!("{i} mm"));
        }
        let mut doc = b.build();
        save_incremental(&doc, &path).expect("save");
        let (p5, p10) = (
            doc.by_name("p5").expect("p5").id,
            doc.by_name("p10").expect("p10").id,
        );
        doc.transact("bar", "test", |tx| tx.set_rollback(Some(p10)))
            .expect("bar");
        doc.transact("insert", "test", |tx| {
            tx.add(Object::new("core.parameter", "inserted").with("value", Value::Int(1)))
        })
        .expect("insert");
        let r = save_incremental(&doc, &path).expect("save insert");
        assert!(r.meta_written, "the bar is a metadata row");
        assert_eq!(r.objects_inserted, 1);
        assert_eq!(r.objects_reordered, 0, "the new object goes in a `seq` gap");
        let back = load(&path).expect("load");
        assert_eq!(back, doc);
        assert_eq!(back.rollback(), Some(p10));
        assert_eq!(
            back.position(back.by_name("inserted").expect("i").id),
            Some(10)
        );

        doc.transact("move", "test", |tx| tx.move_after(p5, p10))
            .expect("move");
        let r = save_incremental(&doc, &path).expect("save move");
        assert_eq!((r.objects_reordered, r.objects_written()), (1, 0));
        assert_eq!(r.rows_changed, 1, "only the moved row gets a new `seq`");
        assert_eq!(load(&path).expect("load"), doc);

        doc.transact("end", "test", |tx| tx.set_rollback(None))
            .expect("end");
        save(&doc, &path).expect("atomic save");
        let back = load(&path).expect("load");
        assert_eq!(back.rollback(), None);
        assert_eq!(back, doc);
    }

    #[test]
    fn renames_that_swap_names_are_saved() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("swap.gustave");
        let mut doc = DocBuilder::new("Swap")
            .param("a", "1 mm")
            .param("b", "2 mm")
            .build();
        save_incremental(&doc, &path).expect("save");
        let (a, b) = (
            doc.by_name("a").expect("a").id,
            doc.by_name("b").expect("b").id,
        );
        doc.transact("swap", "test", |tx| {
            tx.rename(a, "tmp")?;
            tx.rename(b, "a")?;
            tx.rename(a, "b")?;
            Ok::<_, gustave_document::DocError>(())
        })
        .expect("swap");
        let r = save_incremental(&doc, &path).expect("save swap");
        assert_eq!(r.objects_updated, 2);
        assert_eq!(load(&path).expect("load"), doc);
    }
}
