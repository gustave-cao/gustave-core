//! Document model of the Gustave CAD suite.
//!
//! A [`Document`] is a graph of [`Object`]s. Each object has a kind (e.g. `core.parameter`,
//! `sketch.sketch`), a user-visible unique name, typed [`Value`] properties and explicit
//! inputs. Every modification goes through a [`Transaction`], which records reversible
//! [`Change`]s for unlimited undo/redo; several transactions can be grouped into one undo step
//! ([`Document::group`]). Deletions can be vetoed or extended by features and application
//! hooks ([`DeletePlan`]). [`Document::recompute`] evaluates dirty objects in
//! dependency order using the [`FeatureRegistry`].
//!
//! The object order is the construction tree. A persisted rollback bar
//! ([`Document::rollback`], [`Transaction::set_rollback`]) sets aside the objects below it
//! (not evaluated, [`Document::is_rolled_back`]); new objects are inserted right above the
//! bar ([`Document::insertion_index`]) and objects can be reordered when their
//! dependencies allow it ([`Transaction::move_before`], [`Transaction::move_after`]).

mod deletion;
mod document;
mod error;
mod expressions;
mod fault;
mod feature;
mod index;
mod object;
mod recompute;
mod rollback;
mod schema;
mod transaction;
mod value;

pub use deletion::{DeleteHook, DeletePlan};
pub use document::{Document, GroupMark, JournalEntry, JournalMark, Metadata, SCHEMA_VERSION};
pub use error::DocError;
pub use expressions::{
    ExprProblem, ExpressionUse, ProblemKind, describe_dimension, explain_expression, explain_state,
    inline_references, quantity_literal,
};
pub use fault::{Fault, codes, expr_fault};
pub use feature::{EvalContext, Feature, FeatureRegistry, InsertHook, Outputs, ParameterFeature};
pub use object::{Object, ObjectId, ObjectState};
pub use recompute::{CancelToken, RecomputeReport};
pub use rollback::{GLOBAL_KINDS, is_global_kind};
pub use transaction::{Change, OpCall, Transaction, TransactionRecord};
pub use value::{Value, json_is_native};
