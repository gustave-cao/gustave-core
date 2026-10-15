//! Operation registry of the Gustave CAD suite (ADR-0009).
//!
//! Every feature is an [`Operation`] with a stable id (`core.object.create`), JSON Schemas
//! for its parameters and result, a description written for humans **and** language
//! models, a [`Risk`] level and examples. The GUI, the CLI, Python, the MCP server and the
//! AI assistant are all clients of the same [`Registry`], sharing one permission
//! [`Policy`], dry-run support and an audit log.

mod core_ops;
mod registry;
mod session;
mod summary;

pub use core_ops::register_core;
pub use registry::{
    Example, ExecOptions, ExecResult, OpError, Operation, OperationSpec, Registry, Risk, TypedOp,
};
pub use session::{AuditEntry, Policy, Session};
pub use summary::{document_summary, summary_markdown};

/// Registry with all core operations registered.
pub fn default_registry() -> Registry {
    let mut r = Registry::new();
    register_core(&mut r);
    r
}
