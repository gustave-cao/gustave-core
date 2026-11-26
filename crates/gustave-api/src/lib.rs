//! Operation registry of the Gustave CAD suite (ADR-0009).
//!
//! Every feature is an [`Operation`] with a stable id (`core.object.create`), JSON Schemas
//! for its parameters and result, a description written for humans **and** language
//! models, a [`Risk`] level and examples. The GUI, the CLI, Python, the MCP server and the
//! AI assistant are all clients of the same [`Registry`], sharing one permission
//! [`Policy`], dry-run support and an audit log.
//!
//! Several operations can run as one undoable, all-or-nothing transaction with
//! `core.batch` ([`Registry::batch`]); interactive interfaces preview without flooding the
//! audit log with [`Registry::preview_interactive`]; every result reports what it created
//! in a uniform [`Created`] list ([`ExecResult::created`]).

mod batch;
mod core_ops;
mod created;
mod param_ops;
mod registry;
mod scope;
mod session;
mod summary;

pub use batch::{BATCH_OP, BatchStep, MAX_BATCH_STEPS};
pub use core_ops::register_core;
pub use created::Created;
pub use registry::{
    Example, ExecOptions, ExecResult, OpError, Operation, OperationSpec, Registry, Risk, TypedOp,
};
pub use scope::{
    INTERNAL_DIR, ProjectScope, ScopeError, ScopeViolation, WorkspaceRoots, has_path_params,
    is_path_key, looks_like_uuid,
};
pub use session::{AuditEntry, Policy, Session, origin_allows_coalescing};
pub use summary::{document_summary, summary_markdown};

pub use gustave_document::{CancelToken, Fault, codes};

// Le modèle d'exécution de l'interface (ADR-0017) déplace la session et le registre sur un
// thread de calcul : on le vérifie à la compilation.
const _: () = {
    const fn assert_send<T: Send>() {}
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send::<Session>();
    assert_send_sync::<Registry>();
    assert_send_sync::<gustave_document::Document>();
};

/// Registry with all core operations registered.
pub fn default_registry() -> Registry {
    let mut r = Registry::new();
    register_core(&mut r);
    r
}
