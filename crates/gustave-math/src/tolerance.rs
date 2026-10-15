use serde::{Deserialize, Serialize};

/// Geometric tolerances used for modelling comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tolerance {
    /// Linear tolerance in millimetres.
    pub linear: f64,
    /// Angular tolerance in radians.
    pub angular: f64,
}

impl Default for Tolerance {
    fn default() -> Self {
        Self {
            linear: 1e-6,
            angular: 1e-9,
        }
    }
}

impl Tolerance {
    /// Returns `true` if two lengths are equal within the linear tolerance.
    pub fn eq_len(&self, a: f64, b: f64) -> bool {
        (a - b).abs() <= self.linear
    }

    /// Returns `true` if two angles are equal within the angular tolerance.
    pub fn eq_angle(&self, a: f64, b: f64) -> bool {
        (a - b).abs() <= self.angular
    }

    /// Returns `true` if a length is zero within the linear tolerance.
    pub fn is_zero_len(&self, a: f64) -> bool {
        a.abs() <= self.linear
    }
}
