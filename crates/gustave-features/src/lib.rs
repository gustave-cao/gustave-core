//! Built-in features of the Gustave CAD suite and their operations.
//!
//! Call [`full_registry`] and [`session`] to get an operation registry and a session with
//! every built-in feature installed (used by the CLI, the MCP server and the apps).

mod sketch;

pub use sketch::{SketchFeature, register_sketch_ops};

use gustave_api::{Registry, Session};
use gustave_document::{Document, FeatureRegistry};

/// Feature registry with every built-in feature.
pub fn full_features() -> FeatureRegistry {
    let mut f = FeatureRegistry::default();
    f.register(SketchFeature);
    f
}

/// Operation registry with core and built-in feature operations.
pub fn full_registry() -> Registry {
    let mut r = gustave_api::default_registry();
    register_sketch_ops(&mut r);
    r
}

/// Session on a document with every built-in feature installed.
pub fn session(doc: Document, origin: &str) -> Session {
    let mut s = Session::new(doc, origin);
    s.features = full_features();
    s
}
