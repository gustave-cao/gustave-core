//! Git-friendly representation of Gustave documents (ADR-0007).
//!
//! - [`project`]: the `.gustaveproj/` folder format (one canonical TOML file per object,
//!   diff-friendly: one property per line, stable ordering).
//! - [`diff`]: semantic differences between two documents.
//! - [`merge`]: three-way semantic merge with structured conflicts.
//! - [`schema`]: JSON Schema of the text files, generated from the code.

pub mod diff;
pub mod merge;
pub mod project;
pub mod schema;
mod toml_emit;

pub use diff::{DiffEntry, diff, diff_journal};
pub use merge::{
    Conflict, MergeOutcome, merge_object, merge_object_toml, merge_project_toml, merge3,
};
pub use project::{ProjectError, read_project, write_project};
