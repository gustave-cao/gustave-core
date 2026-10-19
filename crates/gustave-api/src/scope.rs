//! Project scope: confinement of a session to the one project it has open (ADR-0016).
//!
//! Choix de conception :
//! - une [`Session`](crate::Session) peut porter un [`ProjectScope`] (`Session::scope`).
//!   Le registre le vérifie **avant** la politique et avant toute exécution (aperçus et
//!   lectures compris) : la confinement ne dépend ni du prompt ni du client (assistant,
//!   MCP, script) ;
//! - **chemins** : les paramètres dont la clé suit la convention de nommage des chemins
//!   ([`is_path_key`] : `path`, `paths`, `file`, `files`, `directory`, `*_path`,
//!   `*_paths`, `*_file`, `*_files`, `*_dir`, `*_directory`), à toute profondeur, sont
//!   confinés par [`ProjectScope::confine_path`] : pas de `..`, résolution des liens
//!   symboliques (canonicalisation du plus long ancêtre existant ; une entrée finale qui est
//!   un lien cassé est refusée), pas de chemin absolu hors de la racine, pas d'accès aux
//!   autres projets (autres projets ouverts déclarés, et tout `*.gustave` /
//!   `*.gustaveproj` sous la racine autre que le document lui-même), ni aux fichiers
//!   internes du projet (`.gustave/` — points de restauration —, `.git/`, fichiers du
//!   document). Un chemin relatif est résolu par rapport à la racine du projet (jamais par
//!   rapport au dossier courant du processus) et réécrit en chemin absolu avant
//!   l'exécution ;
//! - **objets** : toute chaîne de la forme d'un UUID dans les paramètres doit désigner un
//!   objet du document de la session (ou le document lui-même) : un identifiant d'un autre
//!   projet ouvert est refusé ;
//! - un refus est une erreur typée ([`ScopeViolation`], `OpError::OutOfScope`) inscrite au
//!   journal d'audit comme tout appel refusé ;
//! - une session sans dossier de projet (document en mémoire) a une portée
//!   [`ProjectScope::detached`] : aucun accès au système de fichiers.
//!
//! Limite : la vérification précède l'ouverture du fichier par l'opération ; un processus
//! local qui remplacerait un dossier par un lien entre les deux n'est pas couvert.

use crate::session::AuditEntry;
use crate::{OpError, Risk, Session};
use gustave_document::{Document, ObjectId};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

/// Why a call was refused by the project scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScopeViolation {
    /// The path contains a `..` component.
    PathTraversal,
    /// Absolute path outside the project root.
    OutsideRoot,
    /// The path is inside the root lexically but a symbolic link leads outside (or is
    /// dangling).
    SymlinkEscape,
    /// The path designates another project (another open project, or another Gustave
    /// document under the root).
    OtherProject,
    /// Internal files of the project (restore points, Git data, the document files).
    ProtectedPath,
    /// The session has no project folder: no file access at all.
    NoProjectFolder,
    /// Empty path, NUL byte, or not representable.
    InvalidPath,
    /// An object id that is not an object of this project.
    ForeignObject,
    /// A resource or document of another project was named (MCP resources…).
    OtherDocument,
}

impl ScopeViolation {
    /// Stable kebab-case code (audit log, JSON).
    pub fn code(self) -> &'static str {
        match self {
            ScopeViolation::PathTraversal => "path-traversal",
            ScopeViolation::OutsideRoot => "outside-root",
            ScopeViolation::SymlinkEscape => "symlink-escape",
            ScopeViolation::OtherProject => "other-project",
            ScopeViolation::ProtectedPath => "protected-path",
            ScopeViolation::NoProjectFolder => "no-project-folder",
            ScopeViolation::InvalidPath => "invalid-path",
            ScopeViolation::ForeignObject => "foreign-object",
            ScopeViolation::OtherDocument => "other-document",
        }
    }
}

impl std::fmt::Display for ScopeViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// A refusal of the project scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScopeError {
    /// Kind of violation.
    pub violation: ScopeViolation,
    /// Human-readable detail (the offending value).
    pub detail: String,
}

impl ScopeError {
    fn new(violation: ScopeViolation, detail: impl Into<String>) -> Self {
        Self {
            violation,
            detail: detail.into(),
        }
    }

    /// Converts into the registry error for operation `op`.
    pub fn into_op_error(self, op: &str) -> OpError {
        OpError::OutOfScope {
            op: op.to_string(),
            violation: self.violation,
            detail: self.detail,
        }
    }
}

impl std::fmt::Display for ScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.detail, self.violation)
    }
}

/// The project a session is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectScope {
    /// Canonical project root (`None`: detached, no file access).
    root: Option<PathBuf>,
    /// Canonical path of the document (`.gustave` file or `.gustaveproj` folder).
    document: Option<PathBuf>,
    /// Canonical paths of the other open projects (files or folders).
    others: Vec<PathBuf>,
}

/// Files of a `.gustaveproj` folder that belong to the document itself.
const PROJECT_FILES: &[&str] = &[
    "project.toml",
    "objects",
    "blobs",
    ".gitattributes",
    ".gitignore",
];

/// Internal folders of a project root.
const INTERNAL_DIRS: &[&str] = &[".gustave", ".git"];

/// Name of the internal folder of a project (restore points…).
pub const INTERNAL_DIR: &str = ".gustave";

/// Canonicalises the longest existing ancestor of `p` and appends the rest. An entry that
/// exists but cannot be canonicalised (dangling symbolic link) is reported as `None`.
fn resolve(p: &Path) -> Option<PathBuf> {
    let mut existing = p.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if existing.symlink_metadata().is_ok() {
            let mut out = std::fs::canonicalize(&existing).ok()?;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return Some(out);
        }
        let name = existing.file_name()?.to_os_string();
        rest.push(name);
        if !existing.pop() {
            return None;
        }
        if existing.as_os_str().is_empty() {
            existing = PathBuf::from(".");
        }
    }
}

fn canonical_or_lexical(p: &Path) -> PathBuf {
    resolve(p).unwrap_or_else(|| p.to_path_buf())
}

/// `true` if a parameter key designates a filesystem path (naming convention, ADR-0016).
pub fn is_path_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    matches!(
        k.as_str(),
        "path" | "paths" | "file" | "files" | "directory" | "filename"
    ) || ["_path", "_paths", "_file", "_files", "_dir", "_directory"]
        .iter()
        .any(|s| k.ends_with(s))
}

/// `true` if `params` contains a path parameter anywhere ([`is_path_key`]): the call
/// reads or writes files outside the document.
pub fn has_path_params(params: &serde_json::Value) -> bool {
    match params {
        serde_json::Value::Object(o) => o
            .iter()
            .any(|(k, v)| (is_path_key(k) && !v.is_null()) || has_path_params(v)),
        serde_json::Value::Array(a) => a.iter().any(has_path_params),
        _ => false,
    }
}

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (hex).
pub fn looks_like_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl ProjectScope {
    /// A scope without project folder: object references are checked, every path is
    /// refused.
    pub fn detached() -> Self {
        Self::default()
    }

    /// The scope of the document at `path`: a `.gustaveproj` folder is its own root; a
    /// `.gustave` file has its parent folder as root (other Gustave documents in that
    /// folder stay out of reach). The document does not need to exist yet, its parent
    /// folder does.
    pub fn for_document(path: &Path) -> std::io::Result<Self> {
        let is_folder = path.is_dir() || path.extension().is_some_and(|e| e == "gustaveproj");
        let name = path.file_name().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "no document name")
        })?;
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let parent = std::fs::canonicalize(parent)?;
        let document = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => parent.join(name),
        };
        let root = if is_folder {
            document.clone()
        } else {
            document.parent().map(Path::to_path_buf).unwrap_or(parent)
        };
        Ok(Self {
            root: Some(root),
            document: Some(document),
            others: Vec::new(),
        })
    }

    /// Declares another open project (its document file or folder): the session can
    /// never reach it, even if it lies under this project's root.
    pub fn with_other_project(mut self, path: &Path) -> Self {
        let p = canonical_or_lexical(path);
        if Some(&p) != self.document.as_ref() {
            self.others.push(p);
        }
        self
    }

    /// Canonical project root (`None` when detached).
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Canonical document path (`None` when detached).
    pub fn document(&self) -> Option<&Path> {
        self.document.as_deref()
    }

    /// The internal folder `<root>/.gustave` (restore points), never reachable by
    /// operation parameters.
    pub fn internal_dir(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join(INTERNAL_DIR))
    }

    fn is_document_file(&self, p: &Path) -> bool {
        let Some(doc) = &self.document else {
            return false;
        };
        if p == doc {
            return true;
        }
        // Fichiers annexes d'un document SQLite (`-wal`, `-journal`, copie temporaire).
        match (p.parent(), doc.parent(), p.file_name(), doc.file_name()) {
            (Some(a), Some(b), Some(n), Some(d)) if a == b => n
                .to_string_lossy()
                .starts_with(d.to_string_lossy().as_ref()),
            _ => false,
        }
    }

    /// Confines a path parameter: returns the canonical absolute path inside the project,
    /// or the violation.
    pub fn confine_path(&self, raw: &str) -> Result<PathBuf, ScopeError> {
        if raw.trim().is_empty() || raw.contains('\0') {
            return Err(ScopeError::new(
                ScopeViolation::InvalidPath,
                format!("invalid path {raw:?}"),
            ));
        }
        let Some(root) = &self.root else {
            return Err(ScopeError::new(
                ScopeViolation::NoProjectFolder,
                format!("`{raw}`: this session has no project folder, files cannot be accessed"),
            ));
        };
        let p = Path::new(raw);
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(ScopeError::new(
                ScopeViolation::PathTraversal,
                format!("`{raw}` contains `..`"),
            ));
        }
        let lexical = if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        };
        let lexical_inside = lexical.starts_with(root);
        let resolved = match resolve(&lexical) {
            Some(r) => r,
            None if lexical_inside => {
                return Err(ScopeError::new(
                    ScopeViolation::SymlinkEscape,
                    format!("`{raw}` goes through a dangling or unreadable symbolic link"),
                ));
            }
            None => {
                return Err(ScopeError::new(
                    ScopeViolation::OutsideRoot,
                    format!("`{raw}` is outside the project folder"),
                ));
            }
        };
        if !resolved.starts_with(root) {
            return Err(if lexical_inside {
                ScopeError::new(
                    ScopeViolation::SymlinkEscape,
                    format!("`{raw}` leads outside the project folder through a symbolic link"),
                )
            } else {
                ScopeError::new(
                    ScopeViolation::OutsideRoot,
                    format!("`{raw}` is outside the project folder"),
                )
            });
        }
        if self.others.iter().any(|o| resolved.starts_with(o)) {
            return Err(ScopeError::new(
                ScopeViolation::OtherProject,
                format!("`{raw}` belongs to another open project"),
            ));
        }
        let relative = resolved.strip_prefix(root).unwrap_or(Path::new(""));
        let mut comps = relative.components().peekable();
        let first = comps
            .peek()
            .map(|c| c.as_os_str().to_string_lossy().to_string());
        let folder_project = self.document.as_ref() == Some(root);
        if let Some(first) = &first {
            if INTERNAL_DIRS.contains(&first.as_str())
                || (folder_project && PROJECT_FILES.contains(&first.as_str()))
            {
                return Err(ScopeError::new(
                    ScopeViolation::ProtectedPath,
                    format!("`{raw}` is an internal file of the project"),
                ));
            }
        }
        if self.is_document_file(&resolved) || relative.as_os_str().is_empty() {
            return Err(ScopeError::new(
                ScopeViolation::ProtectedPath,
                format!("`{raw}` is the project document itself"),
            ));
        }
        for c in relative.components() {
            let name = c.as_os_str().to_string_lossy().to_ascii_lowercase();
            let ext = Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default();
            if ext == "gustaveproj" || ext == "gustave" || ext.starts_with("gustave-") {
                return Err(ScopeError::new(
                    ScopeViolation::OtherProject,
                    format!("`{raw}` designates another Gustave project"),
                ));
            }
        }
        Ok(resolved)
    }

    /// Checks that `id` (a UUID string) designates the document or one of its objects.
    pub fn check_object_ref(&self, doc: &Document, id: &str) -> Result<(), ScopeError> {
        let foreign = || {
            ScopeError::new(
                ScopeViolation::ForeignObject,
                format!("`{id}` is not an object of this project"),
            )
        };
        let oid: ObjectId = id.parse().map_err(|_| foreign())?;
        if oid.0 == doc.meta.id || doc.get(oid).is_some() {
            Ok(())
        } else {
            Err(foreign())
        }
    }

    /// Checks the parameters of a call against the scope, rewriting path parameters to
    /// their confined absolute form.
    pub fn confine_params(
        &self,
        doc: &Document,
        params: &mut serde_json::Value,
    ) -> Result<(), ScopeError> {
        self.walk(doc, params, false)
    }

    fn walk(
        &self,
        doc: &Document,
        v: &mut serde_json::Value,
        path_value: bool,
    ) -> Result<(), ScopeError> {
        use serde_json::Value;
        match v {
            Value::String(s) => {
                if path_value {
                    let p = self.confine_path(s)?;
                    *s = p.to_string_lossy().to_string();
                } else if looks_like_uuid(s) {
                    self.check_object_ref(doc, s)?;
                }
            }
            Value::Array(a) => {
                for x in a {
                    self.walk(doc, x, path_value)?;
                }
            }
            Value::Object(o) => {
                // Une référence `$from` (lot) n'est pas un identifiant littéral.
                if o.len() == 1 && o.contains_key("$from") {
                    return Ok(());
                }
                for (k, x) in o.iter_mut() {
                    self.walk(doc, x, path_value || is_path_key(k))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Applies the session scope to a call (no-op without scope).
pub(crate) fn confine_call(
    session: &Session,
    op: &str,
    mut params: serde_json::Value,
) -> Result<serde_json::Value, OpError> {
    match &session.scope {
        Some(scope) => {
            scope
                .confine_params(&session.doc, &mut params)
                .map_err(|e| e.into_op_error(op))?;
            Ok(params)
        }
        None => Ok(params),
    }
}

impl Session {
    /// Confines a path for an operation that touches files: with a scope, the canonical
    /// path inside the project (or a typed refusal); without scope, the path unchanged.
    /// Operations call it on every path they open, in addition to the registry check.
    pub fn confine_path(&self, op: &str, raw: &str) -> Result<PathBuf, OpError> {
        match &self.scope {
            Some(s) => s.confine_path(raw).map_err(|e| e.into_op_error(op)),
            None => Ok(PathBuf::from(raw)),
        }
    }
}

impl AuditEntry {
    /// An audit entry for something that is not a registry call (an MCP resource read, a
    /// refusal of an agent layer, a quarantine report…).
    pub fn note(
        op: &str,
        risk: Risk,
        origin: &str,
        params: serde_json::Value,
        outcome: impl Into<String>,
    ) -> Self {
        AuditEntry {
            op: op.to_string(),
            risk,
            origin: origin.to_string(),
            params,
            dry_run: false,
            outcome: outcome.into(),
            interactive: false,
            repeat: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project() -> (tempfile::TempDir, ProjectScope) {
        let dir = tempfile::tempdir().expect("tempdir");
        let proj = dir.path().join("a.gustaveproj");
        std::fs::create_dir_all(proj.join("exports")).expect("mkdir");
        std::fs::create_dir_all(proj.join("objects")).expect("mkdir");
        std::fs::create_dir_all(proj.join(".gustave/restore-points")).expect("mkdir");
        let scope = ProjectScope::for_document(&proj).expect("scope");
        (dir, scope)
    }

    fn violation(r: Result<PathBuf, ScopeError>) -> ScopeViolation {
        r.expect_err("refused").violation
    }

    #[test]
    fn paths_inside_are_resolved_against_the_root() {
        let (_d, s) = project();
        let root = s.root().expect("root").to_path_buf();
        assert_eq!(
            s.confine_path("exports/out.dxf").expect("ok"),
            root.join("exports/out.dxf")
        );
        assert_eq!(
            s.confine_path("./new.svg").expect("ok"),
            root.join("new.svg")
        );
        let abs = root.join("exports").join("x.pdf");
        assert_eq!(s.confine_path(&abs.to_string_lossy()).expect("ok"), abs);
    }

    #[test]
    fn traversal_absolute_and_internal_paths_are_refused() {
        let (d, s) = project();
        assert_eq!(
            violation(s.confine_path("../b.gustaveproj/x")),
            ScopeViolation::PathTraversal
        );
        assert_eq!(
            violation(s.confine_path("exports/../../x")),
            ScopeViolation::PathTraversal
        );
        assert_eq!(
            violation(s.confine_path("/etc/passwd")),
            ScopeViolation::OutsideRoot
        );
        let outside = d.path().join("elsewhere.txt");
        assert_eq!(
            violation(s.confine_path(&outside.to_string_lossy())),
            ScopeViolation::OutsideRoot
        );
        assert_eq!(
            violation(s.confine_path(".gustave/restore-points/x")),
            ScopeViolation::ProtectedPath
        );
        assert_eq!(
            violation(s.confine_path("objects/1.toml")),
            ScopeViolation::ProtectedPath
        );
        assert_eq!(
            violation(s.confine_path(".")),
            ScopeViolation::ProtectedPath
        );
        assert_eq!(violation(s.confine_path("")), ScopeViolation::InvalidPath);
        assert_eq!(
            violation(s.confine_path("sub/other.gustave")),
            ScopeViolation::OtherProject
        );
        assert_eq!(
            violation(ProjectScope::detached().confine_path("x.svg")),
            ScopeViolation::NoProjectFolder
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape() {
        let (d, s) = project();
        let root = s.root().expect("root").to_path_buf();
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
        assert_eq!(
            violation(s.confine_path("link/secret.txt")),
            ScopeViolation::SymlinkEscape
        );
        std::os::unix::fs::symlink(d.path().join("missing"), root.join("dangling"))
            .expect("symlink");
        assert_eq!(
            violation(s.confine_path("dangling")),
            ScopeViolation::SymlinkEscape
        );
        // Un lien interne au projet est permis (résolu dans la racine).
        std::os::unix::fs::symlink(root.join("exports"), root.join("ex")).expect("symlink");
        assert_eq!(
            s.confine_path("ex/a.svg").expect("ok"),
            root.join("exports/a.svg")
        );
    }

    #[test]
    fn other_open_projects_are_out_of_reach() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.gustave"), b"").expect("write");
        std::fs::write(dir.path().join("b.gustave"), b"").expect("write");
        std::fs::create_dir_all(dir.path().join("shared")).expect("mkdir");
        let s = ProjectScope::for_document(&dir.path().join("a.gustave"))
            .expect("scope")
            .with_other_project(&dir.path().join("shared"));
        assert_eq!(
            violation(s.confine_path("b.gustave")),
            ScopeViolation::OtherProject
        );
        assert_eq!(
            violation(s.confine_path("a.gustave")),
            ScopeViolation::ProtectedPath
        );
        assert_eq!(
            violation(s.confine_path("a.gustave-wal")),
            ScopeViolation::ProtectedPath
        );
        assert_eq!(
            violation(s.confine_path("shared/x.step")),
            ScopeViolation::OtherProject
        );
        assert!(s.confine_path("export.step").is_ok());
    }

    #[test]
    fn params_are_rewritten_and_foreign_ids_refused() {
        let (_d, s) = project();
        let mut doc = Document::new("a");
        let id = doc
            .transact("add", "test", |tx| {
                tx.add(gustave_document::Object::new("core.parameter", "w"))
            })
            .expect("add");
        let mut p = json!({"path": "exports/a.dxf", "object": id.to_string(), "label": "x"});
        s.confine_params(&doc, &mut p).expect("ok");
        assert!(p["path"].as_str().expect("str").ends_with("exports/a.dxf"));
        assert!(Path::new(p["path"].as_str().expect("str")).is_absolute());
        let other = Document::new("b");
        let mut p =
            json!({"steps": [{"op": "x", "params": {"object": ObjectId::new().to_string()}}]});
        let e = s.confine_params(&doc, &mut p).expect_err("foreign");
        assert_eq!(e.violation, ScopeViolation::ForeignObject);
        let mut p = json!({"object": other.meta.id.to_string()});
        assert!(s.confine_params(&doc, &mut p).is_err());
        let mut p = json!({"object": doc.meta.id.to_string(), "r": {"$from": "0/id"}});
        assert!(s.confine_params(&doc, &mut p).is_ok());
        let mut p = json!({"options": {"output_file": "../x"}});
        assert_eq!(
            s.confine_params(&doc, &mut p)
                .expect_err("traversal")
                .violation,
            ScopeViolation::PathTraversal
        );
        assert!(has_path_params(&json!({"a": [{"target_path": "x"}]})));
        assert!(!has_path_params(&json!({"dir": "in", "name": "x"})));
    }
}
