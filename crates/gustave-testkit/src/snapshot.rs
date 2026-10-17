//! In-house snapshot testing of textual outputs.
//!
//! A snapshot is a plain text file `<crate>/tests/snapshots/<name>.snap` holding the
//! expected output, committed with the tests and reviewed in diffs like any other file.
//!
//! - [`assert_snapshot!`]`(name, text)` compares `text` with the stored snapshot;
//! - [`assert_json_snapshot!`]`(name, value)` does the same with pretty-printed JSON.
//!
//! When a snapshot is missing or differs, the new output is written next to it as
//! `<name>.snap.new` and the test fails with a line diff. Run the tests with
//! `GUSTAVE_BLESS=1` to accept the new outputs (snapshots are written, `.snap.new` files
//! removed). Line endings are normalized to `\n` and a final newline is ensured, so
//! snapshots are stable across platforms.
//!
//! Without the `insta` dependency on purpose: no review tool is needed (`git diff` shows the
//! change), and the format is a plain file usable by any reviewer.

use std::fmt;
use std::path::{Path, PathBuf};

/// Environment variable that accepts new snapshot outputs.
pub const BLESS_ENV: &str = "GUSTAVE_BLESS";

/// Snapshot mismatch.
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotError {
    /// Invalid snapshot name (allowed: ASCII letters, digits, `-`, `_`, `.`, `/` between
    /// segments).
    InvalidName(String),
    /// No stored snapshot (the output was written to `new_path`).
    Missing {
        /// Expected snapshot file.
        path: PathBuf,
        /// File holding the new output.
        new_path: PathBuf,
    },
    /// The output differs from the stored snapshot.
    Mismatch {
        /// Snapshot file.
        path: PathBuf,
        /// File holding the new output.
        new_path: PathBuf,
        /// Line diff (`-` stored, `+` new).
        diff: String,
    },
    /// I/O failure while reading or writing snapshots.
    Io(String),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SnapshotError::InvalidName(n) => write!(f, "invalid snapshot name `{n}`"),
            SnapshotError::Missing { path, new_path } => write!(
                f,
                "snapshot {} is missing; new output written to {} \
                 (run with {BLESS_ENV}=1 to accept it)",
                path.display(),
                new_path.display()
            ),
            SnapshotError::Mismatch {
                path,
                new_path,
                diff,
            } => write!(
                f,
                "snapshot {} differs (- stored, + new); new output written to {} \
                 (run with {BLESS_ENV}=1 to accept it)\n{diff}",
                path.display(),
                new_path.display()
            ),
            SnapshotError::Io(e) => write!(f, "snapshot i/o error: {e}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

/// Normalizes line endings and ensures a single final newline.
pub fn normalize(text: &str) -> String {
    let mut s = text.replace("\r\n", "\n");
    while s.ends_with("\n\n") {
        s.pop();
    }
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

fn is_bless() -> bool {
    std::env::var(BLESS_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Compares `actual` with the snapshot `name` stored under `<manifest_dir>/tests/snapshots`.
/// With `bless` (or `GUSTAVE_BLESS=1`), writes the snapshot instead.
pub fn check_snapshot_in(
    dir: &Path,
    name: &str,
    actual: &str,
    bless: bool,
) -> Result<(), SnapshotError> {
    if !valid_name(name) {
        return Err(SnapshotError::InvalidName(name.to_string()));
    }
    let path = dir.join(format!("{name}.snap"));
    let new_path = dir.join(format!("{name}.snap.new"));
    let actual = normalize(actual);
    let io = |e: std::io::Error| SnapshotError::Io(e.to_string());
    let stored = match std::fs::read_to_string(&path) {
        Ok(s) => Some(normalize(&s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io(e)),
    };
    if stored.as_deref() == Some(actual.as_str()) {
        if new_path.exists() {
            std::fs::remove_file(&new_path).map_err(io)?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    if bless {
        std::fs::write(&path, &actual).map_err(io)?;
        if new_path.exists() {
            std::fs::remove_file(&new_path).map_err(io)?;
        }
        return Ok(());
    }
    std::fs::write(&new_path, &actual).map_err(io)?;
    Err(match stored {
        None => SnapshotError::Missing { path, new_path },
        Some(stored) => SnapshotError::Mismatch {
            path,
            new_path,
            diff: line_diff(&stored, &actual),
        },
    })
}

/// [`check_snapshot_in`] for the snapshot directory of a crate
/// (`<manifest_dir>/tests/snapshots`), honouring `GUSTAVE_BLESS`.
pub fn check_snapshot(manifest_dir: &str, name: &str, actual: &str) -> Result<(), SnapshotError> {
    let dir = Path::new(manifest_dir).join("tests").join("snapshots");
    check_snapshot_in(&dir, name, actual, is_bless())
}

/// Asserts that a text matches the stored snapshot `tests/snapshots/<name>.snap` of the
/// calling crate.
///
/// ```no_run
/// gustave_testkit::assert_snapshot!("summary", "line 1\nline 2");
/// ```
#[macro_export]
macro_rules! assert_snapshot {
    ($name:expr, $actual:expr $(,)?) => {{
        let value = $actual;
        let actual: &str = ::core::convert::AsRef::<str>::as_ref(&value);
        if let Err(e) = $crate::snapshot::check_snapshot(env!("CARGO_MANIFEST_DIR"), $name, actual)
        {
            panic!("{e}");
        }
    }};
}

/// Asserts that a serializable value, pretty-printed as JSON, matches the stored snapshot.
#[macro_export]
macro_rules! assert_json_snapshot {
    ($name:expr, $value:expr $(,)?) => {{
        let text = $crate::snapshot::to_pretty_json(&$value);
        $crate::assert_snapshot!($name, text);
    }};
}

/// Pretty JSON used by [`assert_json_snapshot!`] (`<unserializable: …>` on error).
pub fn to_pretty_json<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|e| format!("<unserializable: {e}>"))
}

/// Line diff of two texts (longest common subsequence), `-` for `old`, `+` for `new`,
/// with up to two lines of context around changes. Large inputs fall back to listing the
/// first differing line.
pub fn line_diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        let i = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        return format!(
            "(texts too large for a full diff) first difference at line {}:\n- {}\n+ {}\n",
            i + 1,
            a.get(i).copied().unwrap_or("<end>"),
            b.get(i).copied().unwrap_or("<end>")
        );
    }
    // lcs[i][j] = LCS length of a[i..] and b[j..].
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(char, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            ops.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            ops.push(('+', b[j]));
            j += 1;
        } else {
            ops.push(('-', a[i]));
            i += 1;
        }
    }
    const CONTEXT: usize = 2;
    let changed: Vec<usize> = (0..ops.len()).filter(|k| ops[*k].0 != ' ').collect();
    let mut out = String::new();
    let mut last_printed: Option<usize> = None;
    for (k, (tag, line)) in ops.iter().enumerate() {
        let near = changed
            .iter()
            .any(|c| k + CONTEXT >= *c && k <= c + CONTEXT);
        if !near {
            continue;
        }
        if last_printed.is_some_and(|l| k > l + 1) || (last_printed.is_none() && k > 0) {
            out.push_str("  …\n");
        }
        out.push_str(&format!("{tag} {line}\n"));
        last_printed = Some(k);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "gustave-testkit-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn missing_then_bless_then_match_then_mismatch() {
        let dir = tmp_dir("snap");
        let err = check_snapshot_in(&dir, "a/b", "x\r\ny", false).expect_err("missing");
        assert!(matches!(err, SnapshotError::Missing { .. }));
        assert_eq!(
            std::fs::read_to_string(dir.join("a/b.snap.new")).expect("new"),
            "x\ny\n"
        );
        check_snapshot_in(&dir, "a/b", "x\ny", true).expect("bless");
        assert!(!dir.join("a/b.snap.new").exists());
        check_snapshot_in(&dir, "a/b", "x\ny\n", false).expect("same");
        let err = check_snapshot_in(&dir, "a/b", "x\nz", false).expect_err("differs");
        match &err {
            SnapshotError::Mismatch { diff, .. } => {
                assert!(diff.contains("- y") && diff.contains("+ z"), "{diff}")
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(err.to_string().contains(BLESS_ENV));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_are_checked() {
        let dir = tmp_dir("names");
        for bad in ["", "../x", "a//b", "a b", "/abs"] {
            assert!(matches!(
                check_snapshot_in(&dir, bad, "", true),
                Err(SnapshotError::InvalidName(_))
            ));
        }
    }

    #[test]
    fn diff_shows_context_only() {
        let old: String = (0..20).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l10\n", "L10\n");
        let d = line_diff(&old, &new);
        assert!(d.contains("- l10") && d.contains("+ L10") && d.contains("  l9"));
        assert!(!d.contains("l2\n"), "{d}");
    }

    #[test]
    fn macro_uses_crate_snapshots() {
        crate::assert_snapshot!("testkit-self", "snapshot of the testkit itself\n");
        crate::assert_json_snapshot!("testkit-json", serde_json::json!({"a": [1, 2]}));
    }
}
