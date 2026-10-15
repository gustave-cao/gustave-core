//! SQLite container for `.gustave` documents.
//!
//! A `.gustave` file is a single SQLite database (public-domain, stable format) with:
//! - `meta(key, value)` — document metadata;
//! - `objects(seq, id, kind, name, suppressed, inputs, props)` — the object graph, properties
//!   in the canonical JSON form of [`gustave_document::Value`];
//! - `blobs(hash, size, data)` — content-addressed binary data (BLAKE3), e.g. imported
//!   geometry, meshes, thumbnails.
//!
//! Saves are atomic: the file is written next to the target and renamed over it.

use gustave_document::{Document, Metadata, Object, ObjectId, Value};
use indexmap::IndexMap;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// SQLite `application_id` identifying Gustave files ("GSTV").
pub const APPLICATION_ID: i32 = 0x4753_5456;

/// Storage errors.
#[derive(Debug, Error)]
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
}

const SCHEMA: &str = "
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

/// Saves a document atomically, keeping existing blobs of the target file.
pub fn save(doc: &Document, path: &Path) -> Result<(), StorageError> {
    let tmp = tmp_path(path);
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    if path.exists() {
        std::fs::copy(path, &tmp)?;
    }
    let result = (|| -> Result<(), StorageError> {
        let mut conn = open_rw(&tmp)?;
        write_document(&mut conn, doc)?;
        conn.close().map_err(|(_, e)| e)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Loads a document.
pub fn load(path: &Path) -> Result<Document, StorageError> {
    if !path.exists() {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} does not exist", path.display()),
        )));
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_app_id(&conn, path)?;
    read_document(&conn)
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
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_app_id(&conn, path)?;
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
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_app_id(&conn, path)?;
    let mut stmt = conn.prepare("SELECT hash, size FROM blobs ORDER BY hash")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

fn open_rw(path: &Path) -> Result<Connection, StorageError> {
    let conn = Connection::open(path)?;
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let has_tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    if has_tables > 0 && app_id != APPLICATION_ID {
        return Err(StorageError::NotGustave(path.display().to_string()));
    }
    conn.execute_batch(&format!("PRAGMA application_id = {APPLICATION_ID};"))?;
    conn.execute_batch(SCHEMA)?;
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

fn write_document(conn: &mut Connection, doc: &Document) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM meta", [])?;
    tx.execute("DELETE FROM objects", [])?;
    let meta = &doc.meta;
    for (k, v) in [
        ("id", meta.id.to_string()),
        ("title", meta.title.clone()),
        ("schema_version", meta.schema_version.to_string()),
        ("length_unit", meta.length_unit.clone()),
        ("angle_unit", meta.angle_unit.clone()),
    ] {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![k, v],
        )?;
    }
    tx.execute_batch(&format!("PRAGMA user_version = {};", meta.schema_version))?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO objects (seq, id, kind, name, suppressed, inputs, props)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (seq, o) in doc.objects().enumerate() {
            let inputs: Vec<String> = o.inputs.iter().map(ToString::to_string).collect();
            let props = serde_json::to_string(&o.props)
                .map_err(|e| StorageError::Corrupt(e.to_string()))?;
            stmt.execute(params![
                seq as i64,
                o.id.to_string(),
                o.kind,
                o.name,
                o.suppressed as i64,
                serde_json::to_string(&inputs).map_err(|e| StorageError::Corrupt(e.to_string()))?,
                props
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn read_document(conn: &Connection) -> Result<Document, StorageError> {
    let get = |k: &str| -> Result<String, StorageError> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StorageError::Corrupt(format!("missing metadata `{k}`")))
    };
    let corrupt = |e: &dyn std::fmt::Display| StorageError::Corrupt(e.to_string());
    let meta = Metadata {
        id: get("id")?.parse().map_err(|e| corrupt(&e))?,
        title: get("title")?,
        schema_version: get("schema_version")?.parse().map_err(|e| corrupt(&e))?,
        length_unit: get("length_unit")?,
        angle_unit: get("angle_unit")?,
    };
    let mut stmt =
        conn.prepare("SELECT id, kind, name, suppressed, inputs, props FROM objects ORDER BY seq")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut objects = Vec::new();
    for row in rows {
        let (id, kind, name, suppressed, inputs, props) = row?;
        let inputs: Vec<String> = serde_json::from_str(&inputs).map_err(|e| corrupt(&e))?;
        objects.push(Object {
            id: id.parse::<ObjectId>().map_err(|e| corrupt(&e))?,
            kind,
            name,
            suppressed: suppressed != 0,
            inputs: inputs
                .iter()
                .map(|s| s.parse::<ObjectId>().map_err(|e| corrupt(&e)))
                .collect::<Result<_, _>>()?,
            props: serde_json::from_str::<IndexMap<String, Value>>(&props)
                .map_err(|e| corrupt(&e))?,
        });
    }
    Ok(Document::from_parts(meta, objects)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_units::Quantity;

    fn sample() -> Document {
        let mut doc = Document::new("Support moteur");
        doc.transact("init", "test", |tx| {
            let w = tx.add(
                Object::new("core.parameter", "width").with("value", Value::Expr("80 mm".into())),
            )?;
            tx.add(
                Object::new("design.box", "Box1")
                    .with("width", Value::Ref(w))
                    .with("height", Value::Quantity(Quantity::mm(12.5)))
                    .with("note", Value::Text("é – ünïcode".into()))
                    .with("data", Value::Json(serde_json::json!({"a": [1, 2]}))),
            )?;
            Ok::<_, gustave_document::DocError>(())
        })
        .expect("init");
        doc
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("part.gustave");
        let doc = sample();
        save(&doc, &path).expect("save");
        let back = load(&path).expect("load");
        assert_eq!(doc, back);
        // Save again over the existing file (atomic replace).
        save(&back, &path).expect("save twice");
        assert_eq!(load(&path).expect("load"), doc);
    }

    #[test]
    fn blobs_are_content_addressed_and_survive_saves() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("part.gustave");
        save(&sample(), &path).expect("save");
        let h1 = put_blob(&path, b"mesh data").expect("put");
        let h2 = put_blob(&path, b"mesh data").expect("put");
        assert_eq!(h1, h2);
        save(&sample(), &path).expect("resave");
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
            save(&sample(), &path),
            Err(StorageError::NotGustave(_))
        ));
        let txt = dir.path().join("x.gustave");
        std::fs::write(&txt, "not sqlite").expect("write");
        assert!(load(&txt).is_err());
    }
}
