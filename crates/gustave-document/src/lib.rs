//! Document model of the Gustave CAD suite.
//!
//! A [`Document`] is a graph of [`Object`]s. Each object has a kind (e.g. `core.parameter`,
//! `sketch.sketch`), a user-visible unique name, typed [`Value`] properties and explicit
//! inputs. Every modification goes through a [`Transaction`], which records reversible
//! [`Change`]s for unlimited undo/redo; several transactions can be grouped into one undo step
//! ([`Document::group`]). Deletions can be vetoed or extended by features and application
//! hooks ([`DeletePlan`]). [`Document::recompute`] evaluates dirty objects in
//! dependency order using the [`FeatureRegistry`].

mod deletion;
mod document;
mod error;
mod feature;
mod object;
mod recompute;
mod schema;
mod transaction;
mod value;

pub use deletion::{DeleteHook, DeletePlan};
pub use document::{Document, GroupMark, Metadata, SCHEMA_VERSION};
pub use error::DocError;
pub use feature::{EvalContext, Feature, FeatureRegistry, Outputs, ParameterFeature};
pub use object::{Object, ObjectId, ObjectState};
pub use recompute::RecomputeReport;
pub use transaction::{Change, Transaction, TransactionRecord};
pub use value::{Value, json_is_native};
