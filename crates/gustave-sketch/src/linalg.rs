//! Small dense linear algebra used by the solver.
//!
//! The central routine is an *ordered* rank-revealing Householder QR factorisation of the
//! transposed Jacobian `Jᵀ` (one column per equation). Equations are processed in their
//! natural order and an equation whose gradient is (numerically) a linear combination of the
//! gradients already accepted is marked *dependent* and skipped. This greedy ordering means
//! that, among a set of linearly dependent constraints, the one added last is the one reported,
//! which matches user expectations. From the factorisation we obtain:
//!
//! - the rank of `J` (hence the remaining degrees of freedom),
//! - a least-norm Newton step for the independent equations,
//! - the dependency coefficients of each dependent equation,
//! - an orthonormal basis of the null space of `J` (via `Q`).

/// Column-major dense matrix.
#[derive(Debug, Clone)]
pub(crate) struct Mat {
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<f64>,
}

impl Mat {
    pub fn zeros(rows: usize, cols: usize) -> Self {
        Mat {
            rows,
            cols,
            data: vec![0.0; rows * cols],
        }
    }
    #[inline]
    pub fn col(&self, j: usize) -> &[f64] {
        &self.data[j * self.rows..(j + 1) * self.rows]
    }
    #[inline]
    pub fn col_mut(&mut self, j: usize) -> &mut [f64] {
        &mut self.data[j * self.rows..(j + 1) * self.rows]
    }
}

#[inline]
fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Result of the ordered QR factorisation of `A` (n × m, columns = equations).
#[derive(Debug)]
pub(crate) struct OrderedQr {
    /// Number of rows of `A` (unknowns).
    n: usize,
    /// Transformed matrix; for accepted column `selected[k]`, rows `0..=k` hold `R[.., k]`.
    a: Mat,
    /// Accepted columns, in pivot order.
    pub selected: Vec<usize>,
    /// Rejected (dependent) columns with the rank at rejection time.
    pub dependent: Vec<(usize, usize)>,
    /// Householder vectors: reflector `k` acts on rows `k..k + v.len()`.
    hv: Vec<Vec<f64>>,
    /// Householder coefficients `beta_k` (`H = I - beta v vᵀ`).
    beta: Vec<f64>,
    /// Original column norms.
    pub col_norm: Vec<f64>,
}

impl OrderedQr {
    /// Factorises `a` (consumed). `rel_tol` is the relative threshold below which a column's
    /// residual after projection is considered zero.
    ///
    /// Sparsity is exploited through a *profile*: for every column the range of possibly
    /// non-zero rows is tracked, and each reflector only spans the rows that can be non-zero.
    /// When unknowns are numbered in order of first appearance (as the solver does), the
    /// cost is close to that of a banded factorisation for typical sketches.
    pub fn new(mut a: Mat, rel_tol: f64) -> Self {
        let n = a.rows;
        let m = a.cols;
        let col_norm: Vec<f64> = (0..m).map(|j| dot(a.col(j), a.col(j)).sqrt()).collect();
        // Row ranges [lo, hi] of possibly non-zero entries (empty if lo > hi).
        let mut lo = vec![usize::MAX; m];
        let mut hi = vec![0usize; m];
        for j in 0..m {
            let c = a.col(j);
            if let Some(f) = c.iter().position(|&x| x != 0.0) {
                lo[j] = f;
                hi[j] = c.iter().rposition(|&x| x != 0.0).unwrap_or(f);
            }
        }
        let mut selected = Vec::with_capacity(m.min(n));
        let mut dependent = Vec::new();
        let mut hv: Vec<Vec<f64>> = Vec::with_capacity(m.min(n));
        let mut beta = Vec::with_capacity(m.min(n));
        let mut k = 0usize;
        for j in 0..m {
            if k == n {
                dependent.push((j, k));
                continue;
            }
            let empty = lo[j] == usize::MAX || hi[j] < k;
            let hk = hi[j];
            let tail = if empty {
                0.0
            } else {
                let c = &a.col(j)[k..=hk];
                dot(c, c).sqrt()
            };
            if col_norm[j] == 0.0 || tail <= rel_tol * col_norm[j] {
                dependent.push((j, k));
                continue;
            }
            // Build the reflector that maps col[k..=hk] onto alpha * e_k.
            let x0 = a.col(j)[k];
            let alpha = if x0 >= 0.0 { -tail } else { tail };
            let mut v = a.col(j)[k..=hk].to_vec();
            v[0] -= alpha;
            let vv = dot(&v, &v);
            let b = if vv > 0.0 { 2.0 / vv } else { 0.0 };
            {
                let c = a.col_mut(j);
                c[k] = alpha;
                for x in &mut c[k + 1..=hk] {
                    *x = 0.0;
                }
            }
            // Apply to the remaining columns that overlap the reflector's rows.
            for jj in j + 1..m {
                if lo[jj] == usize::MAX || hi[jj] < k || lo[jj] > hk {
                    continue;
                }
                let c = &mut a.col_mut(jj)[k..=hk];
                let s = b * dot(&v, c);
                if s != 0.0 {
                    for (x, vi) in c.iter_mut().zip(&v) {
                        *x -= s * vi;
                    }
                    lo[jj] = lo[jj].min(k);
                    hi[jj] = hi[jj].max(hk);
                }
            }
            hv.push(v);
            beta.push(b);
            selected.push(j);
            k += 1;
        }
        OrderedQr {
            n,
            a,
            selected,
            dependent,
            hv,
            beta,
            col_norm,
        }
    }

    /// Numerical rank (number of accepted equations).
    pub fn rank(&self) -> usize {
        self.selected.len()
    }

    /// `R[i, l]` for `i <= l < rank`.
    #[inline]
    fn r(&self, i: usize, l: usize) -> f64 {
        self.a.col(self.selected[l])[i]
    }

    /// Applies `Qᵀ` to `x` in place.
    pub fn apply_qt(&self, x: &mut [f64]) {
        for (k, (v, &b)) in self.hv.iter().zip(&self.beta).enumerate() {
            let xs = &mut x[k..k + v.len()];
            let s = b * dot(v, xs);
            if s != 0.0 {
                for (xi, vi) in xs.iter_mut().zip(v) {
                    *xi -= s * vi;
                }
            }
        }
    }

    /// Applies `Q` to `x` in place.
    pub fn apply_q(&self, x: &mut [f64]) {
        for (k, (v, &b)) in self.hv.iter().zip(&self.beta).enumerate().rev() {
            let xs = &mut x[k..k + v.len()];
            let s = b * dot(v, xs);
            if s != 0.0 {
                for (xi, vi) in xs.iter_mut().zip(v) {
                    *xi -= s * vi;
                }
            }
        }
    }

    /// Solves `R11ᵀ z = rhs` where `rhs[l]` corresponds to equation `selected[l]`.
    pub fn solve_rt(&self, rhs: &[f64]) -> Vec<f64> {
        let k = self.rank();
        let mut z = vec![0.0; k];
        for l in 0..k {
            let mut s = rhs[l];
            let col = self.a.col(self.selected[l]);
            for (i, zi) in z.iter().enumerate().take(l) {
                s -= col[i] * zi;
            }
            z[l] = s / col[l];
        }
        z
    }

    /// Least-norm solution of `J_S dx = -r_S` over the accepted equations `S`
    /// (`r` is indexed by equation/column), returned together with `z` (`dx = Q [z; 0]`).
    pub fn min_norm_step(&self, r: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let rhs: Vec<f64> = self.selected.iter().map(|&j| -r[j]).collect();
        let z = self.solve_rt(&rhs);
        let mut dx = vec![0.0; self.n];
        dx[..z.len()].copy_from_slice(&z);
        self.apply_q(&mut dx);
        (dx, z)
    }

    /// Least-norm solution of `J_S dx = u` (`u[l]` corresponds to equation `selected[l]`).
    pub fn min_norm_solve(&self, u: &[f64]) -> Vec<f64> {
        let z = self.solve_rt(u);
        let mut dx = vec![0.0; self.n];
        dx[..z.len()].copy_from_slice(&z);
        self.apply_q(&mut dx);
        dx
    }

    /// Least-squares, least-norm Gauss–Newton step over *all* equations:
    /// `argmin ‖J dx + r‖` of minimal norm.
    ///
    /// The dependent rows satisfy `J_D = W J_S` (rows of `W` from [`OrderedQr::dependency`]).
    /// With `u = J_S dx` the problem becomes `min ‖u + r_S‖² + ‖W u + r_D‖²`, i.e.
    /// `(I + WᵀW) u = -(r_S + Wᵀ r_D)`, solved through the Woodbury identity with a small
    /// `d × d` system (`d` = number of dependent equations). Falls back to the subset step
    /// when there are too many dependent equations for the dense small solve.
    pub fn least_squares_step(&self, r: &[f64]) -> Vec<f64> {
        let k = self.rank();
        let neg = |v: &[f64]| v.iter().map(|x| -x).collect::<Vec<_>>();
        let mut b: Vec<f64> = self.selected.iter().map(|&j| r[j]).collect();
        // Zero rows (e.g. a distance between a point and itself) carry no information.
        let deps: Vec<(usize, usize)> = self
            .dependent
            .iter()
            .copied()
            .filter(|&(j, _)| self.col_norm[j] > 0.0)
            .collect();
        let d = deps.len();
        if d == 0 || d > 96 || k == 0 {
            return self.min_norm_solve(&neg(&b));
        }
        let w: Vec<Vec<f64>> = deps
            .iter()
            .map(|&(j, kj)| {
                let mut row = self.dependency(j, kj);
                row.resize(k, 0.0);
                row
            })
            .collect();
        if w.iter().flatten().any(|v| !v.is_finite()) {
            return self.min_norm_solve(&neg(&b));
        }
        for (row, &(j, _)) in w.iter().zip(&deps) {
            for (bl, wl) in b.iter_mut().zip(row) {
                *bl += wl * r[j];
            }
        }
        // (I + WᵀW)⁻¹ b = b - Wᵀ (I + W Wᵀ)⁻¹ W b.
        let wb: Vec<f64> = w.iter().map(|row| dot(row, &b)).collect();
        let mut m = vec![0.0; d * d];
        for i in 0..d {
            for j in 0..d {
                m[i * d + j] = dot(&w[i], &w[j]) + if i == j { 1.0 } else { 0.0 };
            }
        }
        let t = sym_pinv_solve(&m, d, &wb, 1e-14);
        let mut u = b;
        for (row, ti) in w.iter().zip(&t) {
            for (ul, wl) in u.iter_mut().zip(row) {
                *ul -= wl * ti;
            }
        }
        self.min_norm_solve(&neg(&u))
    }

    /// Expresses dependent column `j` (rejected at rank `k`) as a combination of the accepted
    /// columns `selected[0..k]`. Returns the coefficients.
    pub fn dependency(&self, j: usize, k: usize) -> Vec<f64> {
        let col = self.a.col(j);
        let mut y = col[..k].to_vec();
        for l in (0..k).rev() {
            let mut s = y[l];
            for (i, yi) in y.iter().enumerate().skip(l + 1).take(k - l - 1) {
                s -= self.r(l, i) * yi;
            }
            y[l] = s / self.r(l, l);
        }
        y
    }

    /// Number of unknowns.
    pub fn n(&self) -> usize {
        self.n
    }
}

/// Cholesky factorisation `A = L Lᵀ` of a symmetric positive-definite matrix, in place.
///
/// Since `A` is symmetric its buffer can be read row-major; the factor `L` is written
/// row-major in the lower triangle (`L[i][k]` at `data[i * n + k]`, `k <= i`) so that the
/// inner products run over contiguous memory. Returns `false` if the matrix is not
/// (numerically) positive definite.
pub(crate) fn cholesky(a: &mut Mat) -> bool {
    let n = a.rows;
    let d = &mut a.data;
    let mut lj = Vec::with_capacity(n);
    for j in 0..n {
        let row_j = &mut d[j * n..j * n + n];
        let diag = row_j[j] - row_j[..j].iter().map(|v| v * v).sum::<f64>();
        if diag <= 0.0 || !diag.is_finite() {
            return false;
        }
        let ljj = diag.sqrt();
        row_j[j] = ljj;
        lj.clear();
        lj.extend_from_slice(&row_j[..j]);
        for i in j + 1..n {
            let row_i = &mut d[i * n..i * n + n];
            let s = row_i[j] - row_i[..j].iter().zip(&lj).map(|(x, y)| x * y).sum::<f64>();
            row_i[j] = s / ljj;
        }
    }
    true
}

/// Solves `L Lᵀ x = b` in place given the factor from [`cholesky`].
pub(crate) fn cholesky_solve(l: &Mat, b: &mut [f64]) {
    let n = l.rows;
    let d = &l.data;
    for i in 0..n {
        let row = &d[i * n..i * n + i];
        let s = b[i] - row.iter().zip(&b[..i]).map(|(x, y)| x * y).sum::<f64>();
        b[i] = s / d[i * n + i];
    }
    for i in (0..n).rev() {
        let s: f64 = b[i] - (i + 1..n).map(|k| d[k * n + i] * b[k]).sum::<f64>();
        b[i] = s / d[i * n + i];
    }
}

/// Eigen-decomposition of a small symmetric matrix (row-major `n × n`) by cyclic Jacobi
/// rotations. Returns `(eigenvalues, eigenvectors)` with eigenvectors stored as columns of a
/// row-major matrix.
pub(crate) fn sym_eigen(a: &[f64], n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut a = a.to_vec();
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    for _sweep in 0..64 {
        let mut off = 0.0;
        for i in 0..n {
            for j in i + 1..n {
                off += a[i * n + j] * a[i * n + j];
            }
        }
        let scale: f64 = (0..n).map(|i| a[i * n + i] * a[i * n + i]).sum::<f64>();
        if off <= 1e-30 * scale.max(1e-300) {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                let apq = a[p * n + q];
                if apq == 0.0 {
                    continue;
                }
                let theta = (a[q * n + q] - a[p * n + p]) / (2.0 * apq);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let akp = a[k * n + p];
                    let akq = a[k * n + q];
                    a[k * n + p] = c * akp - s * akq;
                    a[k * n + q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let apk = a[p * n + k];
                    let aqk = a[q * n + k];
                    a[p * n + k] = c * apk - s * aqk;
                    a[q * n + k] = s * apk + c * aqk;
                }
                for k in 0..n {
                    let vkp = v[k * n + p];
                    let vkq = v[k * n + q];
                    v[k * n + p] = c * vkp - s * vkq;
                    v[k * n + q] = s * vkp + c * vkq;
                }
            }
        }
    }
    ((0..n).map(|i| a[i * n + i]).collect(), v)
}

/// Least-norm solution of the small symmetric positive semi-definite system `M y = b`
/// through its pseudo-inverse (eigenvalues below `rel_tol * max` are dropped).
pub(crate) fn sym_pinv_solve(m: &[f64], n: usize, b: &[f64], rel_tol: f64) -> Vec<f64> {
    let (w, v) = sym_eigen(m, n);
    let wmax = w.iter().fold(0.0f64, |a, &x| a.max(x.abs()));
    let mut y = vec![0.0; n];
    for k in 0..n {
        if w[k].abs() <= rel_tol * wmax || w[k] <= 0.0 {
            continue;
        }
        let proj: f64 = (0..n).map(|i| v[i * n + k] * b[i]).sum();
        let c = proj / w[k];
        for i in 0..n {
            y[i] += c * v[i * n + k];
        }
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_detects_dependent_column() {
        // Columns: e0, e1, e0 + 2 e1, e2.
        let mut a = Mat::zeros(3, 4);
        a.col_mut(0).copy_from_slice(&[1.0, 0.0, 0.0]);
        a.col_mut(1).copy_from_slice(&[0.0, 1.0, 0.0]);
        a.col_mut(2).copy_from_slice(&[1.0, 2.0, 0.0]);
        a.col_mut(3).copy_from_slice(&[0.0, 0.0, 1.0]);
        let qr = OrderedQr::new(a, 1e-10);
        assert_eq!(qr.rank(), 3);
        assert_eq!(qr.selected, vec![0, 1, 3]);
        assert_eq!(qr.dependent.len(), 1);
        let (j, k) = qr.dependent[0];
        assert_eq!(j, 2);
        let y = qr.dependency(j, k);
        assert!((y[0] - 1.0).abs() < 1e-12 && (y[1] - 2.0).abs() < 1e-12);
    }

    #[test]
    fn min_norm_step_is_least_norm() {
        // One equation x + y = 2 (residual r = -2 at origin) -> dx = (1, 1).
        let mut a = Mat::zeros(2, 1);
        a.col_mut(0).copy_from_slice(&[1.0, 1.0]);
        let qr = OrderedQr::new(a, 1e-10);
        let (dx, _) = qr.min_norm_step(&[-2.0]);
        assert!((dx[0] - 1.0).abs() < 1e-12 && (dx[1] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn cholesky_roundtrip() {
        let mut m = Mat::zeros(2, 2);
        m.data.copy_from_slice(&[4.0, 2.0, 2.0, 3.0]);
        assert!(cholesky(&mut m));
        let mut b = [2.0, 1.0];
        cholesky_solve(&m, &mut b);
        // 4x + 2y = 2, 2x + 3y = 1 -> x = 0.5, y = 0.
        assert!((b[0] - 0.5).abs() < 1e-12 && b[1].abs() < 1e-12);
    }

    #[test]
    fn jacobi_eigen() {
        let (w, _) = sym_eigen(&[2.0, 1.0, 1.0, 2.0], 2);
        let mut w = w;
        w.sort_by(f64::total_cmp);
        assert!((w[0] - 1.0).abs() < 1e-12 && (w[1] - 3.0).abs() < 1e-12);
    }
}
