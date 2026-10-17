//! Tolerant comparison of indexed triangle meshes.
//!
//! Meshes are compared by **integral properties** (signed volume, area), **bounding box**
//! and a **sampled symmetric Hausdorff distance** (vertices, edge midpoints and triangle
//! centroids of each mesh against the triangles of the other). Triangulations may differ:
//! two tessellations of the same solid compare equal within tolerance.

use gustave_math::{BBox3, Point3, Vec3};
use std::fmt;

/// Borrowed view of an indexed triangle mesh (positions + triangles), so that any mesh
/// type (e.g. the kernel's `Mesh`) can be compared without conversion.
#[derive(Debug, Clone, Copy)]
pub struct MeshView<'a> {
    /// Vertex positions.
    pub positions: &'a [Point3],
    /// Triangles as indices into `positions`.
    pub triangles: &'a [[u32; 3]],
}

impl<'a> MeshView<'a> {
    /// Creates a view.
    pub fn new(positions: &'a [Point3], triangles: &'a [[u32; 3]]) -> Self {
        Self {
            positions,
            triangles,
        }
    }

    /// Triangles as point triples; triangles with an out-of-range index are skipped
    /// (reported by [`MeshView::invalid_triangles`]).
    pub fn triangle_points(&self) -> impl Iterator<Item = [Point3; 3]> + '_ {
        self.triangles.iter().filter_map(|t| {
            Some([
                *self.positions.get(t[0] as usize)?,
                *self.positions.get(t[1] as usize)?,
                *self.positions.get(t[2] as usize)?,
            ])
        })
    }

    /// Number of triangles referencing a missing vertex.
    pub fn invalid_triangles(&self) -> usize {
        let n = self.positions.len();
        self.triangles
            .iter()
            .filter(|t| t.iter().any(|i| *i as usize >= n))
            .count()
    }

    /// Signed volume (divergence theorem; positive for a closed mesh with outward,
    /// counter-clockwise triangles).
    pub fn volume(&self) -> f64 {
        self.triangle_points()
            .map(|[a, b, c]| a.to_vec().dot(b.to_vec().cross(c.to_vec())) / 6.0)
            .sum()
    }

    /// Total surface area.
    pub fn area(&self) -> f64 {
        self.triangle_points()
            .map(|[a, b, c]| 0.5 * (b - a).cross(c - a).length())
            .sum()
    }

    /// Bounding box of the referenced vertices.
    pub fn bbox(&self) -> BBox3 {
        self.triangle_points()
            .fold(BBox3::EMPTY, |b, t| b.union(BBox3::from_points(t)))
    }

    /// Sample points: vertices, edge midpoints and centroids, at most `max` (evenly
    /// strided over the triangles).
    pub fn sample_points(&self, max: usize) -> Vec<Point3> {
        let n = self.triangles.len().max(1);
        let stride = (n * 7).div_ceil(max.max(7)).max(1);
        let mut out = Vec::new();
        for (i, [a, b, c]) in self.triangle_points().enumerate() {
            if i % stride != 0 {
                continue;
            }
            let centroid = Point3::new(
                (a.x + b.x + c.x) / 3.0,
                (a.y + b.y + c.y) / 3.0,
                (a.z + b.z + c.z) / 3.0,
            );
            out.extend([
                a,
                b,
                c,
                a.midpoint(b),
                b.midpoint(c),
                c.midpoint(a),
                centroid,
            ]);
        }
        out
    }
}

/// Distance from `p` to the triangle `abc` (closest point by regions, Ericson §5.1.5).
pub fn point_triangle_distance(p: Point3, a: Point3, b: Point3, c: Point3) -> f64 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return p.distance(a);
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return p.distance(b);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return p.distance(a + ab * v);
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return p.distance(c);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return p.distance(a + ac * w);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return p.distance(b + (c - b) * w);
    }
    let denom = va + vb + vc;
    if denom.abs() < f64::MIN_POSITIVE {
        // Degenerate triangle: distance to its longest edge.
        return [(a, b), (b, c), (c, a)]
            .iter()
            .map(|(u, v)| point_segment_distance3(p, *u, *v))
            .fold(f64::INFINITY, f64::min);
    }
    let (v, w) = (vb / denom, vc / denom);
    p.distance(a + ab * v + ac * w)
}

fn point_segment_distance3(p: Point3, a: Point3, b: Point3) -> f64 {
    let d: Vec3 = b - a;
    let len2 = d.length_squared();
    if len2 == 0.0 {
        return p.distance(a);
    }
    let t = ((p - a).dot(d) / len2).clamp(0.0, 1.0);
    p.distance(a.lerp(b, t))
}

/// Largest distance from the samples of `from` to the surface of `to`, with the sample.
fn directed(from: &MeshView<'_>, to: &MeshView<'_>, max_samples: usize) -> (f64, Point3) {
    let tris: Vec<[Point3; 3]> = to.triangle_points().collect();
    let mut worst = (0.0, Point3::ORIGIN);
    for p in from.sample_points(max_samples) {
        let d = tris
            .iter()
            .map(|[a, b, c]| point_triangle_distance(p, *a, *b, *c))
            .fold(f64::INFINITY, f64::min);
        if d > worst.0 {
            worst = (d, p);
        }
    }
    worst
}

/// Tolerances of [`compare_meshes`].
#[derive(Debug, Clone, Copy)]
pub struct MeshTolerance {
    /// Absolute distance (bounding box corners, Hausdorff distance).
    pub distance: f64,
    /// Relative tolerance on the volume (`|ΔV| ≤ rel · max(|V|) + distance · area`).
    pub volume_rel: f64,
    /// Relative tolerance on the area.
    pub area_rel: f64,
    /// Maximum number of sample points per mesh for the Hausdorff check (`0` disables it).
    pub max_samples: usize,
}

impl MeshTolerance {
    /// Distance tolerance `d`, 1 % on volume and area, 2 000 samples per mesh.
    pub fn new(distance: f64) -> Self {
        Self {
            distance,
            volume_rel: 0.01,
            area_rel: 0.01,
            max_samples: 2000,
        }
    }
}

/// What differs between two meshes.
#[derive(Debug, Clone, PartialEq)]
pub enum MeshMismatch {
    /// Triangles referencing missing vertices.
    InvalidIndices {
        /// Mesh concerned (`actual` / `expected`).
        which: &'static str,
        /// Number of invalid triangles.
        count: usize,
    },
    /// Volumes differ.
    Volume {
        /// Actual signed volume.
        actual: f64,
        /// Expected signed volume.
        expected: f64,
    },
    /// Areas differ.
    Area {
        /// Actual area.
        actual: f64,
        /// Expected area.
        expected: f64,
    },
    /// Bounding boxes differ.
    BBox {
        /// Actual box.
        actual: BBox3,
        /// Expected box.
        expected: BBox3,
    },
    /// A sample of one mesh is too far from the other.
    Distance {
        /// Mesh the sample belongs to.
        which: &'static str,
        /// The sample.
        at: Point3,
        /// Its distance to the other mesh.
        distance: f64,
    },
}

impl fmt::Display for MeshMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeshMismatch::InvalidIndices { which, count } => {
                write!(
                    f,
                    "{which} mesh has {count} triangle(s) with invalid indices"
                )
            }
            MeshMismatch::Volume { actual, expected } => write!(
                f,
                "volumes differ: {actual} vs {expected} (Δ = {:e})",
                (actual - expected).abs()
            ),
            MeshMismatch::Area { actual, expected } => write!(
                f,
                "areas differ: {actual} vs {expected} (Δ = {:e})",
                (actual - expected).abs()
            ),
            MeshMismatch::BBox { actual, expected } => write!(
                f,
                "bounding boxes differ: {:?}–{:?} vs {:?}–{:?}",
                actual.min, actual.max, expected.min, expected.max
            ),
            MeshMismatch::Distance {
                which,
                at,
                distance,
            } => write!(
                f,
                "{which} sample ({}, {}, {}) is {distance:e} away from the other mesh",
                at.x, at.y, at.z
            ),
        }
    }
}

/// Compares two meshes (see the module documentation). Checks run from the cheapest to the
/// most expensive and the first mismatch is returned.
pub fn compare_meshes(
    actual: &MeshView<'_>,
    expected: &MeshView<'_>,
    tol: MeshTolerance,
) -> Result<(), MeshMismatch> {
    for (which, m) in [("actual", actual), ("expected", expected)] {
        let count = m.invalid_triangles();
        if count > 0 {
            return Err(MeshMismatch::InvalidIndices { which, count });
        }
    }
    let (aa, ae) = (actual.area(), expected.area());
    if (aa - ae).abs() > tol.area_rel * aa.max(ae) + 1e-12 {
        return Err(MeshMismatch::Area {
            actual: aa,
            expected: ae,
        });
    }
    let (va, ve) = (actual.volume(), expected.volume());
    if (va - ve).abs() > tol.volume_rel * va.abs().max(ve.abs()) + tol.distance * aa.max(ae) {
        return Err(MeshMismatch::Volume {
            actual: va,
            expected: ve,
        });
    }
    let (ba, be) = (actual.bbox(), expected.bbox());
    let corner_ok = ba.is_empty() == be.is_empty()
        && (ba.is_empty()
            || (ba.min.distance(be.min) <= tol.distance
                && ba.max.distance(be.max) <= tol.distance));
    if !corner_ok {
        return Err(MeshMismatch::BBox {
            actual: ba,
            expected: be,
        });
    }
    if tol.max_samples > 0 {
        for (which, from, to) in [("actual", actual, expected), ("expected", expected, actual)] {
            let (distance, at) = directed(from, to, tol.max_samples);
            if distance > tol.distance {
                return Err(MeshMismatch::Distance {
                    which,
                    at,
                    distance,
                });
            }
        }
    }
    Ok(())
}

/// Panicking form of [`compare_meshes`].
#[track_caller]
pub fn assert_meshes_close(actual: &MeshView<'_>, expected: &MeshView<'_>, tol: MeshTolerance) {
    if let Err(e) = compare_meshes(actual, expected, tol) {
        panic!("meshes differ: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Axis-aligned box `[0, sx] × [0, sy] × [0, sz]`, each face split in `n × n` quads.
    fn cuboid(s: [f64; 3], n: usize) -> (Vec<Point3>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        // Each face: origin, u axis, v axis (u × v points outward).
        let faces = [
            ([0.0, 0.0, 0.0], [0.0, s[1], 0.0], [s[0], 0.0, 0.0]), // z = 0
            ([0.0, 0.0, s[2]], [s[0], 0.0, 0.0], [0.0, s[1], 0.0]), // z = sz
            ([0.0, 0.0, 0.0], [s[0], 0.0, 0.0], [0.0, 0.0, s[2]]), // y = 0
            ([0.0, s[1], 0.0], [0.0, 0.0, s[2]], [s[0], 0.0, 0.0]), // y = sy
            ([0.0, 0.0, 0.0], [0.0, 0.0, s[2]], [0.0, s[1], 0.0]), // x = 0
            ([s[0], 0.0, 0.0], [0.0, s[1], 0.0], [0.0, 0.0, s[2]]), // x = sx
        ];
        for (o, u, v) in faces {
            let base = pos.len() as u32;
            for j in 0..=n {
                for i in 0..=n {
                    let (fu, fv) = (i as f64 / n as f64, j as f64 / n as f64);
                    pos.push(Point3::new(
                        o[0] + u[0] * fu + v[0] * fv,
                        o[1] + u[1] * fu + v[1] * fv,
                        o[2] + u[2] * fu + v[2] * fv,
                    ));
                }
            }
            let w = (n + 1) as u32;
            for j in 0..n as u32 {
                for i in 0..n as u32 {
                    let k = base + j * w + i;
                    tris.push([k, k + 1, k + w + 1]);
                    tris.push([k, k + w + 1, k + w]);
                }
            }
        }
        (pos, tris)
    }

    #[test]
    fn different_triangulations_of_one_box_match() {
        let (pa, ta) = cuboid([2.0, 3.0, 4.0], 1);
        let (pb, tb) = cuboid([2.0, 3.0, 4.0], 5);
        let (a, b) = (MeshView::new(&pa, &ta), MeshView::new(&pb, &tb));
        assert!((a.volume() - 24.0).abs() < 1e-9, "{}", a.volume());
        assert!((a.area() - 52.0).abs() < 1e-9);
        assert_meshes_close(&a, &b, MeshTolerance::new(1e-9));
    }

    #[test]
    fn mismatches_are_reported() {
        let (pa, ta) = cuboid([2.0, 3.0, 4.0], 2);
        let (pb, tb) = cuboid([2.0, 3.0, 4.02], 2);
        let (a, b) = (MeshView::new(&pa, &ta), MeshView::new(&pb, &tb));
        let tight = MeshTolerance {
            volume_rel: 1e-6,
            area_rel: 1e-6,
            ..MeshTolerance::new(1e-6)
        };
        assert!(matches!(
            compare_meshes(&a, &b, tight),
            Err(MeshMismatch::Area { .. })
        ));
        let loose = MeshTolerance::new(1e-6);
        let err = compare_meshes(&a, &b, loose).expect_err("box");
        assert!(matches!(err, MeshMismatch::BBox { .. }), "{err}");
        // A dent at the centre of the top face is caught by the Hausdorff sample only.
        let mut pc = pa.clone();
        let mid = pc
            .iter()
            .position(|p| p.distance(Point3::new(1.0, 1.5, 4.0)) < 1e-12)
            .expect("vertex");
        pc[mid].z -= 0.01;
        let c = MeshView::new(&pc, &ta);
        let err = compare_meshes(&c, &a, MeshTolerance::new(1e-3)).expect_err("bump");
        assert!(matches!(err, MeshMismatch::Distance { .. }), "{err}");
        let bad = [[0, 1, 999]];
        assert!(matches!(
            compare_meshes(&MeshView::new(&pa, &bad), &a, loose),
            Err(MeshMismatch::InvalidIndices { count: 1, .. })
        ));
    }

    #[test]
    fn triangle_distance_regions() {
        let (a, b, c) = (
            Point3::ORIGIN,
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        );
        let d = |x, y, z| point_triangle_distance(Point3::new(x, y, z), a, b, c);
        assert!((d(0.2, 0.2, 1.0) - 1.0).abs() < 1e-12);
        assert!((d(-1.0, -1.0, 0.0) - 2f64.sqrt()).abs() < 1e-12);
        assert!((d(1.0, 1.0, 0.0) - 0.5f64.sqrt()).abs() < 1e-12);
        assert!((d(0.5, -2.0, 0.0) - 2.0).abs() < 1e-12);
    }
}
