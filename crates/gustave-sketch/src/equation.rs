//! Scalar residual equations and their exact derivatives.
//!
//! Every constraint is lowered into one or more scalar equations `f(x) = 0` over a small
//! set of local parameters (at most [`MAX_LOCAL`]). The residual functions are written once,
//! generically over the [`Real`] trait, and evaluated either with plain `f64` (residuals only)
//! or with forward-mode dual numbers [`Dual`] which carry the exact gradient with respect to
//! the local parameters. This yields analytic Jacobians without hand-written derivative code.

use crate::ids::{ArcId, ConstraintId, ParamId};
use std::ops::{Add, Div, Mul, Neg, Sub};

/// Maximum number of distinct parameters a single equation may depend on.
pub(crate) const MAX_LOCAL: usize = 12;

/// Minimal scalar abstraction used by the residual functions.
pub(crate) trait Real:
    Copy
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
    + Add<f64, Output = Self>
    + Sub<f64, Output = Self>
    + Mul<f64, Output = Self>
{
    /// Value part.
    fn val(self) -> f64;
    /// A constant (zero derivative).
    fn cst(v: f64) -> Self;
    /// Square root (derivative set to zero at the origin).
    fn sqrt(self) -> Self;
    /// Four-quadrant arc tangent of `self / x` (derivative set to zero at the origin).
    fn atan2(self, x: Self) -> Self;
    /// Absolute value.
    fn abs(self) -> Self {
        if self.val() < 0.0 { -self } else { self }
    }
}

impl Real for f64 {
    fn val(self) -> f64 {
        self
    }
    fn cst(v: f64) -> Self {
        v
    }
    fn sqrt(self) -> Self {
        f64::sqrt(self.max(0.0))
    }
    fn atan2(self, x: Self) -> Self {
        f64::atan2(self, x)
    }
}

/// Forward-mode dual number with a fixed-size gradient.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dual {
    pub v: f64,
    pub d: [f64; MAX_LOCAL],
}

impl Dual {
    /// Independent variable number `i`.
    pub fn var(v: f64, i: usize) -> Self {
        let mut d = [0.0; MAX_LOCAL];
        d[i] = 1.0;
        Dual { v, d }
    }
    fn map(self, v: f64, k: f64) -> Self {
        let mut d = self.d;
        for x in &mut d {
            *x *= k;
        }
        Dual { v, d }
    }
}

impl Add for Dual {
    type Output = Dual;
    fn add(self, o: Dual) -> Dual {
        let mut d = self.d;
        for (x, y) in d.iter_mut().zip(o.d) {
            *x += y;
        }
        Dual { v: self.v + o.v, d }
    }
}
impl Sub for Dual {
    type Output = Dual;
    fn sub(self, o: Dual) -> Dual {
        let mut d = self.d;
        for (x, y) in d.iter_mut().zip(o.d) {
            *x -= y;
        }
        Dual { v: self.v - o.v, d }
    }
}
impl Mul for Dual {
    type Output = Dual;
    fn mul(self, o: Dual) -> Dual {
        let mut d = [0.0; MAX_LOCAL];
        for (i, x) in d.iter_mut().enumerate() {
            *x = self.d[i] * o.v + o.d[i] * self.v;
        }
        Dual { v: self.v * o.v, d }
    }
}
impl Div for Dual {
    type Output = Dual;
    fn div(self, o: Dual) -> Dual {
        let inv = 1.0 / o.v;
        let q = self.v * inv;
        let mut d = [0.0; MAX_LOCAL];
        for (i, x) in d.iter_mut().enumerate() {
            *x = (self.d[i] - q * o.d[i]) * inv;
        }
        Dual { v: q, d }
    }
}
impl Neg for Dual {
    type Output = Dual;
    fn neg(self) -> Dual {
        self.map(-self.v, -1.0)
    }
}
impl Add<f64> for Dual {
    type Output = Dual;
    fn add(self, o: f64) -> Dual {
        Dual {
            v: self.v + o,
            d: self.d,
        }
    }
}
impl Sub<f64> for Dual {
    type Output = Dual;
    fn sub(self, o: f64) -> Dual {
        Dual {
            v: self.v - o,
            d: self.d,
        }
    }
}
impl Mul<f64> for Dual {
    type Output = Dual;
    fn mul(self, o: f64) -> Dual {
        self.map(self.v * o, o)
    }
}

impl Real for Dual {
    fn val(self) -> f64 {
        self.v
    }
    fn cst(v: f64) -> Self {
        Dual {
            v,
            d: [0.0; MAX_LOCAL],
        }
    }
    fn sqrt(self) -> Self {
        if self.v <= 0.0 {
            return Dual::cst(0.0);
        }
        let s = self.v.sqrt();
        self.map(s, 0.5 / s)
    }
    fn atan2(self, x: Self) -> Self {
        // d atan2(y, x) = (x dy − y dx) / (x² + y²).
        let r2 = x.v * x.v + self.v * self.v;
        let mut d = [0.0; MAX_LOCAL];
        if r2 > 0.0 {
            for (i, v) in d.iter_mut().enumerate() {
                *v = (x.v * self.d[i] - self.v * x.d[i]) / r2;
            }
        }
        Dual {
            v: self.v.atan2(x.v),
            d,
        }
    }
}

/// Local slot of a point: indices of its x and y parameters in the local array.
pub(crate) type Pt = (u8, u8);

/// A radius expression: a radius parameter (circle) or the distance center-start (arc).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Rad {
    /// Explicit radius parameter.
    Param(u8),
    /// `|start - center|` for an arc.
    Arc { center: Pt, start: Pt },
}

/// Residual function kinds, referring to local parameter slots.
#[derive(Debug, Clone, Copy)]
pub(crate) enum EqKind {
    /// `v[a] - v[b] - c`.
    Diff { a: u8, b: u8, c: f64 },
    /// `k * v[a] - c`.
    Value { a: u8, k: f64, c: f64 },
    /// `v[m] - (v[a] + v[b]) / 2`.
    Mid { m: u8, a: u8, b: u8 },
    /// Signed (or absolute) distance from `p` to line `(a, b)`, minus `c`.
    PtLine {
        p: Pt,
        a: Pt,
        b: Pt,
        abs: bool,
        c: f64,
    },
    /// `|q - p| - c`.
    PtPt { p: Pt, q: Pt, c: f64 },
    /// `|p - center| - r`.
    PtCircle { p: Pt, center: Pt, r: Rad },
    /// `k * r - c`.
    RadValue { r: Rad, k: f64, c: f64 },
    /// `r1 - r2`.
    EqualRad { r1: Rad, r2: Rad },
    /// `|dist(center, line)| - r`.
    LineTangent { a: Pt, b: Pt, center: Pt, r: Rad },
    /// `|c1 - c2| - (r1 + r2)` (external) or `|c1 - c2| - |r1 - r2|` (internal).
    CircleTangent {
        c1: Pt,
        r1: Rad,
        c2: Pt,
        r2: Rad,
        internal: bool,
    },
    /// `|b1 - a1| - |b2 - a2|`.
    EqualLen { a1: Pt, b1: Pt, a2: Pt, b2: Pt },
    /// `sin(angle(d1, d2) - angle)` with `d = b - a`; `oriented`: see [`oriented`].
    LineAngle {
        a1: Pt,
        b1: Pt,
        a2: Pt,
        b2: Pt,
        cos: f64,
        sin: f64,
        oriented: bool,
    },
    /// `sin(angle(x, d) - angle)` with `d = b - a` (inclination of a line); `oriented`:
    /// see [`oriented`].
    Incline {
        a: Pt,
        b: Pt,
        cos: f64,
        sin: f64,
        oriented: bool,
    },
    /// `|q - c1| + k (r1 + r2) - c`: gap between the edge of a circle (centre `c1`,
    /// radius `r1`) and a point `q` or the edge of a second circle (centre `q`, radius
    /// `r2`); `k = -1` for the nearest edges, `+1` for the farthest ones.
    EdgeGap {
        c1: Pt,
        r1: Rad,
        q: Pt,
        r2: Option<Rad>,
        k: f64,
        c: f64,
    },
    /// `|dist(center, line (a, b))| + k r - c`: gap between the edge of a circle and a line.
    LineGap {
        a: Pt,
        b: Pt,
        center: Pt,
        r: Rad,
        k: f64,
        c: f64,
    },
    /// `(q - p) · (b - a) / |b - a|` (segment `pq` perpendicular to the axis).
    SymPerp { p: Pt, q: Pt, a: Pt, b: Pt },
    /// Signed distance from the midpoint of `pq` to the axis `(a, b)`.
    SymMid { p: Pt, q: Pt, a: Pt, b: Pt },
    /// `|start − center| · sweep − c`, the sweep being the counter-clockwise angle from
    /// the start radius to the end radius, in `(0, 2π]` (developed length of an arc).
    ArcLen {
        center: Pt,
        start: Pt,
        end: Pt,
        c: f64,
    },
}

/// Residual of an **oriented** angle equation from `s = sin(Δ)` and `c = cos(Δ)`, `Δ`
/// being the gap between the current and the wanted angle.
///
/// `sin(Δ)` alone vanishes at `Δ = 0` **and** `Δ = π`: the solver then keeps whichever
/// branch is closer to the current geometry, so the shape depended on the history of the
/// values typed (review R-011). This residual equals `sin(Δ)` while `cos(Δ) ≥ 0` and
/// continues as `±(2 − |sin Δ|)` beyond (C¹ at `|Δ| = π/2`, slope 1 at `Δ = π`): its only
/// zero is `Δ = 0`.
pub(crate) fn oriented<T: Real>(s: T, c: T) -> T {
    if c.val() >= 0.0 {
        s
    } else if s.val() >= 0.0 {
        T::cst(2.0) - s
    } else {
        T::cst(-2.0) - s
    }
}

/// Origin of an equation, used for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EqSource {
    /// A user constraint.
    Constraint(ConstraintId),
    /// The implicit equal-radius condition of an arc.
    Arc(ArcId),
    /// A soft drag goal (never reported).
    Drag,
}

/// A scalar equation over a set of (deduplicated) global parameters.
#[derive(Debug, Clone)]
pub(crate) struct Equation {
    pub source: EqSource,
    pub params: Vec<ParamId>,
    pub kind: EqKind,
}

const LEN_FLOOR: f64 = 1e-12;

fn norm<S: Real>(x: S, y: S) -> S {
    (x * x + y * y).sqrt()
}

fn safe_len<S: Real>(x: S, y: S) -> S {
    let l = norm(x, y);
    if l.val() < LEN_FLOOR {
        S::cst(LEN_FLOOR)
    } else {
        l
    }
}

fn pt<S: Real>(v: &[S], p: Pt) -> (S, S) {
    (v[p.0 as usize], v[p.1 as usize])
}

fn radius<S: Real>(v: &[S], r: Rad) -> S {
    match r {
        Rad::Param(i) => v[i as usize],
        Rad::Arc { center, start } => {
            let (cx, cy) = pt(v, center);
            let (sx, sy) = pt(v, start);
            norm(sx - cx, sy - cy)
        }
    }
}

/// Signed distance from `p` to the line through `a` and `b`.
fn signed_dist<S: Real>(v: &[S], p: Pt, a: Pt, b: Pt) -> S {
    let (px, py) = pt(v, p);
    let (ax, ay) = pt(v, a);
    let (bx, by) = pt(v, b);
    let (dx, dy) = (bx - ax, by - ay);
    (dx * (py - ay) - dy * (px - ax)) / safe_len(dx, dy)
}

impl EqKind {
    /// Signed quantity whose absolute value enters the residual, for the kinds that use
    /// one (unsigned point-line distance, line tangency, internal circle tangency).
    pub(crate) fn abs_arg(&self, v: &[f64]) -> Option<f64> {
        match *self {
            EqKind::PtLine {
                p, a, b, abs: true, ..
            } => Some(signed_dist(v, p, a, b)),
            EqKind::LineTangent { a, b, center, .. } | EqKind::LineGap { a, b, center, .. } => {
                Some(signed_dist(v, center, a, b))
            }
            EqKind::CircleTangent {
                r1,
                r2,
                internal: true,
                ..
            } => Some(radius(v, r1) - radius(v, r2)),
            _ => None,
        }
    }

    /// For unsigned point-line equations (point-line distance, line tangency): local slots of
    /// the point (or circle center) and of the two line end points.
    pub(crate) fn point_and_line(&self) -> Option<(Pt, Pt, Pt)> {
        match *self {
            EqKind::PtLine {
                p, a, b, abs: true, ..
            } => Some((p, a, b)),
            EqKind::LineTangent { a, b, center, .. } | EqKind::LineGap { a, b, center, .. } => {
                Some((center, a, b))
            }
            _ => None,
        }
    }

    /// Local slots of the two end points of a point-point distance equation.
    pub(crate) fn distance_points(&self) -> Option<(Pt, Pt)> {
        match *self {
            EqKind::PtPt { p, q, .. } => Some((p, q)),
            _ => None,
        }
    }

    /// Evaluates the residual on local parameter values `v`.
    ///
    /// `branch` selects how absolute values are evaluated: `0.0` uses `|x|`, `±1.0` forces
    /// `±x` (used to steer the solver onto a given branch, see the solver's branch recovery).
    pub(crate) fn eval<S: Real>(&self, v: &[S], branch: f64) -> S {
        let absb = |x: S| if branch == 0.0 { x.abs() } else { x * branch };
        match *self {
            EqKind::Diff { a, b, c } => v[a as usize] - v[b as usize] - c,
            EqKind::Value { a, k, c } => v[a as usize] * k - c,
            EqKind::Mid { m, a, b } => v[m as usize] - (v[a as usize] + v[b as usize]) * 0.5,
            EqKind::PtLine { p, a, b, abs, c } => {
                let d = signed_dist(v, p, a, b);
                (if abs { absb(d) } else { d }) - c
            }
            EqKind::PtPt { p, q, c } => {
                let (px, py) = pt(v, p);
                let (qx, qy) = pt(v, q);
                norm(qx - px, qy - py) - c
            }
            EqKind::PtCircle { p, center, r } => {
                let (px, py) = pt(v, p);
                let (cx, cy) = pt(v, center);
                norm(px - cx, py - cy) - radius(v, r)
            }
            EqKind::RadValue { r, k, c } => radius(v, r) * k - c,
            EqKind::EqualRad { r1, r2 } => radius(v, r1) - radius(v, r2),
            EqKind::LineTangent { a, b, center, r } => {
                absb(signed_dist(v, center, a, b)) - radius(v, r)
            }
            EqKind::CircleTangent {
                c1,
                r1,
                c2,
                r2,
                internal,
            } => {
                let (x1, y1) = pt(v, c1);
                let (x2, y2) = pt(v, c2);
                let d = norm(x2 - x1, y2 - y1);
                let (r1, r2) = (radius(v, r1), radius(v, r2));
                if internal {
                    d - absb(r1 - r2)
                } else {
                    d - (r1 + r2)
                }
            }
            EqKind::EqualLen { a1, b1, a2, b2 } => {
                let (ax, ay) = pt(v, a1);
                let (bx, by) = pt(v, b1);
                let (cx, cy) = pt(v, a2);
                let (dx, dy) = pt(v, b2);
                norm(bx - ax, by - ay) - norm(dx - cx, dy - cy)
            }
            EqKind::LineAngle {
                a1,
                b1,
                a2,
                b2,
                cos,
                sin,
                oriented: o,
            } => {
                let (ax, ay) = pt(v, a1);
                let (bx, by) = pt(v, b1);
                let (cx, cy) = pt(v, a2);
                let (dx, dy) = pt(v, b2);
                let (ux, uy) = (bx - ax, by - ay);
                let (wx, wy) = (dx - cx, dy - cy);
                let cross = ux * wy - uy * wx;
                let dot = ux * wx + uy * wy;
                let len = safe_len(ux, uy) * safe_len(wx, wy);
                let s = (cross * cos - dot * sin) / len;
                if o {
                    oriented(s, (dot * cos + cross * sin) / len)
                } else {
                    s
                }
            }
            EqKind::Incline {
                a,
                b,
                cos,
                sin,
                oriented: o,
            } => {
                let (ax, ay) = pt(v, a);
                let (bx, by) = pt(v, b);
                let (ux, uy) = (bx - ax, by - ay);
                let len = safe_len(ux, uy);
                let s = (uy * cos - ux * sin) / len;
                if o {
                    oriented(s, (ux * cos + uy * sin) / len)
                } else {
                    s
                }
            }
            EqKind::EdgeGap {
                c1,
                r1,
                q,
                r2,
                k,
                c,
            } => {
                let (x1, y1) = pt(v, c1);
                let (x2, y2) = pt(v, q);
                let mut r = radius(v, r1);
                if let Some(r2) = r2 {
                    r = r + radius(v, r2);
                }
                norm(x2 - x1, y2 - y1) + r * k - c
            }
            EqKind::LineGap {
                a,
                b,
                center,
                r,
                k,
                c,
            } => absb(signed_dist(v, center, a, b)) + radius(v, r) * k - c,
            EqKind::SymPerp { p, q, a, b } => {
                let (px, py) = pt(v, p);
                let (qx, qy) = pt(v, q);
                let (ax, ay) = pt(v, a);
                let (bx, by) = pt(v, b);
                let (dx, dy) = (bx - ax, by - ay);
                ((qx - px) * dx + (qy - py) * dy) / safe_len(dx, dy)
            }
            EqKind::SymMid { p, q, a, b } => {
                let (px, py) = pt(v, p);
                let (qx, qy) = pt(v, q);
                let (ax, ay) = pt(v, a);
                let (bx, by) = pt(v, b);
                let (dx, dy) = (bx - ax, by - ay);
                let (mx, my) = ((px + qx) * 0.5, (py + qy) * 0.5);
                (dx * (my - ay) - dy * (mx - ax)) / safe_len(dx, dy)
            }
            EqKind::ArcLen {
                center,
                start,
                end,
                c,
            } => {
                let (cx, cy) = pt(v, center);
                let (sx, sy) = pt(v, start);
                let (ex, ey) = pt(v, end);
                let (ux, uy) = (sx - cx, sy - cy);
                let (wx, wy) = (ex - cx, ey - cy);
                let mut sweep = (ux * wy - uy * wx).atan2(ux * wx + uy * wy);
                // Décalage constant : la dérivée ne change pas.
                if sweep.val() <= 0.0 {
                    sweep = sweep + std::f64::consts::TAU;
                }
                norm(ux, uy) * sweep - c
            }
        }
    }
}

/// Helper that collects distinct parameters into local slots while building an equation.
#[derive(Debug, Default)]
pub(crate) struct SlotBuilder {
    pub params: Vec<ParamId>,
}

impl SlotBuilder {
    /// Slot of a parameter (allocated on first use).
    pub fn slot(&mut self, p: ParamId) -> u8 {
        if let Some(i) = self.params.iter().position(|&q| q == p) {
            return i as u8;
        }
        self.params.push(p);
        debug_assert!(self.params.len() <= MAX_LOCAL);
        (self.params.len() - 1) as u8
    }
    /// Slots of a point given its two parameters.
    pub fn point(&mut self, p: (ParamId, ParamId)) -> Pt {
        (self.slot(p.0), self.slot(p.1))
    }
}
