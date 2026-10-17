//! Open container handle with incremental saves.

use crate::rows::{self, StoredState};
use crate::{LoadLimits, SaveReport, StorageError, blob_hash, migrate, open_rw};
use gustave_document::Document;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// An open `.gustave` file remembering what its last save wrote.
///
/// [`Store::save`] writes only the objects, metadata and staged blobs that changed since the
/// last save or load, in place and in one SQLite transaction, **without reading the file
/// back** (the digest of every stored row is kept in memory). If the file was modified by
/// someone else meanwhile (size, modification time or SQLite change counter differ), the stored rows are read
/// again before diffing, so the result is always correct.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    state: StoredState,
    fingerprint: Option<Fingerprint>,
    pending: Vec<(String, Vec<u8>)>,
}

/// Size, modification time and SQLite "file change counter" (header bytes 24..28,
/// incremented by every write transaction in rollback-journal mode).
type Fingerprint = (u64, Option<SystemTime>, [u8; 4]);

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    use std::io::Read;
    let m = std::fs::metadata(path).ok()?;
    let mut header = [0u8; 28];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    Some((
        m.len(),
        m.modified().ok(),
        [header[24], header[25], header[26], header[27]],
    ))
}

impl Store {
    /// Opens a file and loads its document. An older file is migrated in place first (in
    /// one transaction).
    pub fn open(path: &Path) -> Result<(Store, Document), StorageError> {
        Self::open_with_limits(path, LoadLimits::default())
    }

    /// [`Store::open`] with explicit limits.
    pub fn open_with_limits(
        path: &Path,
        limits: LoadLimits,
    ) -> Result<(Store, Document), StorageError> {
        // Refuses foreign and newer files before any write.
        let version = migrate::file_version(path)?;
        if version != gustave_document::SCHEMA_VERSION {
            crate::upgrade_file(path)?;
        }
        let conn = crate::open_ro(path)?;
        let doc = rows::read_document(&conn, limits)?;
        let state = rows::read_state(&conn)?;
        drop(conn);
        Ok((
            Store {
                path: path.to_path_buf(),
                state,
                fingerprint: fingerprint(path),
                pending: Vec::new(),
            },
            doc,
        ))
    }

    /// Creates (or overwrites the objects of) a file with `doc`.
    pub fn create(path: &Path, doc: &Document) -> Result<(Store, SaveReport), StorageError> {
        let mut store = Store {
            path: path.to_path_buf(),
            state: StoredState::default(),
            fingerprint: None,
            pending: Vec::new(),
        };
        let report = store.save(doc)?;
        Ok((store, report))
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stages a blob, written at the next [`Store::save`] if the file does not already hold
    /// it. Returns its hash.
    pub fn add_blob(&mut self, data: Vec<u8>) -> String {
        let hash = blob_hash(&data);
        if !self.pending.iter().any(|(h, _)| *h == hash) {
            self.pending.push((hash.clone(), data));
        }
        hash
    }

    /// Number of staged blobs.
    pub fn pending_blobs(&self) -> usize {
        self.pending.len()
    }

    /// Writes what changed since the last save or load.
    pub fn save(&mut self, doc: &Document) -> Result<SaveReport, StorageError> {
        let mut conn = open_rw(&self.path)?;
        let migrations = migrate::migrate_connection(&mut conn, migrate::MIGRATIONS)?;
        let trusted = self.fingerprint.is_some()
            && self.fingerprint == fingerprint(&self.path)
            && migrations.is_empty();
        let known = trusted.then_some(&self.state);
        let (mut report, state) = rows::write_document(&mut conn, doc, known, &self.pending)?;
        conn.close().map_err(|(_, e)| e)?;
        report.migrations = migrations;
        self.state = state;
        self.pending.clear();
        self.fingerprint = fingerprint(&self.path);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_document::Value;
    use gustave_testkit::{DocBuilder, sample_document};

    #[test]
    fn store_saves_only_changes_and_blobs_once() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("s.gustave");
        let mut doc = sample_document();
        let (mut store, first) = Store::create(&path, &doc).expect("create");
        assert_eq!(first.objects_inserted, doc.len());

        let h = store.add_blob(vec![7; 100_000]);
        assert_eq!(store.add_blob(vec![7; 100_000]), h);
        assert_eq!(store.pending_blobs(), 1);
        let r = store.save(&doc).expect("blob save");
        assert_eq!((r.blobs_written, r.blob_bytes_written), (1, 100_000));
        assert_eq!(r.objects_written(), 0);
        assert_eq!(r.rows_changed, 1);

        let id = doc.by_name("width").expect("width").id;
        doc.transact("w", "test", |tx| {
            tx.set(id, "value", Some(Value::Expr("90 mm".into())))
        })
        .expect("edit");
        store.add_blob(vec![7; 100_000]); // already stored
        let r = store.save(&doc).expect("edit save");
        assert_eq!(r.objects_updated, 1);
        assert_eq!(r.blobs_written, 0);
        assert_eq!(crate::load(&path).expect("load"), doc);
        assert_eq!(
            crate::get_blob(&path, &h).expect("blob").map(|b| b.len()),
            Some(100_000)
        );

        // Reopen: same state, nothing to write.
        let (mut again, loaded) = Store::open(&path).expect("open");
        assert_eq!(loaded, doc);
        assert_eq!(again.save(&loaded).expect("noop").rows_changed, 0);
    }

    #[test]
    fn external_modification_is_detected() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("x.gustave");
        let doc = DocBuilder::new("A").param("a", "1 mm").build();
        let (mut store, _) = Store::create(&path, &doc).expect("create");
        // Someone else rewrites the file with another document.
        let other = DocBuilder::new("B")
            .ids(gustave_testkit::IdGen::Seeded(9))
            .param("b", "2 mm")
            .build();
        crate::save(&other, &path).expect("other save");
        let r = store.save(&doc).expect("save");
        assert_eq!((r.objects_inserted, r.objects_deleted), (1, 1));
        assert_eq!(crate::load(&path).expect("load"), doc);
    }
}
