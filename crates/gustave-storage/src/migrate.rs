//! Schema migrations of `.gustave` files.
//!
//! Cadre : la version d'un fichier est `PRAGMA user_version` (égale au `schema_version` du
//! document, `gustave-spec/format/gustave-v1.md` §5). Une migration fait passer un fichier
//! de la version `n` à `n + 1` ; les étapes sont enchaînées dans **une seule transaction**
//! (tout ou rien) puis la version est mise à jour (pragma et métadonnée `schema_version`).
//! Un fichier plus récent que la version connue est refusé ([`StorageError::TooNew`]) ; un
//! trou dans la chaîne est une erreur explicite ([`StorageError::Migration`]).
//!
//! La version 1 est la première : [`MIGRATIONS`] est vide. Une nouvelle version du format
//! passe par une RFC (doc 09 §6) ; elle ajoutera ici une étape `1 → 2` et un fichier de
//! référence v2 dans `tests/fixtures/`. Les fichiers v1 de `tests/fixtures/v1/` doivent
//! rester lisibles par toutes les versions futures.

use crate::{StorageError, open_rw, tmp_path};
use gustave_document::SCHEMA_VERSION;
use rusqlite::{Connection, Transaction};
use std::path::Path;

/// One migration step: version `from` → `from + 1`.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// Version the step reads.
    pub from: u32,
    /// Human-readable description (reported to the user).
    pub description: &'static str,
    /// Rewrites the database inside the migration transaction.
    pub apply: fn(&Transaction<'_>) -> Result<(), StorageError>,
}

/// Migrations of this build, in order. Version 1 is the first schema: no step yet.
pub const MIGRATIONS: &[Migration] = &[];

/// Result of [`upgrade_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeReport {
    /// Version before the upgrade.
    pub from: u32,
    /// Version after the upgrade.
    pub to: u32,
    /// Descriptions of the applied steps.
    pub applied: Vec<String>,
}

/// Schema version of a connection (`PRAGMA user_version`); `0` is refused as corrupt.
pub(crate) fn connection_version(conn: &Connection) -> Result<u32, StorageError> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match u32::try_from(v) {
        Ok(0) | Err(_) => Err(StorageError::Corrupt(format!("invalid schema version {v}"))),
        Ok(v) => Ok(v),
    }
}

/// Schema version of a `.gustave` file.
pub fn file_version(path: &Path) -> Result<u32, StorageError> {
    connection_version(&crate::open_ro(path)?)
}

/// Brings the database to [`SCHEMA_VERSION`] with `steps`, in one transaction. Returns the
/// descriptions of the applied steps (empty if already current).
pub fn migrate_connection(
    conn: &mut Connection,
    steps: &[Migration],
) -> Result<Vec<String>, StorageError> {
    migrate_to(conn, steps, SCHEMA_VERSION)
}

/// Brings the database to version `target` with `steps` (used with test chains).
pub fn migrate_to(
    conn: &mut Connection,
    steps: &[Migration],
    target: u32,
) -> Result<Vec<String>, StorageError> {
    let mut version = connection_version(conn)?;
    if version > target {
        return Err(StorageError::TooNew {
            found: version,
            supported: target,
        });
    }
    if version == target {
        return Ok(Vec::new());
    }
    let from = version;
    let tx = conn.transaction()?;
    let mut applied = Vec::new();
    while version < target {
        let step =
            steps
                .iter()
                .find(|s| s.from == version)
                .ok_or_else(|| StorageError::Migration {
                    from,
                    message: format!("no migration from version {version}"),
                })?;
        (step.apply)(&tx).map_err(|e| StorageError::Migration {
            from,
            message: format!("step {version} → {}: {e}", version + 1),
        })?;
        applied.push(format!("{version} → {}: {}", version + 1, step.description));
        version += 1;
    }
    tx.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [version.to_string()],
    )?;
    tx.execute_batch(&format!("PRAGMA user_version = {version};"))?;
    tx.commit()?;
    Ok(applied)
}

/// Migrates a file on disk to the current version, atomically (copy, migrate, rename).
/// Does nothing if the file is current.
pub fn upgrade_file(path: &Path) -> Result<UpgradeReport, StorageError> {
    upgrade_file_with(path, MIGRATIONS, SCHEMA_VERSION)
}

/// [`upgrade_file`] with an explicit migration chain and target version.
pub fn upgrade_file_with(
    path: &Path,
    steps: &[Migration],
    target: u32,
) -> Result<UpgradeReport, StorageError> {
    let from = file_version(path)?;
    if from == target {
        return Ok(UpgradeReport {
            from,
            to: target,
            applied: Vec::new(),
        });
    }
    let tmp = tmp_path(path);
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    std::fs::copy(path, &tmp)?;
    let result = (|| {
        let mut conn = open_rw(&tmp)?;
        let applied = migrate_to(&mut conn, steps, target)?;
        conn.close().map_err(|(_, e)| e)?;
        Ok::<_, StorageError>(applied)
    })();
    match result {
        Ok(applied) => {
            std::fs::rename(&tmp, path)?;
            Ok(UpgradeReport {
                from,
                to: target,
                applied,
            })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}
