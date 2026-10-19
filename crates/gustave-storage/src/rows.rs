//! Row-level reading and differential writing of documents.
//!
//! Écriture différentielle : chaque objet est sérialisé en une ligne ; une empreinte BLAKE3
//! de son contenu (hors `seq`) est comparée à celle de la ligne existante (lue dans le
//! fichier, ou mémorisée par [`crate::Store`]). Seules les lignes nouvelles ou modifiées
//! sont écrites, les lignes disparues supprimées.
//!
//! Ordre : `seq` doit seulement être croissant dans l'ordre du document (pas contigu). On
//! garde la plus longue sous-suite croissante des `seq` existants et on place les autres
//! objets dans les intervalles (pas de [`SEQ_STEP`] pour les nouveaux) : une suppression ou
//! un ajout ne renumérote rien. Si un intervalle est trop petit, tout est renuméroté.

use crate::{LoadLimits, SaveReport, StorageError};
use gustave_document::{Document, Metadata, Object, ObjectId, Value};
use indexmap::IndexMap;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

/// Spacing of newly allocated `seq` values.
pub(crate) const SEQ_STEP: i64 = 1024;

/// Content digest of one stored row (everything but `seq`).
pub(crate) type Digest = [u8; 32];

/// What is known about the stored rows: id → (seq, digest), plus the metadata digest.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct StoredState {
    pub objects: HashMap<String, (i64, Digest)>,
    pub meta: Option<Digest>,
}

struct Row {
    id: String,
    kind: String,
    name: String,
    suppressed: i64,
    inputs: String,
    props: String,
}

fn corrupt(e: impl std::fmt::Display) -> StorageError {
    StorageError::Corrupt(e.to_string())
}

fn row_digest(kind: &str, name: &str, suppressed: i64, inputs: &str, props: &str) -> Digest {
    let mut h = blake3::Hasher::new();
    for part in [
        kind.as_bytes(),
        name.as_bytes(),
        inputs.as_bytes(),
        props.as_bytes(),
    ] {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.update(&suppressed.to_le_bytes());
    *h.finalize().as_bytes()
}

/// Metadata rows; `rollback` (first object below the rollback bar) only when the bar is
/// not at the end.
fn meta_rows(meta: &Metadata) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        ("id", meta.id.to_string()),
        ("title", meta.title.clone()),
        ("schema_version", meta.schema_version.to_string()),
        ("length_unit", meta.length_unit.clone()),
        ("angle_unit", meta.angle_unit.clone()),
    ];
    if let Some(r) = meta.rollback {
        rows.push(("rollback", r.to_string()));
    }
    rows
}

fn meta_digest<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Digest {
    let mut sorted: Vec<(&str, &str)> = rows.into_iter().collect();
    sorted.sort();
    let mut h = blake3::Hasher::new();
    for (k, v) in sorted {
        for part in [k.as_bytes(), v.as_bytes()] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part);
        }
    }
    *h.finalize().as_bytes()
}

fn row_of(o: &Object) -> Result<Row, StorageError> {
    let inputs: Vec<String> = o.inputs.iter().map(ToString::to_string).collect();
    Ok(Row {
        id: o.id.to_string(),
        kind: o.kind.clone(),
        name: o.name.clone(),
        suppressed: i64::from(o.suppressed),
        inputs: serde_json::to_string(&inputs).map_err(corrupt)?,
        props: serde_json::to_string(&o.props).map_err(corrupt)?,
    })
}

/// Reads the stored state from the file (one pass over the rows, no blob data).
pub(crate) fn read_state(conn: &Connection) -> Result<StoredState, StorageError> {
    let mut objects = HashMap::new();
    let mut stmt =
        conn.prepare("SELECT id, seq, kind, name, suppressed, inputs, props FROM objects")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let digest = row_digest(
            &r.get::<_, String>(2)?,
            &r.get::<_, String>(3)?,
            r.get(4)?,
            &r.get::<_, String>(5)?,
            &r.get::<_, String>(6)?,
        );
        objects.insert(id, (r.get(1)?, digest));
    }
    let mut stmt = conn.prepare("SELECT key, value FROM meta")?;
    let meta: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let meta =
        (!meta.is_empty()).then(|| meta_digest(meta.iter().map(|(k, v)| (k.as_str(), v.as_str()))));
    Ok(StoredState { objects, meta })
}

/// Target `seq` of each position, keeping as many existing values as possible.
pub(crate) fn plan_seqs(existing: &[Option<i64>]) -> Vec<i64> {
    let n = existing.len();
    // Longest strictly increasing subsequence of the existing seqs (patience sorting).
    let mut tails: Vec<usize> = Vec::new(); // index of the smallest tail of each length
    let mut prev: Vec<Option<usize>> = vec![None; n];
    for (i, s) in existing.iter().enumerate() {
        let Some(s) = *s else { continue };
        let k = tails.partition_point(|&t| existing[t].is_some_and(|v| v < s));
        prev[i] = k.checked_sub(1).map(|k| tails[k]);
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut keep = vec![false; n];
    let mut cur = tails.last().copied();
    while let Some(i) = cur {
        keep[i] = true;
        cur = prev[i];
    }
    let mut out: Vec<i64> = (0..n)
        .map(|i| if keep[i] { existing[i].unwrap_or(0) } else { 0 })
        .collect();
    let mut i = 0;
    while i < n {
        if keep[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && !keep[i] {
            i += 1;
        }
        let k = (i - start) as i64;
        let lo = start.checked_sub(1).map(|j| out[j]);
        let hi = (i < n).then(|| out[i]);
        let values: Option<Vec<i64>> = match (lo, hi) {
            (None, None) => Some((1..=k).map(|j| j * SEQ_STEP).collect()),
            (Some(lo), None) => (1..=k)
                .map(|j| lo.checked_add(j.checked_mul(SEQ_STEP)?))
                .collect(),
            (None, Some(hi)) => (0..k)
                .map(|j| hi.checked_sub((k - j).checked_mul(SEQ_STEP)?))
                .collect(),
            (Some(lo), Some(hi)) => {
                let gap = hi.checked_sub(lo).unwrap_or(0);
                (gap > k).then(|| {
                    let step = gap / (k + 1);
                    (1..=k).map(|j| lo + step * j).collect()
                })
            }
        };
        match values {
            Some(v) => out[start..i].copy_from_slice(&v),
            // No room: renumber everything.
            None => return (1..=n as i64).map(|j| j * SEQ_STEP).collect(),
        }
    }
    out
}

/// Writes `doc` in one transaction, only where it differs from `known` (or, if `None`,
/// from the rows read from the file). Staged `blobs` are inserted if absent.
/// Returns the report and the new stored state.
pub(crate) fn write_document(
    conn: &mut Connection,
    doc: &Document,
    known: Option<&StoredState>,
    blobs: &[(String, Vec<u8>)],
) -> Result<(SaveReport, StoredState), StorageError> {
    let tx = conn.transaction()?;
    let before = tx.total_changes();
    let read;
    let state = match known {
        Some(s) => s,
        None => {
            read = read_state(&tx)?;
            &read
        }
    };
    let mut report = SaveReport::default();

    // Metadata.
    let meta = meta_rows(&doc.meta);
    let new_meta = meta_digest(meta.iter().map(|(k, v)| (*k, v.as_str())));
    if state.meta != Some(new_meta) {
        tx.execute("DELETE FROM meta", [])?;
        for (k, v) in &meta {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }
        report.meta_written = true;
    }
    let version: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != doc.meta.schema_version {
        tx.execute_batch(&format!(
            "PRAGMA user_version = {};",
            doc.meta.schema_version
        ))?;
    }

    // Objects.
    let rows: Vec<Row> = doc.objects().map(row_of).collect::<Result<_, _>>()?;
    let digests: Vec<Digest> = rows
        .iter()
        .map(|r| row_digest(&r.kind, &r.name, r.suppressed, &r.inputs, &r.props))
        .collect();
    let existing: Vec<Option<i64>> = rows
        .iter()
        .map(|r| state.objects.get(&r.id).map(|(s, _)| *s))
        .collect();
    let seqs = plan_seqs(&existing);
    let present: HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let mut new_state = StoredState {
        objects: HashMap::with_capacity(rows.len()),
        meta: Some(new_meta),
    };
    {
        let mut delete = tx.prepare("DELETE FROM objects WHERE id = ?1")?;
        for id in state.objects.keys() {
            if !present.contains(id.as_str()) {
                delete.execute([id])?;
                report.objects_deleted += 1;
            }
        }
        // Changed rows are deleted before any insert, so that names can be swapped.
        let mut to_insert = Vec::new();
        let mut reseq = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            match state.objects.get(&r.id) {
                None => {
                    to_insert.push(i);
                    report.objects_inserted += 1;
                }
                Some((_, d)) if *d != digests[i] => {
                    delete.execute([&r.id])?;
                    to_insert.push(i);
                    report.objects_updated += 1;
                }
                Some((s, _)) if *s != seqs[i] => {
                    reseq.push(i);
                    report.objects_reordered += 1;
                }
                Some(_) => report.objects_unchanged += 1,
            }
            new_state
                .objects
                .insert(r.id.clone(), (seqs[i], digests[i]));
        }
        let mut update = tx.prepare("UPDATE objects SET seq = ?1 WHERE id = ?2")?;
        for i in reseq {
            update.execute(params![seqs[i], rows[i].id])?;
        }
        let mut insert = tx.prepare(
            "INSERT INTO objects (seq, id, kind, name, suppressed, inputs, props)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for i in to_insert {
            let r = &rows[i];
            insert.execute(params![
                seqs[i],
                r.id,
                r.kind,
                r.name,
                r.suppressed,
                r.inputs,
                r.props
            ])?;
        }
        let mut blob =
            tx.prepare("INSERT OR IGNORE INTO blobs (hash, size, data) VALUES (?1, ?2, ?3)")?;
        for (hash, data) in blobs {
            if blob.execute(params![hash, data.len() as i64, data])? > 0 {
                report.blobs_written += 1;
                report.blob_bytes_written += data.len() as u64;
            }
        }
    }
    report.rows_changed = tx.total_changes() - before;
    tx.commit()?;
    Ok((report, new_state))
}

/// Reads the document, checking limits first.
pub(crate) fn read_document(
    conn: &Connection,
    limits: LoadLimits,
) -> Result<Document, StorageError> {
    let (count, max_row, max_meta): (i64, Option<i64>, Option<i64>) = conn.query_row(
        "SELECT (SELECT count(*) FROM objects),
                (SELECT max(max(length(CAST(props AS BLOB))), max(length(CAST(inputs AS BLOB))))
                   FROM objects),
                (SELECT max(length(CAST(value AS BLOB))) FROM meta)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if count as u64 > limits.max_objects {
        return Err(StorageError::Limit(format!(
            "{count} objects (maximum {})",
            limits.max_objects
        )));
    }
    if max_row.unwrap_or(0) as u64 > limits.max_row_bytes {
        return Err(StorageError::Limit(format!(
            "an object row is {} bytes (maximum {})",
            max_row.unwrap_or(0),
            limits.max_row_bytes
        )));
    }
    if max_meta.unwrap_or(0) as u64 > limits.max_meta_bytes {
        return Err(StorageError::Limit(format!(
            "a metadata value is {} bytes (maximum {})",
            max_meta.unwrap_or(0),
            limits.max_meta_bytes
        )));
    }
    let get = |k: &str| -> Result<String, StorageError> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StorageError::Corrupt(format!("missing metadata `{k}`")))
    };
    let meta = Metadata {
        id: get("id")?.parse().map_err(corrupt)?,
        title: get("title")?,
        schema_version: get("schema_version")?.parse().map_err(corrupt)?,
        length_unit: get("length_unit")?,
        angle_unit: get("angle_unit")?,
        rollback: conn
            .query_row("SELECT value FROM meta WHERE key = 'rollback'", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .map(|v| v.parse::<ObjectId>().map_err(corrupt))
            .transpose()?,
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
    let mut ids = HashSet::new();
    for row in rows {
        let (id, kind, name, suppressed, inputs, props) = row?;
        let id = id.parse::<ObjectId>().map_err(corrupt)?;
        if !ids.insert(id) {
            return Err(StorageError::Corrupt(format!("duplicate object id {id}")));
        }
        let inputs: Vec<String> = serde_json::from_str(&inputs).map_err(corrupt)?;
        objects.push(Object {
            id,
            kind,
            name,
            suppressed: suppressed != 0,
            inputs: inputs
                .iter()
                .map(|s| s.parse::<ObjectId>().map_err(corrupt))
                .collect::<Result<_, _>>()?,
            props: serde_json::from_str::<IndexMap<String, Value>>(&props).map_err(corrupt)?,
        });
    }
    Ok(Document::from_parts(meta, objects)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(existing: &[Option<i64>]) -> Vec<i64> {
        let out = plan_seqs(existing);
        assert!(
            out.windows(2).all(|w| w[0] < w[1]),
            "{existing:?} → {out:?}"
        );
        out
    }

    #[test]
    fn seqs_keep_existing_values() {
        // Deletion: nothing moves.
        assert_eq!(check(&[Some(0), Some(2), Some(3)]), vec![0, 2, 3]);
        // Append and prepend.
        assert_eq!(check(&[Some(5), None]), vec![5, 5 + SEQ_STEP]);
        assert_eq!(check(&[None, Some(5)]), vec![5 - SEQ_STEP, 5]);
        // Insertion in a gap.
        assert_eq!(check(&[Some(0), None, Some(1024)]), vec![0, 512, 1024]);
        // No room between contiguous values: full renumbering.
        assert_eq!(
            check(&[Some(0), None, Some(1)]),
            vec![SEQ_STEP, 2 * SEQ_STEP, 3 * SEQ_STEP]
        );
        // A moved object gets a new value, the others keep theirs.
        let out = check(&[Some(0), Some(3000), Some(1024), Some(2048)]);
        assert_eq!((out[0], out[2], out[3]), (0, 1024, 2048));
        assert!(check(&[]).is_empty());
    }
}
