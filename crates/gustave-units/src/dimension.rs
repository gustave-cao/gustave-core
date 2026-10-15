use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Div, Mul};

/// Physical dimension as integer exponents of the base quantities.
///
/// Order: length, mass, time, current, temperature, amount, luminous intensity, angle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Dimension(pub [i8; 8]);

const NAMES: [&str; 8] = ["mm", "kg", "s", "A", "K", "mol", "cd", "rad"];

impl Dimension {
    /// Dimensionless.
    pub const NONE: Dimension = Dimension([0; 8]);
    /// Length.
    pub const LENGTH: Dimension = Dimension([1, 0, 0, 0, 0, 0, 0, 0]);
    /// Mass.
    pub const MASS: Dimension = Dimension([0, 1, 0, 0, 0, 0, 0, 0]);
    /// Time.
    pub const TIME: Dimension = Dimension([0, 0, 1, 0, 0, 0, 0, 0]);
    /// Electric current.
    pub const CURRENT: Dimension = Dimension([0, 0, 0, 1, 0, 0, 0, 0]);
    /// Thermodynamic temperature.
    pub const TEMPERATURE: Dimension = Dimension([0, 0, 0, 0, 1, 0, 0, 0]);
    /// Amount of substance.
    pub const AMOUNT: Dimension = Dimension([0, 0, 0, 0, 0, 1, 0, 0]);
    /// Luminous intensity.
    pub const LUMINOUS: Dimension = Dimension([0, 0, 0, 0, 0, 0, 1, 0]);
    /// Plane angle.
    pub const ANGLE: Dimension = Dimension([0, 0, 0, 0, 0, 0, 0, 1]);
    /// Area.
    pub const AREA: Dimension = Dimension([2, 0, 0, 0, 0, 0, 0, 0]);
    /// Volume.
    pub const VOLUME: Dimension = Dimension([3, 0, 0, 0, 0, 0, 0, 0]);
    /// Force.
    pub const FORCE: Dimension = Dimension([1, 1, -2, 0, 0, 0, 0, 0]);
    /// Pressure / stress.
    pub const PRESSURE: Dimension = Dimension([-1, 1, -2, 0, 0, 0, 0, 0]);
    /// Energy / torque.
    pub const ENERGY: Dimension = Dimension([2, 1, -2, 0, 0, 0, 0, 0]);
    /// Power.
    pub const POWER: Dimension = Dimension([2, 1, -3, 0, 0, 0, 0, 0]);
    /// Electric potential.
    pub const VOLTAGE: Dimension = Dimension([2, 1, -3, -1, 0, 0, 0, 0]);
    /// Density.
    pub const DENSITY: Dimension = Dimension([-3, 1, 0, 0, 0, 0, 0, 0]);

    /// Raises the dimension to an integer power.
    pub fn powi(self, n: i8) -> Dimension {
        let mut d = self.0;
        for e in &mut d {
            *e *= n;
        }
        Dimension(d)
    }

    /// Integer root, if every exponent is divisible by `n`.
    pub fn root(self, n: i8) -> Option<Dimension> {
        if n == 0 || self.0.iter().any(|e| e % n != 0) {
            return None;
        }
        let mut d = self.0;
        for e in &mut d {
            *e /= n;
        }
        Some(Dimension(d))
    }

    /// Returns `true` for a dimensionless quantity.
    pub fn is_none(self) -> bool {
        self == Dimension::NONE
    }

    /// Returns `true` for dimensionless or pure angle quantities (valid trig arguments).
    pub fn is_angle_like(self) -> bool {
        self == Dimension::NONE || self == Dimension::ANGLE
    }
}

// Exponents add when quantities multiply.
#[allow(clippy::suspicious_arithmetic_impl)]
impl Mul for Dimension {
    type Output = Dimension;
    fn mul(self, o: Dimension) -> Dimension {
        let mut d = self.0;
        for (e, o) in d.iter_mut().zip(o.0) {
            *e += o;
        }
        Dimension(d)
    }
}

#[allow(clippy::suspicious_arithmetic_impl)]
impl Div for Dimension {
    type Output = Dimension;
    fn div(self, o: Dimension) -> Dimension {
        let mut d = self.0;
        for (e, o) in d.iter_mut().zip(o.0) {
            *e -= o;
        }
        Dimension(d)
    }
}

impl fmt::Display for Dimension {
    /// Displays the dimension in base units, e.g. `mm·kg·s^-2`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_none() {
            return f.write_str("1");
        }
        let parts: Vec<String> = self
            .0
            .iter()
            .zip(NAMES)
            .filter(|(e, _)| **e != 0)
            .map(|(e, n)| {
                if *e == 1 {
                    n.to_string()
                } else {
                    format!("{n}^{e}")
                }
            })
            .collect();
        f.write_str(&parts.join("·"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_dimensions() {
        assert_eq!(Dimension::FORCE / Dimension::AREA, Dimension::PRESSURE);
        assert_eq!(Dimension::FORCE * Dimension::LENGTH, Dimension::ENERGY);
        assert_eq!(Dimension::LENGTH.powi(3), Dimension::VOLUME);
        assert_eq!(Dimension::AREA.root(2), Some(Dimension::LENGTH));
        assert_eq!(Dimension::LENGTH.root(2), None);
    }

    #[test]
    fn display() {
        assert_eq!(Dimension::FORCE.to_string(), "mm·kg·s^-2");
        assert_eq!(Dimension::NONE.to_string(), "1");
    }
}
