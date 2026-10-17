use crate::Nurbs2;
use gustave_math::{BBox2, Point2, Vec2};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Normalizes an angle into `[0, 2π)`.
pub(crate) fn norm_angle(a: f64) -> f64 {
    let r = a.rem_euclid(TAU);
    if r >= TAU { 0.0 } else { r }
}

/// A line segment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Line2 {
    /// Start point.
    pub start: Point2,
    /// End point.
    pub end: Point2,
}

/// A full circle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Circle2 {
    /// Centre.
    pub center: Point2,
    /// Radius (> 0).
    pub radius: f64,
}

/// Angular tolerance (radians) used to recognise a zero or full-turn sweep.
pub const SWEEP_EPS: f64 = 1e-12;

/// A circular arc, counter-clockwise from `start_angle` to `end_angle`.
///
/// The geometry of an arc is always described counter-clockwise; the traversal direction
/// is carried by the curve: [`Curve2::Arc`] runs counter-clockwise from `start_angle` to
/// `end_angle`, [`Curve2::ArcCw`] runs clockwise from `end_angle` back to `start_angle`.
///
/// # Sweep convention
///
/// Let `d = end_angle - start_angle` (raw, not normalized):
/// - `|d| ≤ SWEEP_EPS` → **null arc**, sweep `0` (a single point, e.g. `start == end`);
/// - `d` is (within `SWEEP_EPS`) a non-zero multiple of `2π` → **full circle**, sweep `2π`
///   (build one with [`Arc2::full_circle`]);
/// - otherwise the sweep is `d` normalized into `(0, 2π)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Arc2 {
    /// Centre.
    pub center: Point2,
    /// Radius (> 0).
    pub radius: f64,
    /// Start angle (radians).
    pub start_angle: f64,
    /// End angle (radians).
    pub end_angle: f64,
}

impl Arc2 {
    /// Full circle starting (and ending) at `start_angle`, as an arc of sweep `2π`.
    pub fn full_circle(center: Point2, radius: f64, start_angle: f64) -> Arc2 {
        Arc2 {
            center,
            radius,
            start_angle,
            end_angle: start_angle + TAU,
        }
    }

    /// Counter-clockwise sweep in `[0, 2π]` (see the type-level sweep convention):
    /// `0` for a null arc (`start_angle == end_angle`), `2π` for a full circle.
    pub fn sweep(&self) -> f64 {
        let d = self.end_angle - self.start_angle;
        if !d.is_finite() {
            return 0.0;
        }
        if d.abs() <= SWEEP_EPS {
            return 0.0;
        }
        let s = norm_angle(d);
        if s <= SWEEP_EPS || s >= TAU - SWEEP_EPS {
            TAU
        } else {
            s
        }
    }

    /// `true` if the arc covers a whole turn (sweep `2π`).
    pub fn is_full_circle(&self) -> bool {
        self.sweep() == TAU
    }

    /// `true` if the arc has a zero sweep (degenerate, a single point).
    pub fn is_null(&self) -> bool {
        self.sweep() == 0.0
    }

    /// Point of the arc's circle in direction `angle`.
    pub fn point_at_angle(&self, angle: f64) -> Point2 {
        self.center + Vec2::new(angle.cos(), angle.sin()) * self.radius
    }

    /// Returns `true` if the direction `angle` lies within the arc's sweep.
    pub fn contains_angle(&self, angle: f64, tol: f64) -> bool {
        let d = norm_angle(angle - self.start_angle);
        d <= self.sweep() + tol || d >= TAU - tol
    }

    /// Arc through three points, or `None` if they are collinear.
    pub fn from_three_points(a: Point2, b: Point2, c: Point2) -> Option<Arc2> {
        let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
        if d.abs() < 1e-12 {
            return None;
        }
        let sq = |p: Point2| p.x * p.x + p.y * p.y;
        let ux = (sq(a) * (b.y - c.y) + sq(b) * (c.y - a.y) + sq(c) * (a.y - b.y)) / d;
        let uy = (sq(a) * (c.x - b.x) + sq(b) * (a.x - c.x) + sq(c) * (b.x - a.x)) / d;
        let center = Point2::new(ux, uy);
        let ang = |p: Point2| (p - center).angle();
        let (sa, ma, ea) = (ang(a), ang(b), ang(c));
        let ccw = norm_angle(ma - sa) <= norm_angle(ea - sa);
        let (start_angle, end_angle) = if ccw { (sa, ea) } else { (ea, sa) };
        Some(Arc2 {
            center,
            radius: center.distance(a),
            start_angle,
            end_angle,
        })
    }
}

/// A polyline whose segments may be arcs, encoded with DXF-style bulges
/// (`bulge = tan(sweep / 4)`, positive = counter-clockwise).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Polyline2 {
    /// Vertices.
    pub vertices: Vec<Point2>,
    /// Bulge of the segment starting at each vertex (same length as `vertices`).
    pub bulges: Vec<f64>,
    /// Closed polyline.
    pub closed: bool,
}

/// Converts a bulge segment `(a → b, bulge)` to an arc. Returns `None` for straight segments.
pub fn bulge_to_arc(a: Point2, b: Point2, bulge: f64) -> Option<Arc2> {
    if bulge.abs() < 1e-12 || a.distance(b) < 1e-12 {
        return None;
    }
    let chord = b - a;
    let sweep = 4.0 * bulge.atan();
    let radius = chord.length() / (2.0 * (sweep / 2.0).sin()).abs();
    // Centre lies on the chord's perpendicular bisector.
    let mid = a.midpoint(b);
    let sagitta_dist = radius * (sweep / 2.0).cos();
    let n = chord.perp().normalized()?;
    let center = mid + n * (sagitta_dist * sweep.signum());
    let (sa, ea) = ((a - center).angle(), (b - center).angle());
    Some(if bulge > 0.0 {
        Arc2 {
            center,
            radius,
            start_angle: sa,
            end_angle: ea,
        }
    } else {
        Arc2 {
            center,
            radius,
            start_angle: ea,
            end_angle: sa,
        }
    })
}

/// Any supported 2D curve.
///
/// Every curve has a traversal direction (parameter `t` from `0` to `1`): circles run
/// counter-clockwise from angle `0`, [`Curve2::Arc`] counter-clockwise, [`Curve2::ArcCw`]
/// clockwise. [`Curve2::reversed`] is exact for every variant.
///
/// The enum is `#[non_exhaustive]`: new curve kinds (ellipses…) will be added; match with a
/// wildcard arm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Curve2 {
    /// Line segment.
    Line(Line2),
    /// Circle.
    Circle(Circle2),
    /// Arc traversed counter-clockwise, from `start_angle` to `end_angle`.
    Arc(Arc2),
    /// Arc traversed **clockwise**, from `end_angle` back to `start_angle`. The geometry is
    /// the same as `Arc` (the arc's angles still describe it counter-clockwise); only the
    /// direction differs. This is what [`Curve2::reversed`] returns for an arc.
    ArcCw(Arc2),
    /// Bulge polyline.
    Polyline(Polyline2),
    /// NURBS curve.
    Nurbs(Nurbs2),
}

impl Curve2 {
    /// Clockwise arc from direction `from_angle` to direction `to_angle` (a
    /// [`Curve2::ArcCw`] whose counter-clockwise description runs `to_angle → from_angle`).
    pub fn arc_cw(center: Point2, radius: f64, from_angle: f64, to_angle: f64) -> Curve2 {
        Curve2::ArcCw(Arc2 {
            center,
            radius,
            start_angle: to_angle,
            end_angle: from_angle,
        })
    }

    /// Point at normalized parameter `t ∈ [0, 1]`.
    ///
    /// For polylines this is `O(n)` per call (arc-length parameterization); to query many
    /// points use [`Curve2::sampler`] (`O(log n)` per point after an `O(n)` setup).
    pub fn point_at(&self, t: f64) -> Point2 {
        match self {
            Curve2::Polyline(p) => p.param().point_at(t),
            _ => self.point_at_simple(t),
        }
    }

    /// `point_at` for every variant but polylines (all `O(1)` except NURBS).
    fn point_at_simple(&self, t: f64) -> Point2 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        match self {
            Curve2::Line(l) => l.start.lerp(l.end, t),
            Curve2::Circle(c) => {
                let a = TAU * t;
                c.center + Vec2::new(a.cos(), a.sin()) * c.radius
            }
            Curve2::Arc(a) => a.point_at_angle(a.start_angle + a.sweep() * t),
            Curve2::ArcCw(a) => a.point_at_angle(a.start_angle + a.sweep() * (1.0 - t)),
            Curve2::Polyline(p) => p.param().point_at(t),
            Curve2::Nurbs(n) => n.point_at(n.domain().0 + (n.domain().1 - n.domain().0) * t),
        }
    }

    /// Precomputes what repeated [`Curve2::point_at`] queries need (cumulative segment
    /// lengths for polylines). The sampler returns exactly the same points as `point_at`.
    pub fn sampler(&self) -> CurveSampler<'_> {
        CurveSampler {
            curve: self,
            polyline: match self {
                Curve2::Polyline(p) => Some(p.param()),
                _ => None,
            },
        }
    }

    /// `true` if the curve is traversed clockwise (only [`Curve2::ArcCw`]).
    pub fn is_clockwise_arc(&self) -> bool {
        matches!(self, Curve2::ArcCw(_))
    }

    /// Start point.
    pub fn start(&self) -> Point2 {
        self.point_at(0.0)
    }

    /// End point.
    pub fn end(&self) -> Point2 {
        self.point_at(1.0)
    }

    /// Arc length (NURBS: numerical approximation).
    pub fn length(&self) -> f64 {
        match self {
            Curve2::Line(l) => l.start.distance(l.end),
            Curve2::Circle(c) => TAU * c.radius,
            Curve2::Arc(a) | Curve2::ArcCw(a) => a.sweep() * a.radius,
            Curve2::Polyline(p) => (0..p.segment_count()).map(|i| p.segment_length(i)).sum(),
            Curve2::Nurbs(_) => {
                let pts = self.tessellate(1e-4);
                pts.windows(2).map(|w| w[0].distance(w[1])).sum()
            }
        }
    }

    /// Approximates the curve by points with a maximum chordal deviation `tol`.
    pub fn tessellate(&self, tol: f64) -> Vec<Point2> {
        let tol = tol.max(1e-9);
        let arc_steps = |r: f64, sweep: f64| -> usize {
            if r <= tol {
                return 1;
            }
            let max_step = 2.0 * (1.0 - tol / r).clamp(-1.0, 1.0).acos();
            ((sweep / max_step.max(1e-6)).ceil() as usize).clamp(1, 100_000)
        };
        let sample = |n: usize| -> Vec<Point2> {
            (0..=n)
                .map(|i| self.point_at_simple(i as f64 / n as f64))
                .collect()
        };
        match self {
            Curve2::Line(l) => vec![l.start, l.end],
            Curve2::Circle(c) => sample(arc_steps(c.radius, TAU).max(3)),
            Curve2::Arc(a) | Curve2::ArcCw(a) => sample(arc_steps(a.radius, a.sweep())),
            Curve2::Polyline(p) => {
                let mut out: Vec<Point2> = p.vertices.first().copied().into_iter().collect();
                for i in 0..p.segment_count() {
                    let (a, b, bulge) = p.segment(i);
                    let steps = match bulge_to_arc(a, b, bulge) {
                        Some(arc) => arc_steps(arc.radius, (4.0 * bulge.atan()).abs()),
                        None => 1,
                    };
                    out.extend((1..=steps).map(|k| p.segment_point(i, k as f64 / steps as f64)));
                }
                out
            }
            Curve2::Nurbs(n) => n.tessellate(tol),
        }
    }

    /// Bounding box (exact for lines/circles/arcs, from tessellation for NURBS).
    pub fn bbox(&self) -> BBox2 {
        match self {
            Curve2::Line(l) => BBox2::from_points([l.start, l.end]),
            Curve2::Circle(c) => BBox2::from_points([
                c.center + Vec2::new(-c.radius, -c.radius),
                c.center + Vec2::new(c.radius, c.radius),
            ]),
            Curve2::Arc(a) | Curve2::ArcCw(a) => {
                let mut b = BBox2::from_points([self.start(), self.end()]);
                for k in 0..4 {
                    let ang = k as f64 * std::f64::consts::FRAC_PI_2;
                    if a.contains_angle(ang, 0.0) {
                        b = b.including(a.center + Vec2::new(ang.cos(), ang.sin()) * a.radius);
                    }
                }
                b
            }
            Curve2::Polyline(p) => p
                .segments()
                .iter()
                .fold(BBox2::EMPTY, |b, s| b.union(s.bbox())),
            Curve2::Nurbs(n) => BBox2::from_points(n.control_points.iter().copied())
                .union(BBox2::from_points(self.tessellate(1e-3))),
        }
    }

    /// Closest point on the curve to `p` and its normalized parameter.
    pub fn closest_point(&self, p: Point2) -> (Point2, f64) {
        match self {
            Curve2::Line(l) => {
                let d = l.end - l.start;
                let len2 = d.length_squared();
                let t = if len2 > 0.0 {
                    ((p - l.start).dot(d) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (l.start.lerp(l.end, t), t)
            }
            Curve2::Circle(c) => {
                let ang = norm_angle((p - c.center).angle());
                let t = ang / TAU;
                (self.point_at(t), t)
            }
            Curve2::ArcCw(a) => {
                let (p, t) = Curve2::Arc(*a).closest_point(p);
                (p, 1.0 - t)
            }
            Curve2::Arc(a) => {
                let ang = (p - a.center).angle();
                if a.contains_angle(ang, 0.0) {
                    let sweep = a.sweep();
                    let t = if sweep > 0.0 {
                        (norm_angle(ang - a.start_angle) / sweep).min(1.0)
                    } else {
                        0.0
                    };
                    (self.point_at(t), t)
                } else if p.distance(self.start()) <= p.distance(self.end()) {
                    (self.start(), 0.0)
                } else {
                    (self.end(), 1.0)
                }
            }
            Curve2::Polyline(_) | Curve2::Nurbs(_) => {
                // Dense sampling then local refinement by golden-section search.
                let n = 256;
                let sampler = self.sampler();
                let dist = |t: f64| sampler.point_at(t).distance(p);
                let best = (0..=n)
                    .map(|i| i as f64 / n as f64)
                    .min_by(|a, b| dist(*a).total_cmp(&dist(*b)))
                    .unwrap_or(0.0);
                let (mut lo, mut hi) = (
                    (best - 1.0 / n as f64).max(0.0),
                    (best + 1.0 / n as f64).min(1.0),
                );
                let g = 0.618_033_988_749_895;
                for _ in 0..60 {
                    let (m1, m2) = (hi - g * (hi - lo), lo + g * (hi - lo));
                    if dist(m1) < dist(m2) {
                        hi = m2
                    } else {
                        lo = m1
                    }
                }
                let t = 0.5 * (lo + hi);
                (sampler.point_at(t), t)
            }
        }
    }

    /// Reversed curve: same geometry, opposite direction, so that
    /// `reversed().point_at(t) == point_at(1 - t)`.
    ///
    /// Arcs become [`Curve2::ArcCw`] (and back: reversing twice gives the original curve
    /// exactly). A circle becomes a clockwise full-circle arc starting at angle `0`.
    pub fn reversed(&self) -> Curve2 {
        match self {
            Curve2::Line(l) => Curve2::Line(Line2 {
                start: l.end,
                end: l.start,
            }),
            Curve2::Circle(c) => Curve2::ArcCw(Arc2::full_circle(c.center, c.radius, 0.0)),
            Curve2::Arc(a) => Curve2::ArcCw(*a),
            Curve2::ArcCw(a) => Curve2::Arc(*a),
            Curve2::Polyline(p) => {
                let n = p.vertices.len();
                let bulge = |j: usize| p.bulges.get(j).copied().unwrap_or(0.0);
                let (vertices, bulges) = if p.closed {
                    // Keep the start vertex: v0, v(n-1), …, v1. Reversed segment i is the
                    // original segment n-1-i.
                    (
                        (0..n).map(|i| p.vertices[(n - i) % n]).collect(),
                        (0..n).map(|i| -bulge(n - 1 - i)).collect(),
                    )
                } else {
                    // Reversed segment i is the original segment n-2-i; the last vertex
                    // starts no segment.
                    (
                        p.vertices.iter().rev().copied().collect(),
                        (0..n)
                            .map(|i| if i + 1 < n { -bulge(n - 2 - i) } else { 0.0 })
                            .collect(),
                    )
                };
                Curve2::Polyline(Polyline2 {
                    vertices,
                    bulges,
                    closed: p.closed,
                })
            }
            Curve2::Nurbs(n) => Curve2::Nurbs(n.reversed()),
        }
    }
}

impl Polyline2 {
    /// Straight polyline through points.
    pub fn from_points(points: Vec<Point2>, closed: bool) -> Self {
        let n = points.len();
        Self {
            vertices: points,
            bulges: vec![0.0; n],
            closed,
        }
    }

    /// Number of segments.
    pub fn segment_count(&self) -> usize {
        let n = self.vertices.len();
        match n {
            0 | 1 => 0,
            _ if self.closed => n,
            _ => n - 1,
        }
    }

    /// Segment `i` as `(start, end, bulge)`.
    pub fn segment(&self, i: usize) -> (Point2, Point2, f64) {
        let n = self.vertices.len();
        (
            self.vertices[i],
            self.vertices[(i + 1) % n],
            self.bulges.get(i).copied().unwrap_or(0.0),
        )
    }

    /// Point at parameter `t ∈ [0, 1]` along segment `i`, following the bulge direction.
    pub fn segment_point(&self, i: usize, t: f64) -> Point2 {
        let (a, b, bulge) = self.segment(i);
        match bulge_to_arc(a, b, bulge) {
            None => a.lerp(b, t),
            Some(arc) => {
                let sweep = 4.0 * bulge.atan();
                let ang = (a - arc.center).angle() + sweep * t;
                arc.center + Vec2::new(ang.cos(), ang.sin()) * arc.radius
            }
        }
    }

    /// Length of segment `i`.
    pub fn segment_length(&self, i: usize) -> f64 {
        let (a, b, bulge) = self.segment(i);
        match bulge_to_arc(a, b, bulge) {
            None => a.distance(b),
            Some(arc) => arc.radius * (4.0 * bulge.atan()).abs(),
        }
    }

    /// Arc-length parameterization (cumulative segment lengths), built in `O(n)`; each
    /// [`PolylineParam::point_at`] is then `O(log n)`.
    pub fn param(&self) -> PolylineParam<'_> {
        let n = self.segment_count();
        let mut cumulative = Vec::with_capacity(n + 1);
        cumulative.push(0.0);
        let mut acc = 0.0;
        for i in 0..n {
            acc += self.segment_length(i);
            cumulative.push(acc);
        }
        PolylineParam {
            polyline: self,
            cumulative,
        }
    }

    /// The segments as lines and arcs **in traversal order**: arcs of negative bulge are
    /// [`Curve2::ArcCw`]. Zero-length segments are skipped.
    pub fn directed_segments(&self) -> Vec<Curve2> {
        (0..self.segment_count())
            .filter_map(|i| {
                let (a, b, bulge) = self.segment(i);
                if a.distance(b) < 1e-12 {
                    return None;
                }
                Some(match bulge_to_arc(a, b, bulge) {
                    Some(arc) if bulge > 0.0 => Curve2::Arc(arc),
                    Some(arc) => Curve2::ArcCw(arc),
                    None => Curve2::Line(Line2 { start: a, end: b }),
                })
            })
            .collect()
    }

    /// The segments as lines and arcs (arcs normalized counter-clockwise; use
    /// [`Polyline2::directed_segments`] or [`Polyline2::segment_point`] for traversal
    /// order).
    pub fn segments(&self) -> Vec<Curve2> {
        let n = self.vertices.len();
        if n < 2 {
            return Vec::new();
        }
        let count = if self.closed { n } else { n - 1 };
        (0..count)
            .filter_map(|i| {
                let (a, b) = (self.vertices[i], self.vertices[(i + 1) % n]);
                if a.distance(b) < 1e-12 {
                    return None;
                }
                let bulge = self.bulges.get(i).copied().unwrap_or(0.0);
                Some(match bulge_to_arc(a, b, bulge) {
                    Some(arc) => Curve2::Arc(arc),
                    None => Curve2::Line(Line2 { start: a, end: b }),
                })
            })
            .collect()
    }

    /// Signed area (positive = counter-clockwise), accounting for arc segments.
    pub fn signed_area(&self) -> f64 {
        let n = self.vertices.len();
        if n < 3 && !(n == 2 && self.bulges.iter().any(|b| b.abs() > 0.0)) {
            return 0.0;
        }
        let mut area = 0.0;
        for i in 0..n {
            let (a, b) = (self.vertices[i], self.vertices[(i + 1) % n]);
            area += a.x * b.y - b.x * a.y;
            let bulge = self.bulges.get(i).copied().unwrap_or(0.0);
            if let Some(arc) = bulge_to_arc(a, b, bulge) {
                let sweep = 4.0 * bulge.atan();
                // Circular segment area, signed with the bulge direction.
                let seg = 0.5 * arc.radius * arc.radius * (sweep.abs() - sweep.abs().sin());
                area += 2.0 * seg * sweep.signum();
            }
        }
        0.5 * area
    }
}

/// Arc-length parameterization of a [`Polyline2`]: cumulative segment lengths, so that
/// locating a parameter is a binary search (`O(log n)`).
#[derive(Debug, Clone)]
pub struct PolylineParam<'a> {
    polyline: &'a Polyline2,
    /// `cumulative[i]` = length of the first `i` segments; `segment_count + 1` entries.
    cumulative: Vec<f64>,
}

impl PolylineParam<'_> {
    /// Total length of the polyline.
    pub fn total_length(&self) -> f64 {
        self.cumulative.last().copied().unwrap_or(0.0)
    }

    /// Cumulative lengths (`segment_count + 1` entries, starting at `0`).
    pub fn cumulative_lengths(&self) -> &[f64] {
        &self.cumulative
    }

    /// Segment index and local parameter `∈ [0, 1]` of the normalized parameter `t`, or
    /// `None` for a polyline without segments.
    pub fn locate(&self, t: f64) -> Option<(usize, f64)> {
        let n = self.cumulative.len().checked_sub(1).filter(|n| *n > 0)?;
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let target = t * self.total_length();
        // First segment whose end reaches the target.
        let i = self.cumulative[1..]
            .partition_point(|c| *c < target)
            .min(n - 1);
        let len = self.cumulative[i + 1] - self.cumulative[i];
        let local = if len > 0.0 {
            ((target - self.cumulative[i]) / len).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((i, local))
    }

    /// Point at normalized (arc-length) parameter `t ∈ [0, 1]`.
    pub fn point_at(&self, t: f64) -> Point2 {
        match self.locate(t) {
            Some((i, local)) => self.polyline.segment_point(i, local),
            None => self
                .polyline
                .vertices
                .first()
                .copied()
                .unwrap_or(Point2::ORIGIN),
        }
    }
}

/// Repeated point queries on a curve (see [`Curve2::sampler`]).
#[derive(Debug, Clone)]
pub struct CurveSampler<'a> {
    curve: &'a Curve2,
    polyline: Option<PolylineParam<'a>>,
}

impl CurveSampler<'_> {
    /// Same as [`Curve2::point_at`], `O(log n)` for polylines.
    pub fn point_at(&self, t: f64) -> Point2 {
        match &self.polyline {
            Some(p) => p.point_at(t),
            None => self.curve.point_at_simple(t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use std::f64::consts::{FRAC_PI_2, PI};

    #[test]
    fn bulge_semicircle() {
        let a = bulge_to_arc(Point2::new(0.0, 0.0), Point2::new(2.0, 0.0), 1.0).expect("arc");
        assert_relative_eq!(a.radius, 1.0, epsilon = 1e-12);
        assert_relative_eq!(a.center.x, 1.0, epsilon = 1e-12);
        assert_relative_eq!(a.center.y, 0.0, epsilon = 1e-12);
        assert_relative_eq!(a.sweep(), PI, epsilon = 1e-12);
        // Positive bulge = CCW from (0,0) to (2,0) → arc goes below the chord.
        let mid = Curve2::Arc(a).point_at(0.5);
        assert_relative_eq!(mid.y, -1.0, epsilon = 1e-12);
    }

    #[test]
    fn quarter_bulge_radius() {
        let b = (FRAC_PI_2 / 4.0).tan();
        let a = bulge_to_arc(Point2::new(1.0, 0.0), Point2::new(0.0, 1.0), b).expect("arc");
        assert_relative_eq!(a.radius, 1.0, epsilon = 1e-12);
        assert_relative_eq!(a.center.x, 0.0, epsilon = 1e-12);
        assert_relative_eq!(a.center.y, 0.0, epsilon = 1e-12);
    }

    #[test]
    fn rounded_rectangle_area() {
        // 10x10 square with a semicircular bump on the right side (radius 5).
        let mut p = Polyline2::from_points(
            vec![
                Point2::new(0.0, 0.0),
                Point2::new(10.0, 0.0),
                Point2::new(10.0, 10.0),
                Point2::new(0.0, 10.0),
            ],
            true,
        );
        p.bulges[1] = 1.0; // CCW semicircle from (10,0) to (10,10) → bulges outward (+x).
        assert_relative_eq!(p.signed_area(), 100.0 + 0.5 * PI * 25.0, epsilon = 1e-9);
        assert_relative_eq!(
            Curve2::Polyline(p).length(),
            30.0 + PI * 5.0,
            epsilon = 1e-9
        );
    }

    #[test]
    fn arc_bbox_includes_extremes() {
        let a = Curve2::Arc(Arc2 {
            center: Point2::ORIGIN,
            radius: 1.0,
            start_angle: -0.1,
            end_angle: PI,
        });
        let b = a.bbox();
        assert_relative_eq!(b.max.x, 1.0);
        assert_relative_eq!(b.max.y, 1.0);
        assert!(b.min.y < 0.0 && b.min.y > -0.2);
    }

    #[test]
    fn tessellation_respects_tolerance() {
        let c = Curve2::Circle(Circle2 {
            center: Point2::ORIGIN,
            radius: 100.0,
        });
        let tol = 0.01;
        let pts = c.tessellate(tol);
        for w in pts.windows(2) {
            let mid = w[0].midpoint(w[1]);
            assert!(100.0 - mid.to_vec().length() <= tol + 1e-9);
        }
    }

    #[test]
    fn three_point_arc() {
        let a = Arc2::from_three_points(
            Point2::new(1.0, 0.0),
            Point2::new(0.0, 1.0),
            Point2::new(-1.0, 0.0),
        )
        .expect("arc");
        assert_relative_eq!(a.radius, 1.0, epsilon = 1e-12);
        assert_relative_eq!(a.sweep(), PI, epsilon = 1e-12);
        // Clockwise input order produces the same geometric arc.
        let b = Arc2::from_three_points(
            Point2::new(-1.0, 0.0),
            Point2::new(0.0, 1.0),
            Point2::new(1.0, 0.0),
        )
        .expect("arc");
        assert_relative_eq!(b.sweep(), PI, epsilon = 1e-12);
        assert!(
            Arc2::from_three_points(Point2::ORIGIN, Point2::new(1.0, 1.0), Point2::new(2.0, 2.0))
                .is_none()
        );
    }

    #[test]
    fn closest_points() {
        let l = Curve2::Line(Line2 {
            start: Point2::ORIGIN,
            end: Point2::new(10.0, 0.0),
        });
        let (p, t) = l.closest_point(Point2::new(3.0, 5.0));
        assert_eq!(p, Point2::new(3.0, 0.0));
        assert_relative_eq!(t, 0.3);
        let a = Curve2::Arc(Arc2 {
            center: Point2::ORIGIN,
            radius: 2.0,
            start_angle: 0.0,
            end_angle: FRAC_PI_2,
        });
        let (p, _) = a.closest_point(Point2::new(5.0, -1.0));
        assert_eq!(p, a.start());
        let poly = Curve2::Polyline(Polyline2::from_points(
            vec![
                Point2::ORIGIN,
                Point2::new(10.0, 0.0),
                Point2::new(10.0, 10.0),
            ],
            false,
        ));
        let (p, _) = poly.closest_point(Point2::new(12.0, 5.0));
        assert_relative_eq!(p.x, 10.0, epsilon = 1e-6);
        assert_relative_eq!(p.y, 5.0, epsilon = 1e-6);
    }

    #[test]
    fn polyline_reverse_keeps_geometry() {
        let mut p = Polyline2::from_points(
            vec![Point2::ORIGIN, Point2::new(2.0, 0.0), Point2::new(2.0, 2.0)],
            false,
        );
        p.bulges[0] = 0.5;
        let c = Curve2::Polyline(p);
        let r = c.reversed();
        assert_relative_eq!(c.length(), r.length(), epsilon = 1e-9);
        assert!(c.start().distance(r.end()) < 1e-12);
        assert!(c.point_at(0.25).distance(r.point_at(0.75)) < 1e-9);
    }
}
