use crate::{Dimension, parse_unit_expr};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Errors raised by unit parsing and dimensional arithmetic.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum UnitError {
    /// Unknown unit symbol.
    #[error("unknown unit `{0}`")]
    UnknownUnit(String),
    /// Malformed unit expression.
    #[error("invalid unit expression `{0}`")]
    InvalidUnit(String),
    /// Malformed quantity literal.
    #[error("invalid quantity `{0}`")]
    InvalidQuantity(String),
    /// Operation between incompatible dimensions.
    #[error("incompatible dimensions: {left} vs {right}")]
    Incompatible {
        /// Left operand dimension.
        left: Dimension,
        /// Right operand dimension.
        right: Dimension,
    },
    /// A root of a dimension that is not a perfect power.
    #[error("cannot take root {root} of dimension {dim}")]
    InvalidRoot {
        /// Root index.
        root: i8,
        /// Dimension.
        dim: Dimension,
    },
}

/// A value with a physical dimension, stored in internal base units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Quantity {
    value: f64,
    dimension: Dimension,
}

impl Quantity {
    /// Creates a quantity from a value already in base units.
    pub const fn from_base(value: f64, dimension: Dimension) -> Self {
        Self { value, dimension }
    }
    /// Dimensionless number.
    pub const fn scalar(value: f64) -> Self {
        Self::from_base(value, Dimension::NONE)
    }
    /// Length in millimetres.
    pub const fn mm(value: f64) -> Self {
        Self::from_base(value, Dimension::LENGTH)
    }
    /// Angle in radians.
    pub const fn rad(value: f64) -> Self {
        Self::from_base(value, Dimension::ANGLE)
    }
    /// Angle in degrees.
    pub fn deg(value: f64) -> Self {
        Self::rad(value.to_radians())
    }
    /// Creates a quantity from a value expressed in `unit` (e.g. `"N*m"`).
    pub fn new(value: f64, unit: &str) -> Result<Self, UnitError> {
        let u = parse_unit_expr(unit)?;
        Ok(Self::from_base(value * u.factor, u.dimension))
    }
    /// Value in internal base units.
    pub const fn base_value(&self) -> f64 {
        self.value
    }
    /// Dimension.
    pub const fn dimension(&self) -> Dimension {
        self.dimension
    }
    /// Value converted to `unit`, which must have the same dimension.
    pub fn value_in(&self, unit: &str) -> Result<f64, UnitError> {
        let u = parse_unit_expr(unit)?;
        if u.dimension != self.dimension {
            return Err(UnitError::Incompatible {
                left: self.dimension,
                right: u.dimension,
            });
        }
        Ok(self.value / u.factor)
    }
    /// Checked addition.
    pub fn try_add(self, o: Quantity) -> Result<Quantity, UnitError> {
        self.same_dim(o)?;
        Ok(Self::from_base(self.value + o.value, self.dimension))
    }
    /// Checked subtraction.
    pub fn try_sub(self, o: Quantity) -> Result<Quantity, UnitError> {
        self.same_dim(o)?;
        Ok(Self::from_base(self.value - o.value, self.dimension))
    }
    /// Multiplication (always valid).
    #[allow(clippy::should_implement_trait)]
    pub fn mul(self, o: Quantity) -> Quantity {
        Self::from_base(self.value * o.value, self.dimension * o.dimension)
    }
    /// Division (always valid dimensionally; may produce infinities).
    #[allow(clippy::should_implement_trait)]
    pub fn div(self, o: Quantity) -> Quantity {
        Self::from_base(self.value / o.value, self.dimension / o.dimension)
    }
    /// Integer power.
    pub fn powi(self, n: i8) -> Quantity {
        Self::from_base(self.value.powi(n.into()), self.dimension.powi(n))
    }
    /// Square root (the dimension must have even exponents).
    pub fn sqrt(self) -> Result<Quantity, UnitError> {
        let d = self.dimension.root(2).ok_or(UnitError::InvalidRoot {
            root: 2,
            dim: self.dimension,
        })?;
        Ok(Self::from_base(self.value.sqrt(), d))
    }
    /// Negation.
    #[allow(clippy::should_implement_trait)]
    pub fn neg(self) -> Quantity {
        Self::from_base(-self.value, self.dimension)
    }
    /// Checked comparison of same-dimension quantities.
    pub fn try_cmp(&self, o: &Quantity) -> Result<Option<std::cmp::Ordering>, UnitError> {
        self.same_dim(*o)?;
        Ok(self.value.partial_cmp(&o.value))
    }
    /// Formats the value in the given unit with `decimals` digits, e.g. `"25.40 mm"`.
    pub fn format_in(&self, unit: &str, decimals: usize) -> Result<String, UnitError> {
        let v = self.value_in(unit)?;
        Ok(format!("{v:.decimals$} {unit}"))
    }
    /// Preferred display unit for common dimensions.
    pub fn default_unit(&self) -> Option<&'static str> {
        let d = self.dimension;
        Some(match d {
            _ if d == Dimension::NONE => "",
            _ if d == Dimension::LENGTH => "mm",
            _ if d == Dimension::ANGLE => "deg",
            _ if d == Dimension::MASS => "kg",
            _ if d == Dimension::TIME => "s",
            _ if d == Dimension::AREA => "mm^2",
            _ if d == Dimension::VOLUME => "mm^3",
            _ if d == Dimension::FORCE => "N",
            _ if d == Dimension::PRESSURE => "MPa",
            _ if d == Dimension::ENERGY => "N*m",
            _ if d == Dimension::POWER => "W",
            _ if d == Dimension::VOLTAGE => "V",
            _ if d == Dimension::CURRENT => "A",
            _ if d == Dimension::DENSITY => "kg/mm^3",
            _ => return None,
        })
    }

    fn same_dim(&self, o: Quantity) -> Result<(), UnitError> {
        if self.dimension == o.dimension {
            Ok(())
        } else {
            Err(UnitError::Incompatible {
                left: self.dimension,
                right: o.dimension,
            })
        }
    }
}

impl std::ops::Mul for Quantity {
    type Output = Quantity;
    fn mul(self, o: Quantity) -> Quantity {
        Quantity::mul(self, o)
    }
}

impl std::ops::Div for Quantity {
    type Output = Quantity;
    fn div(self, o: Quantity) -> Quantity {
        Quantity::div(self, o)
    }
}

impl std::ops::Neg for Quantity {
    type Output = Quantity;
    fn neg(self) -> Quantity {
        Quantity::neg(self)
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.default_unit() {
            Some("") => write!(f, "{}", trim_float(self.value)),
            Some(unit) => {
                let v = self.value_in(unit).map_err(|_| fmt::Error)?;
                write!(f, "{} {unit}", trim_float(v))
            }
            None => write!(f, "{} {}", trim_float(self.value), self.dimension),
        }
    }
}

/// Formats with up to 9 significant decimals and no trailing zeros.
fn trim_float(v: f64) -> String {
    let s = format!("{v:.9}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

impl FromStr for Quantity {
    type Err = UnitError;

    /// Parses a literal such as `"12.5 mm"`, `"1in"`, `"45°"`, `"3 N*m"` or `"-2e3 Pa"`.
    /// A decimal comma is accepted (`"12,5 mm"`), see [`parse_number`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let split = number_prefix_len(s);
        if split == 0 {
            return Err(UnitError::InvalidQuantity(s.to_string()));
        }
        let value: f64 =
            parse_number(&s[..split]).ok_or_else(|| UnitError::InvalidQuantity(s.to_string()))?;
        Quantity::new(value, &s[split..])
    }
}

/// Parses a plain number written with a decimal point or a decimal comma (`"12.5"`,
/// `"12,5"`, `"-1,5e3"`); `None` if the text is not a single finite number.
///
/// Conception : règle unique de la suite (revue doc 19, R-301) — une virgule placée entre
/// deux chiffres est décimale. Une seule virgule est admise, jamais avec un point
/// (`1,234.5` est refusé : pas de séparateur de milliers). En tête de nombre, comme le
/// point (`.5`), la virgule est aussi décimale : `,5` vaut 0,5 (lot J, J1, R-1905).
pub fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    let b = t.as_bytes();
    let v: f64 = match t.find(',') {
        None => t.parse().ok()?,
        Some(i) => {
            // Après un chiffre, ou en tête (signe éventuel) : `12,5`, `,5`, `-,5`.
            let lead = matches!(&t[..i], "" | "+" | "-");
            let ok = t.matches(',').count() == 1
                && !t.contains('.')
                && (lead || b[i - 1].is_ascii_digit())
                && b.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !ok {
                return None;
            }
            t.replacen(',', ".", 1).parse().ok()?
        }
    };
    v.is_finite().then_some(v)
}

/// Length of the leading numeric literal (sign, digits, decimal point or comma, exponent).
pub(crate) fn number_prefix_len(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let start_digits = i;
    while i < b.len()
        && (b[i].is_ascii_digit()
            || b[i] == b'.'
            || (b[i] == b',' && b.get(i + 1).is_some_and(u8::is_ascii_digit)))
    {
        i += 1;
    }
    if i == start_digits {
        return 0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_digits = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digits {
            i = j;
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use proptest::prelude::*;

    #[test]
    fn parse_literals() {
        let q: Quantity = "12.5 mm".parse().expect("valid");
        assert_eq!(q, Quantity::mm(12.5));
        let q: Quantity = "1in".parse().expect("valid");
        assert_relative_eq!(q.base_value(), 25.4);
        let q: Quantity = "90°".parse().expect("valid");
        assert_relative_eq!(q.base_value(), std::f64::consts::FRAC_PI_2);
        let q: Quantity = "-2e3 Pa".parse().expect("valid");
        assert_relative_eq!(q.value_in("kPa").expect("same dim"), -2.0);
        let q: Quantity = "42".parse().expect("valid");
        assert_eq!(q, Quantity::scalar(42.0));
        assert!("mm".parse::<Quantity>().is_err());
        // R-301 : virgule décimale.
        let q: Quantity = "12,5 mm".parse().expect("12,5 mm");
        assert!((q.value_in("mm").expect("mm") - 12.5).abs() < 1e-12);
        assert_eq!(parse_number("25,4"), Some(25.4));
        assert_eq!(parse_number(" -1,5e3 "), Some(-1500.0));
        assert_eq!(parse_number("12.5"), Some(12.5));
        // Lot J, J1 (R-1905) : virgule décimale en tête, comme le point.
        assert_eq!(parse_number(",5"), Some(0.5));
        assert_eq!(parse_number("-,5"), Some(-0.5));
        let q: Quantity = ",5 mm".parse().expect(",5 mm");
        assert!((q.value_in("mm").expect("mm") - 0.5).abs() < 1e-12);
        for bad in ["1,2,3", "1,234.5", ",", ",,5", "5,", "abc", "inf", "NaN"] {
            assert_eq!(parse_number(bad), None, "{bad}");
        }
        assert!("12 parsecs".parse::<Quantity>().is_err());
    }

    #[test]
    fn dimension_checks() {
        let a = Quantity::mm(10.0);
        let b = Quantity::deg(10.0);
        assert!(a.try_add(b).is_err());
        let area = a.mul(a);
        assert_eq!(area.dimension(), Dimension::AREA);
        assert_eq!(area.sqrt().expect("even"), a);
        assert!(a.sqrt().is_err());
    }

    #[test]
    fn engineering_conversions() {
        let torque = Quantity::new(10.0, "N*m").expect("valid");
        assert_relative_eq!(torque.value_in("N*mm").expect("same dim"), 10_000.0);
        let stress = Quantity::new(1.0, "N/mm^2").expect("valid");
        assert_relative_eq!(stress.value_in("MPa").expect("same dim"), 1.0);
        let p = Quantity::new(1.0, "kW").expect("valid");
        let w = Quantity::new(1000.0, "rpm").expect("valid");
        // P = T·ω → T = P/ω, ω in rad/s; rad is a dimension so divide it out explicitly.
        let t = p.div(w).mul(Quantity::rad(1.0));
        assert_relative_eq!(
            t.value_in("N*m").expect("energy"),
            9.549_296_585_513_72,
            epsilon = 1e-9
        );
    }

    #[test]
    fn display() {
        assert_eq!(Quantity::mm(25.4).to_string(), "25.4 mm");
        assert_eq!(Quantity::deg(45.0).to_string(), "45 deg");
        assert_eq!(Quantity::scalar(3.0).to_string(), "3");
    }

    proptest! {
        #[test]
        fn roundtrip_mm(v in -1e6..1e6f64) {
            let q = Quantity::mm(v);
            let parsed: Quantity = q.format_in("mm", 9).expect("ok").parse().expect("parse");
            prop_assert!((parsed.base_value() - v).abs() < 1e-8);
        }
    }
}
