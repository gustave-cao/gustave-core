//! Document model of the Gustave CAD suite.
//!
//! A [`Document`] is a graph of [`Object`]s. Each object has a kind (e.g. `core.parameter`,
//! `sketch.sketch`), a user-visible unique name, typed [`Value`] properties and explicit
//! inputs. Every modification goes through a [`Transaction`], which records reversible
//! [`Change`]s for unlimited undo/redo. [`Document::recompute`] evaluates dirty objects in
//! dependency order using the [`FeatureRegistry`].

mod document;
mod error;
mod feature;
mod object;
mod recompute;
mod transaction;
mod value;

pub use document::{Document, Metadata, SCHEMA_VERSION};
pub use error::DocError;
pub use feature::{EvalContext, Feature, FeatureRegistry, Outputs, ParameterFeature};
pub use object::{Object, ObjectId, ObjectState};
pub use recompute::RecomputeReport;
pub use transaction::{Change, Transaction, TransactionRecord};
pub use value::{Value, json_is_native};
