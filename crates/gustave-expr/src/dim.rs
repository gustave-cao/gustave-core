//! Overflow-checked dimension arithmetic.
//!
//! `gustave_units::Dimension` stores exponents as `i8`; its operators would overflow on
//! hostile input such as `(1 mm)^100 * (1 mm)^100`, so the evaluator uses these instead.

use gustave_units::Dimension;

/// `a * b`, or `None` on exponent overflow.
pub(crate) fn mul(a: Dimension, b: Dimension) -> Option<Dimension> {
    let mut out = [0i8; 8];
    for (o, (x, y)) in out.iter_mut().zip(a.0.iter().zip(b.0)) {
        *o = x.checked_add(y)?;
    }
    Some(Dimension(out))
}

/// `a / b`, or `None` on exponent overflow.
pub(crate) fn div(a: Dimension, b: Dimension) -> Option<Dimension> {
    let mut out = [0i8; 8];
    for (o, (x, y)) in out.iter_mut().zip(a.0.iter().zip(b.0)) {
        *o = x.checked_sub(y)?;
    }
    Some(Dimension(out))
}

/// `a ^ n`, or `None` on exponent overflow.
pub(crate) fn powi(a: Dimension, n: i32) -> Option<Dimension> {
    let mut out = [0i8; 8];
    for (o, x) in out.iter_mut().zip(a.0) {
        *o = i8::try_from(i32::from(x).checked_mul(n)?).ok()?;
    }
    Some(Dimension(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_ops() {
        assert_eq!(
            mul(Dimension::FORCE, Dimension::LENGTH),
            Some(Dimension::ENERGY)
        );
        assert_eq!(
            div(Dimension::FORCE, Dimension::AREA),
            Some(Dimension::PRESSURE)
        );
        assert_eq!(powi(Dimension::LENGTH, 3), Some(Dimension::VOLUME));
        assert_eq!(
            powi(Dimension::LENGTH, -1),
            Some(Dimension([-1, 0, 0, 0, 0, 0, 0, 0]))
        );
        let big = Dimension([100, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(mul(big, big), None);
        assert_eq!(div(big, Dimension([-100, 0, 0, 0, 0, 0, 0, 0])), None);
        assert_eq!(powi(big, 2), None);
        assert_eq!(powi(Dimension::NONE, i32::MAX), Some(Dimension::NONE));
    }
}
