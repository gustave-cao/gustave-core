use crate::{Dimension, UnitError};
use std::f64::consts::PI;

/// A named unit: `value_in_base = value * factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Unit {
    /// Canonical symbol.
    pub symbol: &'static str,
    /// Multiplicative factor to the internal base units.
    pub factor: f64,
    /// Dimension of the unit.
    pub dimension: Dimension,
}

const fn u(symbol: &'static str, factor: f64, d: [i8; 8]) -> Unit {
    Unit {
        symbol,
        factor,
        dimension: Dimension(d),
    }
}

const L: [i8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
const M: [i8; 8] = [0, 1, 0, 0, 0, 0, 0, 0];
const T: [i8; 8] = [0, 0, 1, 0, 0, 0, 0, 0];
const I: [i8; 8] = [0, 0, 0, 1, 0, 0, 0, 0];
const K: [i8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];
const MOL: [i8; 8] = [0, 0, 0, 0, 0, 1, 0, 0];
const CD: [i8; 8] = [0, 0, 0, 0, 0, 0, 1, 0];
const A: [i8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
const NONE: [i8; 8] = [0; 8];
const FORCE: [i8; 8] = [1, 1, -2, 0, 0, 0, 0, 0];
const PRESSURE: [i8; 8] = [-1, 1, -2, 0, 0, 0, 0, 0];
const ENERGY: [i8; 8] = [2, 1, -2, 0, 0, 0, 0, 0];
const POWER: [i8; 8] = [2, 1, -3, 0, 0, 0, 0, 0];
const VOLT: [i8; 8] = [2, 1, -3, -1, 0, 0, 0, 0];
const OHM: [i8; 8] = [2, 1, -3, -2, 0, 0, 0, 0];
const FREQ: [i8; 8] = [0, 0, -1, 0, 0, 0, 0, 0];
const ANG_VEL: [i8; 8] = [0, 0, -1, 0, 0, 0, 0, 1];
const VOLUME: [i8; 8] = [3, 0, 0, 0, 0, 0, 0, 0];

// Base: mm, kg, s. 1 N = 1 kg·m/s² = 1000 kg·mm/s²; 1 Pa = 1 N/m² = 1e-3 base; 1 J = 1e6 base.
const UNITS: &[Unit] = &[
    // Length
    u("nm", 1e-6, L),
    u("µm", 1e-3, L),
    u("um", 1e-3, L),
    u("mm", 1.0, L),
    u("cm", 10.0, L),
    u("dm", 100.0, L),
    u("m", 1000.0, L),
    u("km", 1e6, L),
    u("in", 25.4, L),
    u("\"", 25.4, L),
    u("ft", 304.8, L),
    u("'", 304.8, L),
    u("yd", 914.4, L),
    u("mil", 0.0254, L),
    u("thou", 0.0254, L),
    // Angle
    u("rad", 1.0, A),
    u("mrad", 1e-3, A),
    u("deg", PI / 180.0, A),
    u("°", PI / 180.0, A),
    u("arcmin", PI / 10800.0, A),
    u("arcsec", PI / 648000.0, A),
    u("grad", PI / 200.0, A),
    u("gon", PI / 200.0, A),
    u("rev", 2.0 * PI, A),
    u("turn", 2.0 * PI, A),
    // Mass
    u("mg", 1e-6, M),
    u("g", 1e-3, M),
    u("kg", 1.0, M),
    u("t", 1000.0, M),
    u("lb", 0.453_592_37, M),
    u("oz", 0.028_349_523_125, M),
    // Time
    u("ms", 1e-3, T),
    u("s", 1.0, T),
    u("min", 60.0, T),
    u("h", 3600.0, T),
    u("d", 86400.0, T),
    // Electric current, temperature, amount, luminous
    u("mA", 1e-3, I),
    u("A", 1.0, I),
    u("kA", 1e3, I),
    u("K", 1.0, K),
    u("mol", 1.0, MOL),
    u("cd", 1.0, CD),
    // Force
    u("N", 1e3, FORCE),
    u("daN", 1e4, FORCE),
    u("kN", 1e6, FORCE),
    u("MN", 1e9, FORCE),
    u("lbf", 4.448_221_615_260_5e3, FORCE),
    u("kgf", 9.806_65e3, FORCE),
    // Pressure / stress
    u("Pa", 1e-3, PRESSURE),
    u("kPa", 1.0, PRESSURE),
    u("MPa", 1e3, PRESSURE),
    u("GPa", 1e6, PRESSURE),
    u("bar", 1e2, PRESSURE),
    u("mbar", 1e-1, PRESSURE),
    u("psi", 6.894_757_293_168e0, PRESSURE),
    // Energy (note: torque is written as N*m and shares the dimension)
    u("J", 1e6, ENERGY),
    u("kJ", 1e9, ENERGY),
    u("Wh", 3.6e9, ENERGY),
    u("kWh", 3.6e12, ENERGY),
    // Power
    u("mW", 1e3, POWER),
    u("W", 1e6, POWER),
    u("kW", 1e9, POWER),
    u("MW", 1e12, POWER),
    u("hp", 7.456_998_715_822_7e8, POWER),
    // Electrical
    u("mV", 1e3, VOLT),
    u("V", 1e6, VOLT),
    u("kV", 1e9, VOLT),
    u("mΩ", 1e3, OHM),
    u("Ω", 1e6, OHM),
    u("ohm", 1e6, OHM),
    u("kΩ", 1e9, OHM),
    u("kohm", 1e9, OHM),
    // Frequency, rotational speed
    u("Hz", 1.0, FREQ),
    u("kHz", 1e3, FREQ),
    u("rpm", 2.0 * PI / 60.0, ANG_VEL),
    // Volume
    u("l", 1e6, VOLUME),
    u("L", 1e6, VOLUME),
    u("ml", 1e3, VOLUME),
    u("mL", 1e3, VOLUME),
    // Dimensionless
    u("%", 1e-2, NONE),
    u("ppm", 1e-6, NONE),
];

/// Looks up a single unit symbol (case-sensitive).
pub fn lookup_unit(symbol: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|u| u.symbol == symbol)
}

/// A compound unit such as `N*m`, `N/mm^2` or `kg*m/s^2`, reduced to factor + dimension.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitExpr {
    /// Multiplicative factor to base units.
    pub factor: f64,
    /// Resulting dimension.
    pub dimension: Dimension,
}

/// Parses a compound unit expression.
///
/// Grammar: `term (('*' | '·' | '/') term)*`, `term := symbol ('^' integer)?`,
/// also accepting `²` and `³` superscripts. Parentheses are not supported in units
/// (use the expression language for that).
pub fn parse_unit_expr(s: &str) -> Result<UnitExpr, UnitError> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(UnitExpr {
            factor: 1.0,
            dimension: Dimension::NONE,
        });
    }
    let mut factor = 1.0;
    let mut dimension = Dimension::NONE;
    let mut divide = false;
    let mut current = String::new();

    let mut flush = |token: &str, divide: bool| -> Result<(), UnitError> {
        let token = token.trim();
        if token.is_empty() {
            return Err(UnitError::InvalidUnit(s.to_string()));
        }
        let (sym, pow) = split_power(token).ok_or_else(|| UnitError::InvalidUnit(s.to_string()))?;
        let unit = lookup_unit(sym).ok_or_else(|| UnitError::UnknownUnit(sym.to_string()))?;
        let pow = if divide { -pow } else { pow };
        factor *= unit.factor.powi(pow.into());
        dimension = dimension * unit.dimension.powi(pow);
        Ok(())
    };

    for ch in s.chars() {
        match ch {
            '*' | '·' | '/' => {
                flush(&current, divide)?;
                current.clear();
                divide = ch == '/';
            }
            _ => current.push(ch),
        }
    }
    flush(&current, divide)?;
    Ok(UnitExpr { factor, dimension })
}

fn split_power(token: &str) -> Option<(&str, i8)> {
    if let Some(sym) = token.strip_suffix('²') {
        return Some((sym, 2));
    }
    if let Some(sym) = token.strip_suffix('³') {
        return Some((sym, 3));
    }
    match token.split_once('^') {
        Some((sym, p)) => Some((sym.trim(), p.trim().parse().ok()?)),
        None => Some((token, 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn compound_units() {
        let nm = parse_unit_expr("N*m").expect("valid");
        assert_eq!(nm.dimension, Dimension::ENERGY);
        assert_relative_eq!(nm.factor, 1e6);
        let mpa = parse_unit_expr("N/mm^2").expect("valid");
        assert_eq!(mpa.dimension, Dimension::PRESSURE);
        assert_relative_eq!(mpa.factor, lookup_unit("MPa").expect("known").factor);
        let acc = parse_unit_expr("m/s²").expect("valid");
        assert_eq!(acc.dimension, Dimension([1, 0, -2, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn unknown_unit() {
        assert!(matches!(
            parse_unit_expr("furlong"),
            Err(UnitError::UnknownUnit(_))
        ));
        assert!(parse_unit_expr("mm/").is_err());
    }

    #[test]
    fn unit_symbols_are_unique() {
        for (i, a) in UNITS.iter().enumerate() {
            for b in &UNITS[i + 1..] {
                assert_ne!(a.symbol, b.symbol, "duplicate unit symbol");
            }
        }
    }
}
