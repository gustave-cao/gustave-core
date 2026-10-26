//! Built-in features of the Gustave CAD suite and their operations.
//!
//! Call [`full_registry`] and [`session`] to get an operation registry and a session with
//! every built-in feature installed (used by the CLI, the MCP server and the apps).

mod sketch;
pub mod sketch_draw;
pub mod sketch_edit;
pub mod sketch_refs;
pub mod sketch_trim;

pub use sketch::{SKETCH_KIND, SketchFeature, dim_source, register_sketch_ops, sketch_created};
pub use sketch_draw::{
    CoincidentWith, DragEntityParams, DragParams, DragResult, DrawDimKind, DrawDimension,
    DrawParams, DrawResult, Handle, OnCurve, Shape, register_draw_ops, sketch_of,
};
pub use sketch_edit::{
    ConstrainKind, ConstrainParams, DeleteParams, DeleteResult, DimensionKind, DimensionParams,
    DimensionResult, SetDrivenParams, constraint_candidates, constraints_for, infer_dimension,
    measured_text,
};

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
    register_draw_ops(&mut r);
    sketch_edit::register_edit_ops(&mut r);
    sketch_trim::register_trim_ops(&mut r);
    sketch_refs::register_ref_ops(&mut r);
    r
}

/// Session on a document with every built-in feature installed.
pub fn session(doc: Document, origin: &str) -> Session {
    let mut s = Session::new(doc, origin);
    s.features = full_features();
    s
}
