//! Where the documents of an MCP session live (ADR-0043): files on disk in headless mode
//! ([`FileBackend`]), the documents open in the application otherwise (`gustave-shell`).
//!
//! Conception (français) : le serveur MCP ([`crate::McpServer`]) décide (chemins
//! confinés, politique, confirmations) ; le **backend** exécute. Il ne voit que des
//! chemins déjà confinés aux racines de travail et des appels déjà autorisés. Chaque
//! appel d'opération est confiné au projet de son document ([`scope_for`], ADR-0016) :
//! les autres documents ouverts et les dossiers protégés restent hors d'atteinte des
//! paramètres de chemin.

use crate::policy::{ConfirmRequest, Confirmation};
use gustave_api::{
    ExecOptions, ExecResult, OpError, Policy, ProjectScope, Registry, Session, WorkspaceRoots,
};
use gustave_document::Document;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An open document as the model sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocInfo {
    /// Stable id of the document (`Document::meta.id`).
    pub id: String,
    /// Display name (file name, or the title of an unsaved document).
    pub name: String,
    /// File of the document, if saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Unsaved changes.
    pub modified: bool,
    /// Active document (the one shown in the application; the default target).
    pub active: bool,
}

/// One operation call handed to a backend: authorised and confined by the server.
pub struct Call<'a> {
    /// The registry of the server.
    pub registry: &'a Registry,
    /// Operation id.
    pub op: &'a str,
    /// Parameters (without `document` and `dry_run`).
    pub params: Value,
    /// Dry run; `confirmed` when the user confirmed (or the settings allow) a call beyond
    /// [`Call::policy`].
    pub opts: ExecOptions,
    /// Origin recorded in the undo step and the audit log (`ai:mcp/<client>`).
    pub origin: &'a str,
    /// Registry policy of the call (from the user's settings).
    pub policy: Policy,
}

/// Entry of the journal of the operations made by language models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JournalEntry {
    /// Seconds since the Unix epoch.
    pub time: u64,
    /// Client (`claude-code`…).
    pub client: String,
    /// Document name (empty for calls without document).
    pub document: String,
    /// Operation or tool.
    pub op: String,
    /// `ok`, `preview`, `refused`, `error`.
    pub outcome: String,
    /// Short detail (error text, refusal reason).
    pub detail: String,
    /// The user confirmed this call.
    pub confirmed: bool,
}

impl JournalEntry {
    /// Entry stamped now.
    pub fn now(client: &str, document: &str, op: &str, outcome: &str, detail: &str) -> Self {
        Self {
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
            client: client.to_string(),
            document: document.to_string(),
            op: op.to_string(),
            outcome: outcome.to_string(),
            detail: detail.chars().take(240).collect(),
            confirmed: false,
        }
    }
}

/// Storage and execution of the documents of an MCP session.
pub trait Backend {
    /// Open documents, in order (exactly one is active when any is open).
    fn documents(&mut self) -> Vec<DocInfo>;
    /// Working folders the model may open and create documents in.
    fn roots(&mut self) -> WorkspaceRoots;
    /// Opens a document (path already confined); an already open document is returned
    /// as is.
    fn open(&mut self, path: &Path) -> Result<DocInfo, String>;
    /// Creates a document, saved at once when `path` is given (already confined, does not
    /// exist).
    fn create(&mut self, path: Option<&Path>, title: &str) -> Result<DocInfo, String>;
    /// Saves a document (to `path`, already confined, or to its file).
    fn save(&mut self, doc: &str, path: Option<&Path>) -> Result<DocInfo, String>;
    /// Closes a document, discarding its unsaved changes (the server asked first).
    fn close(&mut self, doc: &str) -> Result<(), String>;
    /// Runs an operation on a document.
    fn execute(&mut self, doc: &str, call: Call<'_>) -> Result<ExecResult, OpError>;
    /// Markdown summary of a document.
    fn summary(&mut self, doc: &str) -> Result<String, String>;
    /// Asks the user to confirm a call beyond the policy; `Unavailable` without
    /// interface.
    fn confirm(&mut self, _request: &ConfirmRequest) -> Confirmation {
        Confirmation::Unavailable
    }
    /// Records an entry of the journal of the operations of language models.
    fn record(&mut self, _entry: JournalEntry) {}
    /// A client finished its handshake (`initialize`).
    fn connected(&mut self, _client: &str) {}
}

/// Project scope of an operation on the document at `path` (detached without file):
/// other open documents and protected folders are out of reach (ADR-0016, ADR-0043).
pub fn scope_for(path: Option<&Path>, others: &[PathBuf], protected: &[PathBuf]) -> ProjectScope {
    let mut scope = match path.map(ProjectScope::for_document) {
        Some(Ok(s)) => s,
        _ => ProjectScope::detached(),
    };
    for o in others {
        scope = scope.with_other_project(o);
    }
    for p in protected {
        scope = scope.with_protected(p);
    }
    scope
}

/// Display name of a document: its file name, else its title, else `untitled`.
pub fn display_name(path: Option<&Path>, doc: &Document) -> String {
    path.and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .or_else(|| (!doc.meta.title.is_empty()).then(|| doc.meta.title.clone()))
        .unwrap_or_else(|| "untitled".into())
}

/// Reads a document from a file.
pub type LoadFn = fn(&Path) -> Result<Document, String>;
/// Writes a document to a file.
pub type SaveFn = fn(&Document, &Path) -> Result<(), String>;
/// Makes the session of a document (features of the application).
pub type SessionFn = Arc<dyn Fn(Document) -> Session + Send + Sync>;

struct Entry {
    session: Session,
    path: Option<PathBuf>,
    modified: bool,
}

/// Headless backend: documents read from and written to files, several at a time
/// (`poncelet-cli mcp serve`, and `mcp connect` without a running instance).
///
/// Writes are saved at once to the document's file (`autosave`, the default), so that an
/// application showing the same file reloads it (ADR-0043).
pub struct FileBackend {
    entries: Vec<Entry>,
    active: usize,
    roots: WorkspaceRoots,
    load: LoadFn,
    save: SaveFn,
    make_session: SessionFn,
    autosave: bool,
}

impl FileBackend {
    /// A backend without open document.
    pub fn new(roots: WorkspaceRoots, load: LoadFn, save: SaveFn, make_session: SessionFn) -> Self {
        Self {
            entries: Vec::new(),
            active: 0,
            roots,
            load,
            save,
            make_session,
            autosave: true,
        }
    }

    /// Saves writes at once (`true` by default).
    pub fn with_autosave(mut self, on: bool) -> Self {
        self.autosave = on;
        self
    }

    /// Adds an in-memory session (tests, `--doc` of an unsaved document).
    pub fn push_session(&mut self, session: Session, path: Option<PathBuf>) -> DocInfo {
        self.entries.push(Entry {
            session,
            path,
            modified: false,
        });
        self.active = self.entries.len() - 1;
        self.info(self.active)
    }

    /// The session of a document (tests).
    pub fn session(&self, doc: &str) -> Option<&Session> {
        self.index(doc).map(|i| &self.entries[i].session)
    }

    fn index(&self, doc: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.session.doc.meta.id.to_string() == doc)
    }

    fn info(&self, i: usize) -> DocInfo {
        let e = &self.entries[i];
        DocInfo {
            id: e.session.doc.meta.id.to_string(),
            name: display_name(e.path.as_deref(), &e.session.doc),
            path: e.path.clone(),
            modified: e.modified,
            active: i == self.active,
        }
    }

    fn find(&self, doc: &str) -> Result<usize, String> {
        self.index(doc)
            .ok_or_else(|| format!("no open document `{doc}`"))
    }
}

impl Backend for FileBackend {
    fn documents(&mut self) -> Vec<DocInfo> {
        (0..self.entries.len()).map(|i| self.info(i)).collect()
    }

    fn roots(&mut self) -> WorkspaceRoots {
        self.roots.clone()
    }

    fn open(&mut self, path: &Path) -> Result<DocInfo, String> {
        let same = |p: &Path| p == path || p.canonicalize().ok().as_deref() == Some(path);
        if let Some(i) = self
            .entries
            .iter()
            .position(|e| e.path.as_deref().is_some_and(same))
        {
            self.active = i;
            return Ok(self.info(i));
        }
        let doc = (self.load)(path)?;
        let mut session = (self.make_session)(doc);
        session.doc.recompute(&session.features);
        Ok(self.push_session(session, Some(path.to_path_buf())))
    }

    fn create(&mut self, path: Option<&Path>, title: &str) -> Result<DocInfo, String> {
        let session = (self.make_session)(Document::new(title));
        if let Some(p) = path {
            (self.save)(&session.doc, p)?;
        }
        let info = self.push_session(session, path.map(Path::to_path_buf));
        if path.is_none() {
            // Un document sans fichier est « modifié » : rien ne l'a encore enregistré.
            self.entries[self.active].modified = !self.entries[self.active].session.doc.is_empty();
        }
        Ok(info)
    }

    fn save(&mut self, doc: &str, path: Option<&Path>) -> Result<DocInfo, String> {
        let i = self.find(doc)?;
        let target = match path {
            Some(p) => p.to_path_buf(),
            None => self.entries[i]
                .path
                .clone()
                .ok_or("the document has no file yet: give a path")?,
        };
        (self.save)(&self.entries[i].session.doc, &target)?;
        self.entries[i].path = Some(target);
        self.entries[i].modified = false;
        Ok(self.info(i))
    }

    fn close(&mut self, doc: &str) -> Result<(), String> {
        let i = self.find(doc)?;
        self.entries.remove(i);
        if self.active >= self.entries.len() {
            self.active = self.entries.len().saturating_sub(1);
        } else if self.active > i {
            self.active -= 1;
        }
        Ok(())
    }

    fn execute(&mut self, doc: &str, call: Call<'_>) -> Result<ExecResult, OpError> {
        let i = self.find(doc).map_err(OpError::failed)?;
        let others: Vec<PathBuf> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .filter_map(|(_, e)| e.path.clone())
            .collect();
        let protected = self.roots.protected().to_vec();
        let e = &mut self.entries[i];
        e.session.scope = Some(Arc::new(scope_for(e.path.as_deref(), &others, &protected)));
        e.session.policy = call.policy;
        e.session.origin = call.origin.to_string();
        let res = call
            .registry
            .execute(&mut e.session, call.op, call.params, call.opts)?;
        if !res.dry_run && !res.changes.is_empty() {
            e.modified = true;
            if self.autosave
                && let Some(p) = e.path.clone()
            {
                (self.save)(&e.session.doc, &p).map_err(|m| {
                    OpError::failed(format!("operation applied but saving failed: {m}"))
                })?;
                e.modified = false;
            }
        }
        Ok(res)
    }

    fn summary(&mut self, doc: &str) -> Result<String, String> {
        let i = self.find(doc)?;
        let s = &mut self.entries[i].session;
        s.doc.recompute(&s.features);
        Ok(gustave_api::summary_markdown(&s.doc))
    }
}
