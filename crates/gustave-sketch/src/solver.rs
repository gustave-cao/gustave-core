//! Constraint solver and diagnostics.
//!
//! # Algorithm
//!
//! 1. Every constraint is lowered into scalar equations `f_i(x) = 0` (see `equation.rs`).
//! 2. Free parameters are grouped into connected components (union-find over the
//!    parameters shared by equations); each component is solved independently.
//! 3. Each component is solved by a trust-region Gauss–Newton method:
//!    - the Gauss–Newton step is the *least-norm least-squares* solution of `J dx = -r`,
//!      from an ordered, rank-revealing Householder QR factorisation of `Jᵀ` with a tight
//!      rank threshold (exactly dependent rows are folded in through a small Woodbury
//!      system, so redundant constraints do not slow convergence). Least-norm steps keep
//!      under-constrained geometry as close as possible to where it was;
//!    - the step is accepted according to the ratio of actual to predicted decrease of
//!      `‖r‖²`, which adapts the trust radius. When the Gauss–Newton step does not fit, a
//!      Levenberg–Marquardt step `-Jᵀ(JJᵀ + λI)⁻¹ r` with `‖dx‖ <= radius` is used (dogleg
//!      as last resort). This prevents the long steps that a weakly determined parameter
//!      induces (e.g. an angle on a nearly degenerate lever arm), which a plain line search
//!      accepted and which could drift to a spurious asymptotic minimum;
//!    - first-order steps get a geodesic-acceleration correction to follow curved valleys;
//!    - a component is only declared stalled once the trust region has collapsed or `‖r‖²`
//!      no longer decreases (less than 1 % over 10 steps).
//! 4. A stalled component goes through *branch recovery* (restarts on the other branch of
//!    unsigned equations, mirrored or reflected points, tunnelling from near-solutions; see
//!    `Solver::recover_branch`), then through a deterministic *global multi-start* around
//!    the initial configuration (quasi-random Kronecker directions, growing radii; see
//!    `Solver::global_search`) and, only if all of that fails, *conflict isolation*
//!    (re-solving the independent equations only, so that exactly the conflicting
//!    constraints are left unsatisfied). Consistency is always re-checked at the final point.
//! 5. After the solve the Jacobian is factorised once more to obtain the rank (hence the
//!    remaining degrees of freedom), the dependent (redundant or conflicting) equations with
//!    the equations they depend on, and an orthonormal basis of the null space of `J`, from
//!    which the free directions of every entity are derived.
//!
//! Interactive dragging adds *soft* goal equations (dragged point = target) that are solved
//! in the least-squares sense inside the null space of the hard constraints (prioritised
//! least squares), followed by a final hard-only solve.

use crate::entity::EntityKind;
use crate::equation::{Dual, EqSource, Equation, MAX_LOCAL, Real};
use crate::error::SketchError;
use crate::ids::{ConstraintId, EntityId, ParamId, PointId};
use crate::linalg::{Mat, OrderedQr, cholesky, cholesky_solve, sym_eigen, sym_pinv_solve};
use crate::sketch::Sketch;
use gustave_math::Point2;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeSet;

/// Solver settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SolverOptions {
    /// Maximum number of Newton iterations per component. Well-posed sketches converge in a
    /// handful of iterations; the cap matters for curved, nearly singular valleys where the
    /// trust region has to creep, while stalled solves stop earlier (stall detection).
    pub max_iterations: usize,
    /// Absolute residual tolerance (mm for lengths, sine of the angle error for angles).
    pub tolerance: f64,
    /// Relative threshold used to decide that an equation is linearly dependent.
    pub rank_tolerance: f64,
    /// Restore the initial values of a component that could not be solved.
    pub rollback_on_failure: bool,
    /// Compute per-entity freedom (costs one extra pass over the null space).
    pub compute_freedom: bool,
}

impl Default for SolverOptions {
    fn default() -> Self {
        Self {
            max_iterations: 300,
            tolerance: 1e-10,
            rank_tolerance: 1e-8,
            rollback_on_failure: true,
            compute_freedom: true,
        }
    }
}

/// Overall constraint status of a sketch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SketchStatus {
    /// Every degree of freedom is determined and no constraint is superfluous.
    FullyConstrained,
    /// Some degrees of freedom remain.
    UnderConstrained {
        /// Number of remaining degrees of freedom.
        dof: usize,
    },
    /// Some constraints are redundant (consistent but linearly dependent) or conflicting.
    OverConstrained {
        /// Constraints that are implied by others (removing them changes nothing).
        redundant: Vec<ConstraintId>,
        /// Constraints involved in a conflict (cannot all be satisfied together).
        conflicting: Vec<ConstraintId>,
    },
}

impl SketchStatus {
    /// Stable code of the status (ADR-0021): `fully_constrained`, `under_constrained` or
    /// `over_constrained`. Decide on it, never on the status text.
    pub fn code(&self) -> &'static str {
        match self {
            SketchStatus::FullyConstrained => "fully_constrained",
            SketchStatus::UnderConstrained { .. } => "under_constrained",
            SketchStatus::OverConstrained { .. } => "over_constrained",
        }
    }
}

/// A linear dependency found among the constraint equations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    /// The constraint whose equation is implied by (or contradicts) the others.
    pub constraint: ConstraintId,
    /// The constraints it depends on (empty if it only involves fixed parameters).
    pub depends_on: Vec<ConstraintId>,
    /// `true` if the dependent equation is satisfied (redundant), `false` if conflicting.
    pub consistent: bool,
}

/// Remaining freedom of an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityFreedom {
    /// The entity.
    pub entity: EntityId,
    /// Number of independent directions in which the entity can still move or deform
    /// (0 = fully constrained). For a point this is 0, 1 or 2.
    pub free_dof: usize,
}

/// Result of a solve, with diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveReport {
    /// Overall status.
    pub status: SketchStatus,
    /// `true` if every constraint is satisfied within tolerance.
    pub converged: bool,
    /// Remaining degrees of freedom (number of free parameters minus Jacobian rank).
    pub dof: usize,
    /// Maximum number of Newton iterations used by any component.
    pub iterations: usize,
    /// Largest absolute residual at the end of the solve (before any rollback).
    pub max_residual: f64,
    /// Number of independent subsystems that were solved.
    pub components: usize,
    /// Linear dependencies between constraints.
    pub dependencies: Vec<Dependency>,
    /// Constraints left unsatisfied.
    pub unsatisfied: Vec<ConstraintId>,
    /// Remaining freedom per live entity (empty if disabled in the options).
    pub entity_freedom: Vec<EntityFreedom>,
}

impl SolveReport {
    /// Remaining freedom of an entity, if computed.
    pub fn freedom(&self, entity: EntityId) -> Option<usize> {
        self.entity_freedom
            .iter()
            .find(|f| f.entity == entity)
            .map(|f| f.free_dof)
    }

    /// Returns `true` if the point has no remaining freedom (requires freedom computation).
    pub fn is_point_fixed(&self, p: PointId) -> bool {
        self.freedom(p.0) == Some(0)
    }

    /// Returns `true` if the sketch is fully constrained without redundancy.
    pub fn is_fully_constrained(&self) -> bool {
        self.status == SketchStatus::FullyConstrained
    }
}

/// Union-find over parameter indices.
struct Dsu(Vec<usize>);

impl Dsu {
    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a] = b;
        }
    }
}

/// An independent subsystem.
#[derive(Debug, Default)]
struct Component {
    /// Global parameter indices (unknowns), in local column order.
    params: Vec<usize>,
    /// Hard equation indices.
    hard: Vec<usize>,
    /// Soft (goal) equation indices.
    soft: Vec<usize>,
}

const NO_COL: usize = usize::MAX;

/// Work budget of branch recovery per component, in Newton iterations × unknowns²
/// (≈ 1000 iterations for 16 unknowns, a handful for hundreds of unknowns).
const RECOVERY_WORK_BUDGET: usize = 256_000;

/// Iteration budget for tunnelling from a restart that reached a near-solution.
const TUNNEL_ITERATION_BUDGET: usize = 120;

/// Maximum number of Newton iterations of a single branch-recovery restart.
const RESTART_ITERATIONS: usize = 25;

/// Initial trust radius of branch-recovery restarts, relative to a normal solve.
const RESTART_RADIUS_FACTOR: f64 = 0.1;

/// Work budget of the global multi-start fallback per component, in Newton iterations ×
/// unknowns² (≈ 2000 iterations for 16 unknowns; none beyond ≈ 70 unknowns).
const GLOBAL_WORK_BUDGET: usize = 512_000;

/// Number of starts of the global multi-start fallback.
const GLOBAL_STARTS: usize = 64;

/// Smallest and largest perturbation radius of the global fallback, relative to the length
/// scale of the component.
const GLOBAL_MIN_RADIUS: f64 = 0.005;
const GLOBAL_MAX_RADIUS: f64 = 1.0;

/// Relative rank threshold used when computing Newton steps (see `Solver::solve_hard`).
const STEP_RANK_TOLERANCE: f64 = 1e-12;

/// The equation system of a sketch, ready to be solved.
struct System<'a> {
    /// Per-equation branch override for absolute values (`0.0` = unsigned).
    branch: Vec<Cell<f64>>,
    eqs: &'a [Equation],
    /// Local column of each global parameter (or `NO_COL` if fixed / unused).
    col: Vec<usize>,
}

impl<'a> System<'a> {
    fn new(eqs: &'a [Equation], col: Vec<usize>) -> Self {
        System {
            branch: (0..eqs.len()).map(|_| Cell::new(0.0)).collect(),
            eqs,
            col,
        }
    }

    /// Global parameter indices `((px, py), (qx, qy))` of a point-point distance equation.
    fn distance_points(&self, i: usize) -> Option<((usize, usize), (usize, usize))> {
        let e = &self.eqs[i];
        let g = |s: u8| e.params[s as usize].0 as usize;
        e.kind
            .distance_points()
            .map(|(p, q)| ((g(p.0), g(p.1)), (g(q.0), g(q.1))))
    }

    /// Global parameter indices `(point, line start, line end)` of an unsigned point-line
    /// equation.
    #[allow(clippy::type_complexity)]
    fn point_and_line(&self, i: usize) -> Option<((usize, usize), (usize, usize), (usize, usize))> {
        let e = &self.eqs[i];
        let g = |s: u8| e.params[s as usize].0 as usize;
        e.kind
            .point_and_line()
            .map(|(p, a, b)| ((g(p.0), g(p.1)), (g(a.0), g(a.1)), (g(b.0), g(b.1))))
    }

    /// Signed argument of the absolute value in equation `i`, if it has one.
    fn abs_arg(&self, i: usize, x: &[f64]) -> Option<f64> {
        let e = &self.eqs[i];
        let v = self.local_vals(e, x);
        e.kind.abs_arg(&v[..e.params.len()])
    }

    fn local_vals(&self, e: &Equation, x: &[f64]) -> [f64; MAX_LOCAL] {
        let mut v = [0.0; MAX_LOCAL];
        for (s, p) in e.params.iter().enumerate() {
            v[s] = x[p.0 as usize];
        }
        v
    }

    fn residual(&self, i: usize, x: &[f64]) -> f64 {
        let e = &self.eqs[i];
        let v = self.local_vals(e, x);
        e.kind
            .eval::<f64>(&v[..e.params.len()], self.branch[i].get())
    }

    fn residuals(&self, eqs: &[usize], x: &[f64]) -> Vec<f64> {
        eqs.iter().map(|&i| self.residual(i, x)).collect()
    }

    /// Transposed Jacobian (n unknowns × m equations) of the given equations.
    fn jacobian_t(&self, eqs: &[usize], n: usize, x: &[f64]) -> Mat {
        let mut jt = Mat::zeros(n, eqs.len());
        for (k, &i) in eqs.iter().enumerate() {
            let e = &self.eqs[i];
            let mut d = [Dual::cst(0.0); MAX_LOCAL];
            for (s, p) in e.params.iter().enumerate() {
                let val = x[p.0 as usize];
                d[s] = if self.col[p.0 as usize] != NO_COL {
                    Dual::var(val, s)
                } else {
                    Dual::cst(val)
                };
            }
            let r = e
                .kind
                .eval::<Dual>(&d[..e.params.len()], self.branch[i].get());
            let colm = jt.col_mut(k);
            for (s, p) in e.params.iter().enumerate() {
                let c = self.col[p.0 as usize];
                if c != NO_COL && r.d[s].is_finite() {
                    colm[c] += r.d[s];
                }
            }
        }
        jt
    }
}

/// `J Jᵀ` (m × m) from `Jᵀ` (n × m).
fn gram(jt: &Mat) -> Mat {
    let m = jt.cols;
    let mut a = Mat::zeros(m, m);
    for i in 0..m {
        for j in 0..=i {
            let d = dot(jt.col(i), jt.col(j));
            a.data[j * m + i] = d;
            a.data[i * m + j] = d;
        }
    }
    a
}

/// Levenberg–Marquardt step `dx = -Jᵀ (J Jᵀ + λI)⁻¹ r` (the least-norm minimiser of
/// `‖J dx + r‖² + λ‖dx‖²`), with `λ` increased from (a fraction of) its previous value
/// until `‖dx‖ <= radius`. `λ` is kept between calls. Returns `None` if no admissible step is found.
fn lm_step_in_radius(
    jjt: &Mat,
    jt: &Mat,
    r: &[f64],
    radius: f64,
    lambda: &mut f64,
) -> Option<Vec<f64>> {
    let m = jjt.rows;
    let trace: f64 = (0..m).map(|i| jjt.data[i * m + i]).sum();
    let mean_diag = (trace / m.max(1) as f64).max(f64::MIN_POSITIVE);
    // Start from the previous damping (slightly relaxed) or a scale-aware guess.
    let mut lam = if *lambda > 0.0 {
        0.25 * *lambda
    } else {
        1e-6 * mean_diag
    };
    for _ in 0..16 {
        let mut grow = 4.0;
        if let Some(dx) = lm_solve(jjt, jt, r, lam) {
            let len = sq_norm(&dx).sqrt();
            if len.is_finite() && len <= radius {
                *lambda = lam;
                return Some(dx);
            }
            // For large damping ‖dx‖ ~ 1/λ: grow proportionally to the overshoot.
            if len.is_finite() {
                grow = (2.0 * len / radius).clamp(2.0, 1e6);
            }
        }
        lam *= grow;
    }
    None
}

/// `-Jᵀ (J Jᵀ + λI)⁻¹ r`, or `None` if the damped matrix is not positive definite.
fn lm_solve(jjt: &Mat, jt: &Mat, r: &[f64], lam: f64) -> Option<Vec<f64>> {
    let m = jjt.rows;
    let mut a = jjt.clone();
    for i in 0..m {
        a.data[i * m + i] += lam;
    }
    if !cholesky(&mut a) {
        return None;
    }
    let mut y = r.to_vec();
    cholesky_solve(&a, &mut y);
    let mut dx = vec![0.0; jt.rows];
    for (j, yj) in y.iter().enumerate() {
        for (d, g) in dx.iter_mut().zip(jt.col(j)) {
            *d -= g * yj;
        }
    }
    Some(dx)
}

/// Coefficients `α_i = φ_n^{-i}` (`i = 1..=n`) of the additive recurrence low-discrepancy
/// sequence `u_k = frac(k α)` in dimension `n`, where `φ_n` is the unique positive root of
/// `x^{n+1} = x + 1` (generalised golden ratio; Roberts' R_n sequence).
fn kronecker_coefficients(n: usize) -> Vec<f64> {
    let mut phi = 2.0f64;
    for _ in 0..64 {
        phi = (1.0 + phi).powf(1.0 / (n as f64 + 1.0));
    }
    let mut out = Vec::with_capacity(n);
    let mut a = 1.0;
    for _ in 0..n {
        a /= phi;
        out.push(a);
    }
    out
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn max_abs(v: &[f64]) -> f64 {
    v.iter().fold(0.0f64, |a, &x| a.max(x.abs()))
}

fn sq_norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x * x).sum()
}

/// A branch-recovery restart (see `Solver::recover_branch`).
#[derive(Debug, Clone)]
enum Restart {
    /// Force the given signs `(equation, ±1)` on unsigned equations.
    Signs(Vec<(usize, f64)>),
    /// Mirror global parameter `coord` about global parameter `about`.
    Mirror { about: usize, coord: usize },
    /// Reflect the point of unsigned point-line equation `.0` across its line, and force the
    /// sign `.1` for the first solve.
    Reflect(usize, f64),
}

/// Outcome of a component solve.
struct CompOutcome {
    iterations: usize,
}

struct Solver<'a> {
    sys: System<'a>,
    opts: SolverOptions,
    /// Multiplier of the initial trust radius (reduced for careful branch-recovery restarts).
    radius_factor: Cell<f64>,
}

impl Solver<'_> {
    fn apply(&self, comp: &Component, x: &mut [f64], dx: &[f64], alpha: f64) {
        for (c, &p) in comp.params.iter().enumerate() {
            x[p] += alpha * dx[c];
        }
    }

    fn scale(&self, comp: &Component, x: &[f64]) -> f64 {
        1.0 + comp.params.iter().fold(0.0f64, |a, &p| a.max(x[p].abs()))
    }

    /// Effective satisfaction tolerance for a component at scale `s`.
    fn tol(&self, s: f64) -> f64 {
        self.opts.tolerance.max(1e-14 * s)
    }

    /// Initial trust-region radius for a component at scale `s`.
    fn initial_radius(s: f64) -> f64 {
        1.0 + 0.1 * s
    }

    /// Hard-only Gauss–Newton with least-norm steps, globalised by a dogleg trust region.
    ///
    /// The Gauss–Newton step is only trusted within a radius `Δ` that is adapted from the
    /// ratio between the actual and the predicted decrease of `‖r‖²`. This matters for
    /// weakly determined parameters (e.g. an angle on a nearly degenerate lever arm), where
    /// the linearisation predicts huge steps that land on the wrong side of the geometry and
    /// can drift towards a spurious asymptotic minimum; a plain line search accepts such
    /// steps as soon as the other equations improve.
    fn solve_hard(&self, comp: &Component, x: &mut [f64]) -> CompOutcome {
        self.solve_hard_capped(comp, x, self.opts.max_iterations)
    }

    /// [`Solver::solve_hard`] with an explicit iteration cap.
    fn solve_hard_capped(&self, comp: &Component, x: &mut [f64], max_iter: usize) -> CompOutcome {
        let n = comp.params.len();
        let mut iterations = 0;
        if comp.hard.is_empty() {
            return CompOutcome { iterations };
        }
        let mut trial = x.to_vec();
        let mut radius = Self::initial_radius(self.scale(comp, x)) * self.radius_factor.get();
        let mut lambda = 0.0f64;
        let mut history: Vec<f64> = Vec::new();
        let mut r = self.sys.residuals(&comp.hard, x);
        'outer: for _ in 0..max_iter {
            let scale = self.scale(comp, x);
            let conv = (1e-3 * self.opts.tolerance).max(64.0 * f64::EPSILON * scale);
            let rmax = max_abs(&r);
            if rmax <= conv || !rmax.is_finite() {
                break;
            }
            // Stalled at a non-zero least-squares minimum: less than 1% decrease of ‖r‖²
            // over the last 10 accepted steps.
            if history.len() > 10 && history[history.len() - 1] > 0.99 * history[history.len() - 11]
            {
                break;
            }
            iterations += 1;
            let jt = self.sys.jacobian_t(&comp.hard, n, x);
            // Gradient of ½‖r‖² and Cauchy (steepest descent) step.
            let mut g = vec![0.0; n];
            for (j, rj) in r.iter().enumerate() {
                for (gi, a) in g.iter_mut().zip(jt.col(j)) {
                    *gi += a * rj;
                }
            }
            let gg = sq_norm(&g);
            let jg: f64 = (0..jt.cols).map(|j| dot(jt.col(j), &g).powi(2)).sum();
            if gg == 0.0 || jg == 0.0 || !gg.is_finite() {
                break; // Stationary point: nothing more can be gained.
            }
            let cauchy: Vec<f64> = g.iter().map(|gi| -gi * gg / jg).collect();
            // The step uses a much tighter rank threshold than the diagnostics: rows that are
            // only *nearly* dependent (ill-conditioned but consistent systems) must stay in
            // the Newton step, otherwise their residual can never be reduced. Exactly
            // dependent rows are handled by the least-squares step.
            let qr = OrderedQr::new(jt.clone(), STEP_RANK_TOLERANCE);
            let gn = qr.least_squares_step(&r);
            let gn_ok = gn.iter().all(|d| d.is_finite());
            let gn_len = sq_norm(&gn).sqrt();
            let c_len = sq_norm(&cauchy).sqrt();
            let phi0 = sq_norm(&r);
            let mut jjt: Option<Mat> = None;
            loop {
                // Gauss–Newton step if it fits in the trust region; otherwise a
                // Levenberg–Marquardt step of length <= radius, or a dogleg step as fallback.
                // Step kind: 0 = Gauss–Newton, 1 = Levenberg–Marquardt, 2 = dogleg.
                let (mut dx, kind): (Vec<f64>, u8) = if gn_ok && gn_len <= radius {
                    (gn.clone(), 0)
                } else if let Some(dx) = {
                    let jjt = jjt.get_or_insert_with(|| gram(&jt));
                    lm_step_in_radius(jjt, &jt, &r, radius, &mut lambda)
                } {
                    (dx, 1)
                } else if !gn_ok || c_len >= radius {
                    (cauchy.iter().map(|c| c * radius / c_len).collect(), 2)
                } else {
                    // Find tau in [0, 1] with |cauchy + tau (gn - cauchy)| = radius.
                    let d: Vec<f64> = gn.iter().zip(&cauchy).map(|(a, b)| a - b).collect();
                    let (a, b, c) = (
                        sq_norm(&d),
                        2.0 * dot(&cauchy, &d),
                        c_len * c_len - radius * radius,
                    );
                    let tau =
                        ((-b + (b * b - 4.0 * a * c).max(0.0).sqrt()) / (2.0 * a)).clamp(0.0, 1.0);
                    (cauchy.iter().zip(&d).map(|(c, d)| c + tau * d).collect(), 2)
                };
                // Predicted decrease of the linear model for the first-order step ("velocity").
                let pred = phi0
                    - (0..jt.cols)
                        .map(|j| (r[j] + dot(jt.col(j), &dx)).powi(2))
                        .sum::<f64>();
                if kind < 2 {
                    if let Some(acc) = self.geodesic_acceleration(
                        comp,
                        x,
                        &r,
                        &jt,
                        &dx,
                        kind,
                        &qr,
                        jjt.as_ref(),
                        lambda,
                    ) {
                        for (d, a) in dx.iter_mut().zip(&acc) {
                            *d += 0.5 * a;
                        }
                    }
                }
                let step = sq_norm(&dx).sqrt();
                trial.copy_from_slice(x);
                self.apply(comp, &mut trial, &dx, 1.0);
                let rt = self.sys.residuals(&comp.hard, &trial);
                let phi = sq_norm(&rt);
                let rho = if pred > 0.0 {
                    (phi0 - phi) / pred
                } else {
                    -1.0
                };
                if phi.is_finite() && rho > 1e-4 && phi < phi0 {
                    history.push(phi);
                    if rho > 0.75 {
                        // Good model: allow longer steps (damped LM steps may stop well
                        // inside the region, so expand from the step actually taken).
                        radius = radius.max(2.0 * step);
                    } else if rho < 0.25 {
                        radius = 0.25 * step;
                    }
                    x.copy_from_slice(&trial);
                    r = rt;
                    break;
                }
                radius = 0.25 * step.min(radius);
                if radius <= 1e-14 * scale {
                    break 'outer; // Truly stalled.
                }
            }
        }
        CompOutcome { iterations }
    }

    /// Geodesic acceleration (Transtrum & Sethna) for a first-order step `v`.
    ///
    /// Along curved valleys of `‖r‖²` (e.g. a line rotating about a point under angle and
    /// point-line constraints) first-order steps must stay tiny and the trust region creeps.
    /// The second-order correction `a` solves `J a ≈ -r_vv`, where the directional second
    /// derivative `r_vv` is estimated by one extra residual evaluation:
    /// `r_vv ≈ (2/h) ((r(x + h v) - r(x)) / h - J v)`. The step becomes `v + a/2`. The
    /// correction is only used when it is small (`2‖a‖ ≤ 0.75 ‖v‖`), and it is computed with
    /// the same linear solver as `v` (`kind` 0: Gauss–Newton/least squares, reusing the QR
    /// factorisation; 1: damped LM, only for systems of at most 64 equations).
    #[allow(clippy::too_many_arguments)]
    fn geodesic_acceleration(
        &self,
        comp: &Component,
        x: &[f64],
        r: &[f64],
        jt: &Mat,
        v: &[f64],
        kind: u8,
        qr: &OrderedQr,
        jjt: Option<&Mat>,
        lambda: f64,
    ) -> Option<Vec<f64>> {
        const H: f64 = 0.1;
        let mut xh = x.to_vec();
        self.apply(comp, &mut xh, v, H);
        let rh = self.sys.residuals(&comp.hard, &xh);
        let rvv: Vec<f64> = (0..jt.cols)
            .map(|j| 2.0 / H * ((rh[j] - r[j]) / H - dot(jt.col(j), v)))
            .collect();
        if !rvv.iter().all(|v| v.is_finite()) {
            return None;
        }
        let a = match (kind, jjt) {
            (0, _) => qr.least_squares_step(&rvv),
            // The damped solve costs a dense m × m factorisation: only for small systems.
            (_, Some(jjt)) if jjt.rows <= 64 => lm_solve(jjt, jt, &rvv, lambda)?,
            _ => return None,
        };
        let (al, vl) = (sq_norm(&a).sqrt(), sq_norm(v).sqrt());
        (al.is_finite() && 2.0 * al <= 0.75 * vl).then_some(a)
    }

    /// Returns `true` if every hard equation of the component is satisfied.
    fn satisfied(&self, comp: &Component, x: &[f64]) -> bool {
        let tol = self.tol(self.scale(comp, x));
        self.sys
            .residuals(&comp.hard, x)
            .iter()
            .all(|r| r.abs() <= tol)
    }

    /// Returns `true` if `x` is a near-solution: tiny but non-zero residual, relative to the
    /// length scale `len_scale` of the *initial* configuration (at a stall point some
    /// geometry may have drifted far away, which must not inflate the threshold).
    fn near_solution(&self, comp: &Component, x: &[f64], len_scale: f64) -> bool {
        max_abs(&self.sys.residuals(&comp.hard, x)) <= 1e-6 * len_scale
    }

    /// Runs a capped solve inside branch recovery, charging the iterations to `budget`.
    fn restart_solve(&self, comp: &Component, x: &mut [f64], budget: &mut usize) {
        let cap = (*budget)
            .min(RESTART_ITERATIONS)
            .min(self.opts.max_iterations);
        // Restarts are careful: a small initial trust region prefers the solution closest to
        // the start over a long descent that the linear model happens to predict well.
        self.radius_factor.set(RESTART_RADIUS_FACTOR);
        let used = self.solve_hard_capped(comp, x, cap).iterations;
        self.radius_factor.set(1.0);
        *budget = budget.saturating_sub(used);
    }

    /// "Tunnelling" out of a near-tangency local minimum.
    ///
    /// Close to a fold of the system, the residual of one equation can have a tiny non-zero
    /// minimum along the family of configurations that satisfies the others, while the true
    /// root lies further along that family (the Jacobian is nearly singular there and the
    /// trust region collapses because the full Newton step overshoots). When `x` is such a
    /// near-solution, restart from `x` moved along the Gauss–Newton direction (half, full and
    /// double step, both senses) and, if there are at most two free directions, along each
    /// null-space direction of the Jacobian (both senses, three magnitudes). Updates `x` and
    /// returns `true` on success.
    fn tunnel(&self, comp: &Component, x: &mut [f64], len_scale: f64, budget: &mut usize) -> bool {
        if !self.near_solution(comp, x, len_scale) {
            return false;
        }
        let n = comp.params.len();
        let jt = self.sys.jacobian_t(&comp.hard, n, x);
        let r = self.sys.residuals(&comp.hard, x);
        let mut moves: Vec<Vec<f64>> = Vec::new();
        let gn = OrderedQr::new(jt.clone(), STEP_RANK_TOLERANCE).least_squares_step(&r);
        let gn_len = sq_norm(&gn).sqrt();
        if gn_len.is_finite() && gn_len > 0.0 {
            let k = (len_scale / gn_len).min(1.0); // never jump further than the geometry
            for f in [0.5, 1.0, 2.0, -0.5, -1.0] {
                moves.push(gn.iter().map(|g| f * k * g).collect());
            }
        }
        let qr = OrderedQr::new(jt, self.opts.rank_tolerance);
        if n - qr.rank() <= 2 {
            for col in qr.rank()..n {
                let mut v = vec![0.0; n];
                v[col] = 1.0;
                qr.apply_q(&mut v);
                for alpha in [1e-3, 1e-2, 1e-1] {
                    for sign in [1.0, -1.0] {
                        moves.push(v.iter().map(|vi| sign * alpha * len_scale * vi).collect());
                    }
                }
            }
        }
        let mut trial = x.to_vec();
        for mv in moves {
            trial.copy_from_slice(x);
            for (&p, d) in comp.params.iter().zip(&mv) {
                trial[p] += d;
            }
            self.restart_solve(comp, &mut trial, budget);
            if self.satisfied(comp, &trial) {
                x.copy_from_slice(&trial);
                return true;
            }
            if *budget == 0 {
                return false;
            }
        }
        false
    }

    /// Branch recovery for stalled components.
    ///
    /// Several equations have mirror branches: unsigned ones (`|d| = c`: point-line
    /// distance, tangencies) and point-point distances whose other coordinate is pinned by
    /// further constraints (`|p - q| = c` with a fixed horizontal offset behaves like
    /// `|dy| = c'`). When the initial configuration lies on the wrong branch (e.g. a point
    /// perturbed across a line by more than the requested distance), Newton-type methods
    /// converge to the mirror branch, where the rest of the system may be inconsistent: a
    /// spurious local minimum of `‖r‖²` from which no continuous path leads to a solution.
    ///
    /// If the stall point is a near-solution, [`Solver::tunnel`] is tried first. Then, for
    /// the equations left unsatisfied at the stall point and their neighbours, the solve is
    /// restarted from the initial values on the other branch: the point of an unsigned
    /// point-line equation is reflected across its line; a careful restart (small trust
    /// region) is tried without branch change; unsigned equations get their
    /// sign forced to the opposite of the stall point's (and, when it differs, to the
    /// opposite of the start's: the stall point can be on the right branch of that equation
    /// after another equation dragged the geometry into a degenerate valley), then are
    /// re-solved unsigned, for
    /// every subset of the candidates when there are few of them; distance equations get their moving end point mirrored
    /// about the other end along x, then along y. A restart that ends at a near-solution or
    /// clearly improves on the stall point is allowed to finish, then to tunnel. Restarts stop after an iteration budget that
    /// shrinks with the component size. The first configuration that satisfies every
    /// equation is kept. This only runs on failure.
    fn recover_branch(&self, comp: &Component, initial: &[f64], x: &mut [f64]) {
        const MAX_TRIES: usize = 20;
        if self.opts.max_iterations == 0 || self.satisfied(comp, x) {
            return;
        }
        let n = comp.params.len();
        // Iterations get more expensive with the component size (dense steps): scale the
        // budget so recovery stays cheap for large components.
        let mut budget = (RECOVERY_WORK_BUDGET / (n * n).max(1)).clamp(8, 1000);
        let initial_scale = 1.0 + initial.iter().fold(0.0f64, |a, &v| a.max(v.abs()));
        let len_scale = Self::initial_radius(initial_scale);
        if self.tunnel(comp, x, len_scale, &mut budget) {
            return;
        }
        let stall_rmax = max_abs(&self.sys.residuals(&comp.hard, x));
        let tol = self.tol(self.scale(comp, x));
        // Candidates: unsatisfied equations first, then equations sharing a parameter with
        // them (a wrong-branch equation is typically *satisfied* at the stall point while a
        // signed neighbour, e.g. an angle, is not).
        let unsat: Vec<usize> = comp
            .hard
            .iter()
            .copied()
            .filter(|&i| self.sys.residual(i, x).abs() > tol)
            .collect();
        let touched: BTreeSet<u32> = unsat
            .iter()
            .flat_map(|&i| self.sys.eqs[i].params.iter().map(|p| p.0))
            .collect();
        let neighbours = comp.hard.iter().copied().filter(|i| {
            !unsat.contains(i)
                && self.sys.eqs[*i]
                    .params
                    .iter()
                    .any(|p| touched.contains(&p.0))
        });
        let mut start = x.to_vec();
        for (&p, &v) in comp.params.iter().zip(initial) {
            start[p] = v;
        }
        let sign_of = |a: f64| if a >= 0.0 { 1.0 } else { -1.0 };
        let mut flips: Vec<(usize, f64)> = Vec::new();
        let mut reflects: Vec<Restart> = Vec::new();
        let mut mirrors: Vec<Restart> = Vec::new();
        for i in unsat.iter().copied().chain(neighbours) {
            if let (Some(arg), Some(arg0)) = (self.sys.abs_arg(i, x), self.sys.abs_arg(i, &start)) {
                // The branch opposite to the stall point is the usual suspect. But the stall
                // point may sit on the right branch of this equation while another (signed)
                // equation drove the geometry into a degenerate valley: then the branch
                // opposite to the *start* is the one to force (both are tried).
                let (s_stall, s_init) = (sign_of(arg), sign_of(arg0));
                flips.push((i, -s_stall));
                if s_init != s_stall {
                    flips.push((i, -s_init));
                }
                if let Some((p, _, _)) = self.sys.point_and_line(i) {
                    if self.sys.col[p.0] != NO_COL && self.sys.col[p.1] != NO_COL {
                        // The reflected start lies on the side opposite to the start: force
                        // that side during the first solve.
                        reflects.push(Restart::Reflect(i, -s_init));
                    }
                }
            }
            if let Some((p, q)) = self.sys.distance_points(i) {
                // Mirror the end point that is free (prefer `q`).
                let (fixed, moving) = if self.sys.col[q.0] != NO_COL {
                    (p, q)
                } else {
                    (q, p)
                };
                if self.sys.col[moving.0] != NO_COL && self.sys.col[moving.1] != NO_COL {
                    mirrors.push(Restart::Mirror {
                        about: fixed.0,
                        coord: moving.0,
                    });
                    mirrors.push(Restart::Mirror {
                        about: fixed.1,
                        coord: moving.1,
                    });
                }
            }
        }
        // Coupled unsigned equations (e.g. point-line distances among nearly collinear
        // points whose orientation flipped) may have to change branch together: with few
        // candidates try every non-empty subset (smallest first), otherwise each one alone
        // and all together.
        // First geometric reflections across lines (the most direct branch switch), then a
        // careful restart without any branch change (small trust region).
        let mut restarts: Vec<Restart> = reflects;
        restarts.push(Restart::Signs(Vec::new()));
        let k = flips.len();
        if k <= 4 {
            let mut masks: Vec<u32> = (1..(1u32 << k)).collect();
            masks.sort_by_key(|m| m.count_ones());
            for m in masks {
                let set: Vec<(usize, f64)> = (0..k)
                    .filter(|b| m & (1 << b) != 0)
                    .map(|b| flips[b])
                    .collect();
                // Skip sets forcing both signs on the same equation.
                if set
                    .iter()
                    .enumerate()
                    .any(|(a, f)| set[..a].iter().any(|g| g.0 == f.0))
                {
                    continue;
                }
                restarts.push(Restart::Signs(set));
            }
        } else {
            restarts.extend(flips.iter().map(|&f| Restart::Signs(vec![f])));
            let mut all: Vec<(usize, f64)> = Vec::new();
            for &f in &flips {
                if !all.iter().any(|g| g.0 == f.0) {
                    all.push(f);
                }
            }
            restarts.push(Restart::Signs(all));
        }
        restarts.extend(mirrors);
        restarts.truncate(MAX_TRIES);
        let mut trial = x.to_vec();
        for restart in restarts {
            for (&p, &v) in comp.params.iter().zip(initial) {
                trial[p] = v;
            }
            let forced: Vec<(usize, f64)> = match restart {
                Restart::Signs(set) => set,
                Restart::Reflect(i, sign) => {
                    if let Some((p, a, b)) = self.sys.point_and_line(i) {
                        let (dx, dy) = (trial[b.0] - trial[a.0], trial[b.1] - trial[a.1]);
                        let len2 = dx * dx + dy * dy;
                        if len2 > 0.0 {
                            let (vx, vy) = (trial[p.0] - trial[a.0], trial[p.1] - trial[a.1]);
                            // Component of (p - a) along the normal, removed twice.
                            let c = (dx * vy - dy * vx) / len2;
                            trial[p.0] += 2.0 * c * dy;
                            trial[p.1] -= 2.0 * c * dx;
                        }
                    }
                    vec![(i, sign)]
                }
                Restart::Mirror { about, coord } => {
                    trial[coord] = 2.0 * trial[about] - trial[coord];
                    Vec::new()
                }
            };
            if !forced.is_empty() {
                for &(i, sign) in &forced {
                    self.sys.branch[i].set(sign);
                }
                self.restart_solve(comp, &mut trial, &mut budget);
                for &(i, _) in &forced {
                    self.sys.branch[i].set(0.0);
                }
            }
            self.restart_solve(comp, &mut trial, &mut budget);
            // A restart that reached a near-solution, or cut the stall residual by 100x, is on
            // the right branch: let it finish (slow final convergence is common close to a
            // kink or along a nearly singular valley), then tunnel if it still stalls.
            let promising = max_abs(&self.sys.residuals(&comp.hard, &trial)) <= 1e-2 * stall_rmax;
            if !self.satisfied(comp, &trial)
                && (promising || self.near_solution(comp, &trial, len_scale))
            {
                self.solve_hard(comp, &mut trial);
                let mut extra = TUNNEL_ITERATION_BUDGET.min(budget.max(8));
                self.tunnel(comp, &mut trial, len_scale, &mut extra);
            }
            if self.satisfied(comp, &trial) {
                x.copy_from_slice(&trial);
                return;
            }
            if budget == 0 {
                return;
            }
        }
    }

    /// Global fallback: deterministic multi-start around the initial configuration.
    ///
    /// Runs only when the local solve and branch recovery both failed. A satisfiable
    /// configuration typically exists close to the start (the user moved the geometry a bit,
    /// or dimensions were edited), but the start lies outside its basin of attraction: on
    /// the far side of a fold of the system (two solution branches merging, e.g. a point
    /// at nearly the foot of a perpendicular), or of a kink of an unsigned equation, so every
    /// descent from it ends on a spurious local minimum of `‖r‖²`.
    ///
    /// The search restarts the careful local solve from `initial + ρ_k u_k`, where `u_k`
    /// is the `k`-th point of the additive recurrence (Kronecker) low-discrepancy sequence
    /// of the component's dimension, mapped to `[-1, 1]ⁿ`, and the radius `ρ_k` grows
    /// geometrically from `GLOBAL_MIN_RADIUS` to `GLOBAL_MAX_RADIUS` times the length
    /// scale. The quasi-random directions cover every orthant (hence every combination of
    /// branch choices) evenly; growing radii make the first solution found close to the
    /// start. Each restart that gets close is finished and may tunnel, as in branch
    /// recovery. Deterministic (same input, same output); bounded by a work budget, so large
    /// components (whose iterations are expensive) get few or no restarts.
    fn global_search(&self, comp: &Component, initial: &[f64], x: &mut [f64]) {
        let n = comp.params.len();
        if self.opts.max_iterations == 0 || n == 0 || self.satisfied(comp, x) {
            return;
        }
        let mut budget = GLOBAL_WORK_BUDGET / (n * n).max(1);
        if budget < 4 * RESTART_ITERATIONS {
            return;
        }
        let initial_scale = 1.0 + initial.iter().fold(0.0f64, |a, &v| a.max(v.abs()));
        let len_scale = Self::initial_radius(initial_scale);
        let stall_rmax = max_abs(&self.sys.residuals(&comp.hard, x));
        let alpha = kronecker_coefficients(n);
        let growth = (GLOBAL_MAX_RADIUS / GLOBAL_MIN_RADIUS).powf(1.0 / GLOBAL_STARTS as f64);
        let mut trial = x.to_vec();
        for k in 1..=GLOBAL_STARTS {
            let rho = len_scale * GLOBAL_MIN_RADIUS * growth.powi(k as i32);
            for ((&p, &v), a) in comp.params.iter().zip(initial).zip(&alpha) {
                let u = (0.5 + k as f64 * a).fract();
                trial[p] = v + rho * (2.0 * u - 1.0);
            }
            self.restart_solve(comp, &mut trial, &mut budget);
            let promising = max_abs(&self.sys.residuals(&comp.hard, &trial)) <= 1e-2 * stall_rmax;
            if !self.satisfied(comp, &trial)
                && (promising || self.near_solution(comp, &trial, len_scale))
            {
                let used = self.solve_hard(comp, &mut trial).iterations;
                budget = budget.saturating_sub(used);
                let mut extra = TUNNEL_ITERATION_BUDGET.min(budget.max(8));
                self.tunnel(comp, &mut trial, len_scale, &mut extra);
            }
            if self.satisfied(comp, &trial) {
                x.copy_from_slice(&trial);
                return;
            }
            if budget == 0 {
                return;
            }
        }
    }

    /// Conflict isolation for a component that really stalled.
    ///
    /// The least-squares compromise spreads an inconsistency over every equation of the
    /// dependency cycle. For a clear report, re-solve only the linearly independent
    /// equations (as selected by the ordered QR at the stall point, i.e. keeping the
    /// earliest constraints). If that subset is satisfiable, the remaining dependent
    /// equations are exactly the conflicting ones, and the rest of the geometry is valid.
    fn isolate_conflicts(&self, comp: &Component, x: &mut [f64]) {
        if self.opts.max_iterations == 0 || self.satisfied(comp, x) {
            return;
        }
        let jt = self.sys.jacobian_t(&comp.hard, comp.params.len(), x);
        let qr = OrderedQr::new(jt, self.opts.rank_tolerance);
        if qr.dependent.is_empty() {
            return;
        }
        let sub = Component {
            params: comp.params.clone(),
            hard: qr.selected.iter().map(|&l| comp.hard[l]).collect(),
            soft: Vec::new(),
        };
        let mut trial = x.to_vec();
        self.solve_hard(&sub, &mut trial);
        if self.satisfied(&sub, &trial) {
            x.copy_from_slice(&trial);
        }
    }

    /// Prioritised least-squares iterations: hard equations exactly (linearised), soft
    /// goals in the least-squares sense within the null space of the hard ones.
    fn solve_soft(&self, comp: &Component, x: &mut [f64]) -> usize {
        let n = comp.params.len();
        let s = comp.soft.len();
        let mut trial = x.to_vec();
        let mut iterations = 0;
        self.solve_hard(comp, x);
        for _ in 0..self.opts.max_iterations {
            iterations += 1;
            let scale = self.scale(comp, x);
            let rh = self.sys.residuals(&comp.hard, x);
            let g = self.sys.residuals(&comp.soft, x);
            let jt = self.sys.jacobian_t(&comp.hard, n, x);
            let qr = OrderedQr::new(jt, self.opts.rank_tolerance);
            let k = qr.rank();
            let (mut dx, z) = qr.min_norm_step(&rh);
            // B = Qᵀ J_softᵀ, split into B1 (rows < k) and B2 (rows >= k).
            let gt = self.sys.jacobian_t(&comp.soft, n, x);
            let mut b = Vec::with_capacity(s);
            for j in 0..s {
                let mut col = gt.col(j).to_vec();
                qr.apply_qt(&mut col);
                b.push(col);
            }
            let mut rhs = vec![0.0; s];
            for j in 0..s {
                let b1z: f64 = b[j][..k].iter().zip(&z).map(|(a, c)| a * c).sum();
                rhs[j] = -(g[j] + b1z);
            }
            let mut m = vec![0.0; s * s];
            for i in 0..s {
                for j in 0..s {
                    m[i * s + j] = b[i][k..].iter().zip(&b[j][k..]).map(|(a, c)| a * c).sum();
                }
            }
            let y = sym_pinv_solve(&m, s, &rhs, 1e-10);
            let mut w = vec![0.0; n];
            for (j, yj) in y.iter().enumerate() {
                for (wi, bi) in w[k..].iter_mut().zip(&b[j][k..]) {
                    *wi += bi * yj;
                }
            }
            qr.apply_q(&mut w);
            for (d, wi) in dx.iter_mut().zip(&w) {
                *d += wi;
            }
            if !dx.iter().all(|d| d.is_finite()) {
                break;
            }
            // Take the (scaled) prioritised step, then project back onto the constraint
            // manifold with a least-norm hard solve; accept if the goal distance decreases.
            let g0 = sq_norm(&g);
            let mut alpha = 1.0;
            // Best projected trial so far: (goal value, parameters).
            let mut best: Option<(f64, Vec<f64>)> = None;
            for _ in 0..12 {
                trial.copy_from_slice(x);
                self.apply(comp, &mut trial, &dx, alpha);
                self.solve_hard(comp, &mut trial);
                let h = max_abs(&self.sys.residuals(&comp.hard, &trial));
                let gt = sq_norm(&self.sys.residuals(&comp.soft, &trial));
                let ok = h.is_finite() && h <= self.tol(scale) && gt < g0 * (1.0 - 1e-12);
                match &best {
                    // The constraint curvature can make long steps overshoot: keep halving
                    // while the goal keeps improving, stop once it gets worse again.
                    Some((bg, _)) if !ok || gt >= *bg => break,
                    _ if ok => best = Some((gt, trial.clone())),
                    _ => {}
                }
                alpha *= 0.5;
            }
            let Some((_, best)) = best else { break };
            trial.copy_from_slice(&best);
            let step: f64 = comp
                .params
                .iter()
                .map(|&p| (trial[p] - x[p]).powi(2))
                .sum::<f64>()
                .sqrt();
            x.copy_from_slice(&trial);
            if step <= 1e-12 * scale {
                break;
            }
        }
        iterations
    }
}

/// Per-component diagnostic data.
struct CompDiag {
    /// Null-space coordinates of each local unknown (`(Qᵀ e_j)[rank..]`).
    null_rows: Vec<Vec<f64>>,
}

impl Sketch {
    /// Global indices of the parameters owned by live entities.
    fn live_params(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for (_, e) in self.entities() {
            match e.kind {
                EntityKind::Point { x, y } => out.extend([x.0 as usize, y.0 as usize]),
                EntityKind::Circle { radius, .. } => out.push(radius.0 as usize),
                _ => {}
            }
        }
        out.retain(|&p| p < self.params.len());
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Solves the sketch with default options, updating parameter values in place.
    pub fn solve(&mut self) -> SolveReport {
        self.solve_with(&SolverOptions::default())
    }

    /// Solves the sketch with the given options, updating parameter values in place.
    pub fn solve_with(&mut self, opts: &SolverOptions) -> SolveReport {
        let eqs = self.equations();
        let report = self.run(&eqs, 0, opts, false);
        self.refresh_driven();
        report
    }

    /// Computes diagnostics at the current parameter values without moving anything.
    pub fn analyze(&self) -> SolveReport {
        let mut copy = self.clone();
        let opts = SolverOptions {
            max_iterations: 0,
            ..SolverOptions::default()
        };
        let eqs = copy.equations();
        copy.run(&eqs, 0, &opts, false)
    }

    /// [`Sketch::analyze`] without the per-entity freedom pass (cheaper; used to rank
    /// constraint suggestions).
    pub(crate) fn analyze_dof(&self) -> SolveReport {
        let mut copy = self.clone();
        let opts = SolverOptions {
            max_iterations: 0,
            compute_freedom: false,
            ..SolverOptions::default()
        };
        let eqs = copy.equations();
        copy.run(&eqs, 0, &opts, false)
    }

    /// Moves `point` as close as possible to `target` while keeping every constraint
    /// satisfied (the target is a soft, least-squares goal), then solves.
    ///
    /// Other geometry moves as little as possible.
    pub fn solve_with_drag(
        &mut self,
        point: PointId,
        target: Point2,
    ) -> Result<SolveReport, SketchError> {
        self.solve_with_drag_opts(point, target, &SolverOptions::default())
    }

    /// [`Sketch::solve_with_drag`] with explicit options.
    pub fn solve_with_drag_opts(
        &mut self,
        point: PointId,
        target: Point2,
        opts: &SolverOptions,
    ) -> Result<SolveReport, SketchError> {
        let (px, py) = self.point_params(point)?;
        self.solve_with_targets_opts(&[(px, target.x), (py, target.y)], opts)
    }

    /// Like [`Sketch::solve_with_drag`], with several parameters pulled towards target
    /// values at once (soft goals): dragging a whole line (its four coordinates) or the
    /// rim of a circle (its radius, the centre held in place).
    pub fn solve_with_targets(
        &mut self,
        targets: &[(ParamId, f64)],
    ) -> Result<SolveReport, SketchError> {
        self.solve_with_targets_opts(targets, &SolverOptions::default())
    }

    /// [`Sketch::solve_with_targets`] with explicit options.
    pub fn solve_with_targets_opts(
        &mut self,
        targets: &[(ParamId, f64)],
        opts: &SolverOptions,
    ) -> Result<SolveReport, SketchError> {
        for (p, t) in targets {
            self.param(*p)?;
            if !t.is_finite() {
                return Err(SketchError::NonFinite);
            }
        }
        let mut eqs = self.equations();
        for (p, t) in targets {
            let mut sb = crate::equation::SlotBuilder::default();
            let a = sb.slot(*p);
            eqs.push(Equation {
                source: EqSource::Drag,
                params: sb.params,
                kind: crate::equation::EqKind::Value { a, k: 1.0, c: *t },
            });
        }
        let soft_opts = SolverOptions {
            rollback_on_failure: false,
            ..*opts
        };
        // Phase 1: prioritised drag iterations; phase 2: plain solve with diagnostics.
        let before = self.params.clone();
        let n = targets.len();
        self.run(&eqs, n, &soft_opts, true);
        let report = self.run(&eqs[..eqs.len() - n], 0, opts, false);
        if !report.converged && opts.rollback_on_failure {
            self.params = before;
        }
        self.refresh_driven();
        Ok(report)
    }

    /// Maximum absolute residual of each live constraint at the current values.
    pub fn constraint_residuals(&self) -> Vec<(ConstraintId, f64)> {
        let eqs = self.equations();
        let sys = System::new(&eqs, vec![NO_COL; self.params.len()]);
        let mut out: Vec<(ConstraintId, f64)> = Vec::new();
        for (i, e) in eqs.iter().enumerate() {
            if let EqSource::Constraint(c) = e.source {
                let r = sys.residual(i, &self.params).abs();
                match out.last_mut() {
                    Some((last, v)) if *last == c => *v = v.max(r),
                    _ => out.push((c, r)),
                }
            }
        }
        out
    }

    /// Core driver. `soft_count` trailing equations of `eqs` are soft goals; when
    /// `soft_only` is set, only the prioritised iterations are run (no diagnostics).
    fn run(
        &mut self,
        eqs: &[Equation],
        soft_count: usize,
        opts: &SolverOptions,
        soft_only: bool,
    ) -> SolveReport {
        let np = self.params.len();
        let hard_n = eqs.len() - soft_count;
        let free = |p: usize| p < np && !self.fixed.get(p).copied().unwrap_or(false);

        // Components by union-find over free parameters.
        let mut dsu = Dsu((0..np).collect());
        let mut used = vec![false; np];
        for e in &eqs[..hard_n] {
            let mut first = None;
            for p in &e.params {
                let p = p.0 as usize;
                if free(p) {
                    used[p] = true;
                    match first {
                        None => first = Some(p),
                        Some(f) => dsu.union(f, p),
                    }
                }
            }
        }
        let mut comp_of_root = vec![NO_COL; np];
        let mut comps: Vec<Component> = Vec::new();
        let mut col = vec![NO_COL; np];
        let mut comp_of_param = vec![NO_COL; np];
        // Soft equations may introduce otherwise unused (isolated) free parameters.
        for e in &eqs[hard_n..] {
            for p in &e.params {
                if free(p.0 as usize) {
                    used[p.0 as usize] = true;
                }
            }
        }
        // Number unknowns in order of first appearance in the equations: this keeps the
        // Jacobian close to banded for sketches built incrementally (see `OrderedQr`).
        let order = eqs
            .iter()
            .flat_map(|e| e.params.iter().map(|p| p.0 as usize))
            .chain(0..np)
            .collect::<Vec<_>>();
        for p in order {
            if p < np && used[p] && col[p] == NO_COL {
                let r = dsu.find(p);
                if comp_of_root[r] == NO_COL {
                    comp_of_root[r] = comps.len();
                    comps.push(Component::default());
                }
                let c = comp_of_root[r];
                col[p] = comps[c].params.len();
                comp_of_param[p] = c;
                comps[c].params.push(p);
            }
        }
        let mut constant_eqs = Vec::new();
        for (i, e) in eqs.iter().enumerate() {
            let c = e
                .params
                .iter()
                .map(|p| p.0 as usize)
                .find(|&p| free(p))
                .map(|p| comp_of_param[p]);
            match (c, i < hard_n) {
                (Some(c), true) => comps[c].hard.push(i),
                (Some(c), false) => comps[c].soft.push(i),
                (None, true) => constant_eqs.push(i),
                (None, false) => {}
            }
        }

        let solver = Solver {
            sys: System::new(eqs, col),
            opts: *opts,
            radius_factor: Cell::new(1.0),
        };
        let mut x = self.params.clone();
        let mut iterations = 0;

        if soft_only {
            for comp in comps.iter().filter(|c| !c.soft.is_empty()) {
                iterations = iterations.max(solver.solve_soft(comp, &mut x));
            }
            self.params = x;
            return empty_report(iterations);
        }

        let mut dependencies = Vec::new();
        let mut unsatisfied = BTreeSet::new();
        let mut max_residual = 0.0f64;
        let mut dof = 0usize;
        let mut diags: Vec<CompDiag> = Vec::with_capacity(comps.len());
        let source_id = |i: usize| match eqs[i].source {
            EqSource::Constraint(c) => Some(c),
            _ => None,
        };

        for comp in &comps {
            let initial: Vec<f64> = comp.params.iter().map(|&p| x[p]).collect();
            let out = solver.solve_hard(comp, &mut x);
            iterations = iterations.max(out.iterations);
            solver.recover_branch(comp, &initial, &mut x);
            solver.global_search(comp, &initial, &mut x);
            solver.isolate_conflicts(comp, &mut x);
            let n = comp.params.len();
            let scale = solver.scale(comp, &x);
            let tol = solver.tol(scale);
            let r = solver.sys.residuals(&comp.hard, &x);
            let mut failed = false;
            for (k, &ri) in r.iter().enumerate() {
                max_residual = max_residual.max(ri.abs());
                if ri.abs() > tol || ri.is_nan() {
                    failed = true;
                    if let Some(c) = source_id(comp.hard[k]) {
                        unsatisfied.insert(c);
                    }
                }
            }
            // Diagnostics on the final Jacobian.
            let jt = solver.sys.jacobian_t(&comp.hard, n, &x);
            let qr = OrderedQr::new(jt, opts.rank_tolerance);
            let rank = qr.rank();
            dof += n - rank;
            for &(j, k) in &qr.dependent {
                let Some(c) = source_id(comp.hard[j]) else {
                    continue;
                };
                let coeffs = qr.dependency(j, k);
                let norm_j = qr.col_norm[j].max(f64::MIN_POSITIVE);
                let mut on = BTreeSet::new();
                for (l, y) in coeffs.iter().enumerate() {
                    let s = qr.selected[l];
                    if (y * qr.col_norm[s]).abs() > 1e-6 * norm_j {
                        if let Some(d) = source_id(comp.hard[s]) {
                            if d != c {
                                on.insert(d);
                            }
                        }
                    }
                }
                let consistent = r[j].abs() <= tol;
                push_dependency(&mut dependencies, c, on, consistent);
            }
            if failed && opts.rollback_on_failure {
                for (&p, v) in comp.params.iter().zip(initial) {
                    x[p] = v;
                }
            }
            let mut null_rows = Vec::new();
            if opts.compute_freedom {
                null_rows.reserve(n);
                let mut e = vec![0.0; n];
                for j in 0..n {
                    e.iter_mut().for_each(|v| *v = 0.0);
                    e[j] = 1.0;
                    qr.apply_qt(&mut e);
                    null_rows.push(e[rank..].to_vec());
                }
            }
            debug_assert_eq!(qr.n(), n);
            diags.push(CompDiag { null_rows });
        }

        // Equations without any free parameter.
        let tol0 = opts.tolerance.max(1e-14 * (1.0 + max_abs(&x)));
        for &i in &constant_eqs {
            let r = solver.sys.residual(i, &x);
            max_residual = max_residual.max(r.abs());
            if let Some(c) = source_id(i) {
                let consistent = r.abs() <= tol0;
                if !consistent {
                    unsatisfied.insert(c);
                }
                push_dependency(&mut dependencies, c, BTreeSet::new(), consistent);
            }
        }

        // Free parameters of live entities not involved in any equation.
        let live = self.live_params();
        let isolated: Vec<usize> = live
            .iter()
            .copied()
            .filter(|&p| free(p) && solver.sys.col[p] == NO_COL)
            .collect();
        dof += isolated.len();

        // Entity freedom.
        let mut entity_freedom = Vec::new();
        if opts.compute_freedom {
            for (id, _) in self.entities() {
                let params: Vec<usize> = match self.entity_params(id) {
                    Ok(ps) => ps
                        .iter()
                        .map(|p: &ParamId| p.0 as usize)
                        .filter(|&p| p < np)
                        .collect(),
                    Err(_) => continue,
                };
                let mut ps = params;
                ps.sort_unstable();
                ps.dedup();
                ps.retain(|&p| free(p));
                let free_dof = entity_rank(&ps, &solver.sys.col, &comp_of_param, &comps, &diags);
                entity_freedom.push(EntityFreedom {
                    entity: id,
                    free_dof,
                });
            }
        }

        self.params = x;

        let redundant: Vec<ConstraintId> = dependencies
            .iter()
            .filter(|d| d.consistent)
            .map(|d| d.constraint)
            .collect();
        let mut conflicting: BTreeSet<ConstraintId> = unsatisfied.clone();
        for d in dependencies.iter().filter(|d| !d.consistent) {
            conflicting.insert(d.constraint);
            conflicting.extend(d.depends_on.iter().copied());
        }
        let redundant: Vec<ConstraintId> = redundant
            .into_iter()
            .filter(|c| !conflicting.contains(c))
            .collect();
        let status = if !redundant.is_empty() || !conflicting.is_empty() {
            SketchStatus::OverConstrained {
                redundant,
                conflicting: conflicting.into_iter().collect(),
            }
        } else if dof > 0 {
            SketchStatus::UnderConstrained { dof }
        } else {
            SketchStatus::FullyConstrained
        };
        SolveReport {
            status,
            converged: unsatisfied.is_empty() && max_residual.is_finite(),
            dof,
            iterations,
            max_residual,
            components: comps.len(),
            dependencies,
            unsatisfied: unsatisfied.into_iter().collect(),
            entity_freedom,
        }
    }
}

fn push_dependency(
    deps: &mut Vec<Dependency>,
    constraint: ConstraintId,
    on: BTreeSet<ConstraintId>,
    consistent: bool,
) {
    // Several equations of one constraint may be dependent: merge them.
    if let Some(d) = deps.iter_mut().find(|d| d.constraint == constraint) {
        d.consistent &= consistent;
        let mut all: BTreeSet<ConstraintId> = d.depends_on.iter().copied().collect();
        all.extend(on);
        d.depends_on = all.into_iter().collect();
    } else {
        deps.push(Dependency {
            constraint,
            depends_on: on.into_iter().collect(),
            consistent,
        });
    }
}

/// Number of independent free directions spanned by a set of free parameters.
fn entity_rank(
    params: &[usize],
    col: &[usize],
    comp_of_param: &[usize],
    comps: &[Component],
    diags: &[CompDiag],
) -> usize {
    let n = params.len();
    if n == 0 {
        return 0;
    }
    let mut g = vec![0.0; n * n];
    for a in 0..n {
        for b in 0..n {
            let (pa, pb) = (params[a], params[b]);
            g[a * n + b] = match (col[pa], col[pb]) {
                (NO_COL, NO_COL) => f64::from(u8::from(pa == pb)),
                (NO_COL, _) | (_, NO_COL) => 0.0,
                (ca, cb) => {
                    let (ka, kb) = (comp_of_param[pa], comp_of_param[pb]);
                    if ka != kb || comps.get(ka).is_none() {
                        0.0
                    } else {
                        let d = &diags[ka];
                        match (d.null_rows.get(ca), d.null_rows.get(cb)) {
                            (Some(u), Some(v)) => u.iter().zip(v).map(|(x, y)| x * y).sum(),
                            _ => 0.0,
                        }
                    }
                }
            };
        }
    }
    let (w, _) = sym_eigen(&g, n);
    w.iter().filter(|&&l| l > 1e-8).count()
}

fn empty_report(iterations: usize) -> SolveReport {
    SolveReport {
        status: SketchStatus::FullyConstrained,
        converged: true,
        dof: 0,
        iterations,
        max_residual: 0.0,
        components: 0,
        dependencies: Vec::new(),
        unsatisfied: Vec::new(),
        entity_freedom: Vec::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Checks the exact (dual-number) Jacobian of every equation kind against central
    /// finite differences on random configurations.
    #[test]
    fn analytic_jacobian_matches_finite_differences() {
        use crate::constraint::Constraint as C;
        use crate::ids::CircularId;
        let mut s = Sketch::new();
        let mut seed = 0x1234_5678_u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 10_000) as f64 / 1000.0 - 5.0
        };
        let mut pts = Vec::new();
        for _ in 0..12 {
            pts.push(s.add_point(Point2::new(rnd(), rnd())));
        }
        let l1 = s.add_line(pts[0], pts[1]).unwrap();
        let l2 = s.add_line(pts[2], pts[3]).unwrap();
        let c1 = s.add_circle(pts[4], 2.5).unwrap();
        let a1 = s.add_arc(pts[5], pts[6], pts[7]).unwrap();
        let c2 = s.add_circle(pts[8], 1.5).unwrap();
        let a2 = s.add_arc(pts[9], pts[10], pts[11]).unwrap();
        let (cc1, ca1, cc2, ca2): (CircularId, CircularId, CircularId, CircularId) =
            (c1.into(), a1.into(), c2.into(), a2.into());
        let cs = vec![
            C::Coincident {
                a: pts[0],
                b: pts[2],
            },
            C::PointOnLine {
                point: pts[4],
                line: l1,
            },
            C::PointOnCircle {
                point: pts[0],
                circle: ca1,
            },
            C::PointOnCircle {
                point: pts[1],
                circle: cc1,
            },
            C::Horizontal { line: l1 },
            C::Vertical { line: l2 },
            C::Parallel { a: l1, b: l2 },
            C::Perpendicular { a: l1, b: l2 },
            C::TangentLineCircle {
                line: l2,
                circle: cc1,
            },
            C::TangentLineCircle {
                line: l1,
                circle: ca2,
            },
            C::TangentCircles {
                a: cc1,
                b: ca1,
                internal: false,
            },
            C::TangentCircles {
                a: ca2,
                b: cc2,
                internal: true,
            },
            C::EqualLength { a: l1, b: l2 },
            C::EqualRadius { a: ca1, b: cc2 },
            C::Symmetric {
                a: pts[3],
                b: pts[8],
                axis: l1,
            },
            C::Midpoint {
                point: pts[9],
                line: l2,
            },
            C::Distance {
                a: pts[1],
                b: pts[5],
                value: 2.0,
            },
            C::PointLineDistance {
                point: pts[6],
                line: l2,
                value: 1.0,
            },
            C::HorizontalDistance {
                a: pts[0],
                b: pts[7],
                value: 1.0,
            },
            C::VerticalDistance {
                a: pts[0],
                b: pts[7],
                value: 1.0,
            },
            C::Angle {
                a: l1,
                b: l2,
                value: 0.7,
            },
            C::Radius {
                circle: ca1,
                value: 1.0,
            },
            C::Diameter {
                circle: cc2,
                value: 1.0,
            },
            C::Fixed {
                point: pts[10],
                at: Point2::new(1.0, 2.0),
            },
            C::EdgeDistance {
                circle: cc1,
                to: crate::EdgeTarget::Point(pts[3]),
                max: false,
                value: 1.0,
            },
            C::EdgeDistance {
                circle: ca1,
                to: crate::EdgeTarget::Circle(cc2),
                max: true,
                value: 9.0,
            },
            C::EdgeDistance {
                circle: ca2,
                to: crate::EdgeTarget::Line(l1),
                max: false,
                value: 0.5,
            },
        ];
        for c in cs {
            s.add_constraint(c).unwrap();
        }
        let eqs = s.equations();
        let np = s.params.len();
        let sys = System::new(&eqs, (0..np).collect());
        let all: Vec<usize> = (0..eqs.len()).collect();
        let x = s.params.clone();
        let jt = sys.jacobian_t(&all, np, &x);
        let h = 1e-6;
        let mut worst = 0.0f64;
        for p in 0..np {
            let mut xp = x.clone();
            let mut xm = x.clone();
            xp[p] += h;
            xm[p] -= h;
            for (k, &i) in all.iter().enumerate() {
                let fd = (sys.residual(i, &xp) - sys.residual(i, &xm)) / (2.0 * h);
                let an = jt.col(k)[p];
                let err = (fd - an).abs() / (1.0 + an.abs());
                worst = worst.max(err);
                assert!(
                    err < 1e-6,
                    "eq {i} ({:?}) param {p}: fd {fd} vs analytic {an}",
                    eqs[i].kind
                );
            }
        }
        assert!(worst < 1e-6);
    }
}
