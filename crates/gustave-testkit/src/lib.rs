//! Test helpers shared by the Gustave crates and applications.
//!
//! - [`geom`] — tolerant comparison of points, curves and point chains (pointwise or by
//!   symmetric Hausdorff distance on tessellations);
//! - [`mesh`] — triangle meshes compared by volume, area, bounding box and a sampled
//!   Hausdorff distance (works on borrowed slices, so any mesh type can be checked);
//! - [`snapshot`] — in-house snapshot testing of textual outputs
//!   ([`assert_snapshot!`], [`assert_json_snapshot!`]), updated with `GUSTAVE_BLESS=1`;
//! - [`schema`] — minimal JSON Schema validator (checks written files against committed
//!   schemas);
//! - [`doc`] — document builders with deterministic identifiers and a sample document
//!   covering every property type.
//!
//! Failures return descriptive errors (`Result<(), String>`) so that the `assert_*`
//! wrappers print *what* differs, *where* and *by how much*.

pub mod doc;
pub mod geom;
pub mod mesh;
pub mod schema;
pub mod snapshot;

pub use doc::{DocBuilder, IdGen, sample_document};
pub use geom::{
    assert_curves_close, assert_point2_close, assert_point3_close, assert_polylines_close,
    compare_curves, compare_polylines, hausdorff2,
};
pub use mesh::{MeshTolerance, MeshView, assert_meshes_close, compare_meshes};
pub use snapshot::{SnapshotError, check_snapshot};
