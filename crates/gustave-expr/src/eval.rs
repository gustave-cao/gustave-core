//! Evaluation with dimensional analysis.

use crate::ast::{BinaryOp, Expr, Function, UnaryOp};
use crate::dim;
use crate::error::EvalError;
use crate::span::Span;
use gustave_units::{Dimension, Quantity};
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

/// Resolves references (dotted paths such as `Sketch1.width`) to values during evaluation.
pub trait Resolver {
    /// Value of `path`, or `None` if the name is unknown.
    fn resolve(&self, path: &str) -> Option<Quantity>;
}

impl<S: BuildHasher> Resolver for HashMap<String, Quantity, S> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        self.get(path).copied()
    }
}

impl Resolver for BTreeMap<String, Quantity> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        self.get(path).copied()
    }
}

impl<R: Resolver + ?Sized> Resolver for &R {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        (**self).resolve(path)
    }
}

/// The empty resolver: every reference is unresolved.
impl Resolver for () {
    fn resolve(&self, _path: &str) -> Option<Quantity> {
        None
    }
}

/// Chained resolver: tries the first, then falls back to the second.
impl<A: Resolver, B: Resolver> Resolver for (A, B) {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        self.0.resolve(path).or_else(|| self.1.resolve(path))
    }
}

/// Adapts a closure into a [`Resolver`].
///
/// ```
/// use gustave_expr::{FnResolver, eval_str};
/// use gustave_units::Quantity;
/// let r = FnResolver(|p: &str| (p == "d1").then(|| Quantity::mm(10.0)));
/// assert_eq!(eval_str("d1 * 2", &r).unwrap(), Quantity::mm(20.0));
/// ```
#[derive(Debug, Clone, Copy)]
pub struct FnResolver<F>(pub F);

impl<F: Fn(&str) -> Option<Quantity>> Resolver for FnResolver<F> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        (self.0)(path)
    }
}

/// Relative tolerance used by `==` and `!=` (with an absolute floor of `1e-12`).
pub const EQ_TOLERANCE: f64 = 1e-9;

fn approx_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= (EQ_TOLERANCE * a.abs().max(b.abs())).max(1e-12)
}

impl Expr {
    /// Evaluates the expression, checking dimensions.
    ///
    /// `and`, `or`, `?:` and `if()` are short-circuiting: the branch not taken is not
    /// evaluated (so `x != 0 ? 1 / x : 0` never divides by zero).
    pub fn evaluate<R: Resolver + ?Sized>(&self, resolver: &R) -> Result<Quantity, EvalError> {
        eval(self, resolver)
    }
}

/// Evaluates `expr` and checks that the result has the `expected` dimension.
///
/// ```
/// use gustave_expr::{parse, evaluate_as};
/// use gustave_units::Dimension;
/// let e = parse("10 mm + 1 in").unwrap();
/// assert!(evaluate_as(&e, &(), Dimension::LENGTH).is_ok());
/// assert!(evaluate_as(&e, &(), Dimension::ANGLE).is_err());
/// ```
pub fn evaluate_as<R: Resolver + ?Sized>(
    expr: &Expr,
    resolver: &R,
    expected: Dimension,
) -> Result<Quantity, EvalError> {
    let q = expr.evaluate(resolver)?;
    if q.dimension() != expected {
        return Err(EvalError::UnexpectedDimension {
            expected,
            found: q.dimension(),
            span: expr.span(),
        });
    }
    Ok(q)
}

fn finite(value: f64, dimension: Dimension, span: Span) -> Result<Quantity, EvalError> {
    if value.is_finite() {
        Ok(Quantity::from_base(value, dimension))
    } else {
        Err(EvalError::NonFinite { span })
    }
}

fn scalar(value: f64, span: Span) -> Result<Quantity, EvalError> {
    finite(value, Dimension::NONE, span)
}

fn boolean(b: bool) -> Quantity {
    Quantity::scalar(if b { 1.0 } else { 0.0 })
}

fn require_dimensionless(q: Quantity, context: &str, span: Span) -> Result<f64, EvalError> {
    if q.dimension().is_none() {
        Ok(q.base_value())
    } else {
        Err(EvalError::InvalidDimension {
            context: context.to_string(),
            expected: "dimensionless".to_string(),
            found: q.dimension(),
            span,
        })
    }
}

fn truth<R: Resolver + ?Sized>(e: &Expr, r: &R, context: &str) -> Result<bool, EvalError> {
    let q = eval(e, r)?;
    Ok(require_dimensionless(q, context, e.span())? != 0.0)
}

fn same_dim(operation: &str, a: Quantity, b: Quantity, span: Span) -> Result<(), EvalError> {
    if a.dimension() == b.dimension() {
        Ok(())
    } else {
        Err(EvalError::IncompatibleDimensions {
            operation: operation.to_string(),
            left: a.dimension(),
            right: b.dimension(),
            span,
        })
    }
}

fn eval<R: Resolver + ?Sized>(e: &Expr, r: &R) -> Result<Quantity, EvalError> {
    match e {
        Expr::Number { value, unit, span } => match unit {
            Some(u) => finite(value * u.factor(), u.dimension(), *span),
            None => scalar(*value, *span),
        },
        Expr::Constant { constant, .. } => Ok(Quantity::scalar(constant.value())),
        Expr::Ref(path) => {
            let name = path.to_string();
            match r.resolve(&name) {
                Some(q) => Ok(q),
                None => Err(EvalError::UnresolvedReference {
                    path: name,
                    span: path.span(),
                }),
            }
        }
        Expr::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => {
            let q = eval(operand, r)?;
            Ok(Quantity::from_base(-q.base_value(), q.dimension()))
        }
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
            ..
        } => Ok(boolean(!truth(operand, r, "operand of `not`")?)),
        Expr::Binary { op, lhs, rhs, span } => eval_binary(*op, lhs, rhs, *span, r),
        Expr::Ternary {
            cond,
            then,
            otherwise,
            ..
        } => {
            if truth(cond, r, "condition")? {
                eval(then, r)
            } else {
                eval(otherwise, r)
            }
        }
        Expr::Call {
            function,
            args,
            span,
        } => eval_call(*function, args, *span, r),
    }
}

fn eval_binary<R: Resolver + ?Sized>(
    op: BinaryOp,
    lhs: &Expr,
    rhs: &Expr,
    span: Span,
    r: &R,
) -> Result<Quantity, EvalError> {
    match op {
        BinaryOp::And => {
            let ok = truth(lhs, r, "operand of `and`")? && truth(rhs, r, "operand of `and`")?;
            return Ok(boolean(ok));
        }
        BinaryOp::Or => {
            let ok = truth(lhs, r, "operand of `or`")? || truth(rhs, r, "operand of `or`")?;
            return Ok(boolean(ok));
        }
        _ => {}
    }
    let a = eval(lhs, r)?;
    let b = eval(rhs, r)?;
    let (x, y) = (a.base_value(), b.base_value());
    match op {
        BinaryOp::Add | BinaryOp::Sub => {
            same_dim(op.symbol(), a, b, span)?;
            let v = if op == BinaryOp::Add { x + y } else { x - y };
            finite(v, a.dimension(), span)
        }
        BinaryOp::Mul => {
            let d = dim::mul(a.dimension(), b.dimension())
                .ok_or(EvalError::DimensionOverflow { span })?;
            finite(x * y, d, span)
        }
        BinaryOp::Div => {
            if y == 0.0 {
                return Err(EvalError::DivisionByZero { span });
            }
            let d = dim::div(a.dimension(), b.dimension())
                .ok_or(EvalError::DimensionOverflow { span })?;
            finite(x / y, d, span)
        }
        BinaryOp::Pow => {
            let n = require_dimensionless(b, "exponent", rhs.span())?;
            if a.dimension().is_none() {
                if x == 0.0 && n < 0.0 {
                    return Err(EvalError::DivisionByZero { span });
                }
                let v = x.powf(n);
                if v.is_nan() {
                    return Err(EvalError::Domain {
                        message: format!(
                            "cannot raise negative value {x} to non-integer power {n}"
                        ),
                        span,
                    });
                }
                return scalar(v, span);
            }
            if n.fract() != 0.0 {
                return Err(EvalError::NonIntegerExponent {
                    exponent: n,
                    span: rhs.span(),
                });
            }
            if n.abs() > 127.0 {
                return Err(EvalError::DimensionOverflow { span });
            }
            // `n` is an integer in -127..=127, so the cast is exact.
            let n = n as i32;
            if x == 0.0 && n < 0 {
                return Err(EvalError::DivisionByZero { span });
            }
            let d = dim::powi(a.dimension(), n).ok_or(EvalError::DimensionOverflow { span })?;
            finite(x.powi(n), d, span)
        }
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge | BinaryOp::Eq | BinaryOp::Ne => {
            same_dim(op.symbol(), a, b, span)?;
            let eq = approx_eq(x, y);
            Ok(boolean(match op {
                BinaryOp::Lt => x < y && !eq,
                BinaryOp::Le => x < y || eq,
                BinaryOp::Gt => x > y && !eq,
                BinaryOp::Ge => x > y || eq,
                BinaryOp::Eq => eq,
                _ => !eq,
            }))
        }
        BinaryOp::And | BinaryOp::Or => unreachable_logic(span),
    }
}

/// `And`/`Or` are handled before operand evaluation; kept as an error rather than a panic.
fn unreachable_logic(span: Span) -> Result<Quantity, EvalError> {
    Err(EvalError::Domain {
        message: "internal error: logical operator".to_string(),
        span,
    })
}

fn domain(message: impl Into<String>, span: Span) -> EvalError {
    EvalError::Domain {
        message: message.into(),
        span,
    }
}

fn eval_call<R: Resolver + ?Sized>(
    function: Function,
    args: &[Expr],
    span: Span,
    r: &R,
) -> Result<Quantity, EvalError> {
    if !function.accepts(args.len()) {
        return Err(EvalError::WrongArity {
            function: function.name().to_string(),
            expected: function.arity_text(),
            found: args.len(),
            span,
        });
    }
    let name = function.name();
    // `if` is short-circuiting: evaluate lazily.
    if function == Function::If {
        return if truth(&args[0], r, "condition of `if`")? {
            eval(&args[1], r)
        } else {
            eval(&args[2], r)
        };
    }
    let values = args
        .iter()
        .map(|a| eval(a, r))
        .collect::<Result<Vec<_>, _>>()?;
    let arg_dimless = |i: usize| -> Result<f64, EvalError> {
        require_dimensionless(values[i], &format!("argument of `{name}`"), args[i].span())
    };
    let all_same = || -> Result<(), EvalError> {
        values
            .iter()
            .skip(1)
            .try_for_each(|v| same_dim(name, values[0], *v, span))
    };
    let first = values[0];
    let x = first.base_value();
    match function {
        Function::Sin | Function::Cos | Function::Tan => {
            if !first.dimension().is_angle_like() {
                return Err(EvalError::InvalidDimension {
                    context: format!("argument of `{name}`"),
                    expected: "an angle or dimensionless".to_string(),
                    found: first.dimension(),
                    span: args[0].span(),
                });
            }
            let v = match function {
                Function::Sin => x.sin(),
                Function::Cos => x.cos(),
                _ => x.tan(),
            };
            scalar(v, span)
        }
        Function::Asin | Function::Acos => {
            let v = arg_dimless(0)?;
            if v.abs() > 1.0 + 1e-12 {
                return Err(domain(
                    format!("argument of `{name}` must be in [-1, 1], found {v}"),
                    span,
                ));
            }
            let v = v.clamp(-1.0, 1.0);
            let a = if function == Function::Asin {
                v.asin()
            } else {
                v.acos()
            };
            finite(a, Dimension::ANGLE, span)
        }
        Function::Atan => finite(arg_dimless(0)?.atan(), Dimension::ANGLE, span),
        Function::Atan2 => {
            all_same()?;
            finite(x.atan2(values[1].base_value()), Dimension::ANGLE, span)
        }
        Function::Sqrt => {
            let Some(d) = first.dimension().root(2) else {
                return Err(EvalError::InvalidDimension {
                    context: "argument of `sqrt`".to_string(),
                    expected: "a dimension with even exponents".to_string(),
                    found: first.dimension(),
                    span: args[0].span(),
                });
            };
            if x < 0.0 {
                return Err(domain(format!("square root of negative value {x}"), span));
            }
            finite(x.sqrt(), d, span)
        }
        Function::Abs => finite(x.abs(), first.dimension(), span),
        Function::Min | Function::Max => {
            all_same()?;
            let pick = values.iter().map(|q| q.base_value());
            let v = if function == Function::Min {
                pick.fold(f64::INFINITY, f64::min)
            } else {
                pick.fold(f64::NEG_INFINITY, f64::max)
            };
            finite(v, first.dimension(), span)
        }
        Function::Round | Function::Floor | Function::Ceil => {
            let round = |v: f64| match function {
                Function::Round => v.round(),
                Function::Floor => v.floor(),
                _ => v.ceil(),
            };
            let v = match values.get(1) {
                None => round(x),
                Some(step) => {
                    all_same()?;
                    let s = step.base_value().abs();
                    if s == 0.0 {
                        return Err(domain(format!("step of `{name}` must be non-zero"), span));
                    }
                    round(x / s) * s
                }
            };
            finite(v, first.dimension(), span)
        }
        Function::Clamp => {
            all_same()?;
            let (lo, hi) = (values[1].base_value(), values[2].base_value());
            if lo > hi {
                return Err(domain(
                    "`clamp` lower bound is greater than upper bound",
                    span,
                ));
            }
            finite(x.clamp(lo, hi), first.dimension(), span)
        }
        Function::Hypot => {
            all_same()?;
            finite(x.hypot(values[1].base_value()), first.dimension(), span)
        }
        Function::If => unreachable_logic(span),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use approx::assert_relative_eq;

    fn ev(s: &str) -> Quantity {
        let e = parse(s).unwrap_or_else(|e| panic!("parse `{s}`: {e}"));
        e.evaluate(&())
            .unwrap_or_else(|e| panic!("eval `{s}`: {e}"))
    }

    fn ev_err(s: &str) -> EvalError {
        let e = parse(s).unwrap_or_else(|e| panic!("parse `{s}`: {e}"));
        e.evaluate(&()).expect_err(s)
    }

    fn mm(s: &str) -> f64 {
        ev(s)
            .value_in("mm")
            .unwrap_or_else(|e| panic!("`{s}` not a length: {e}"))
    }

    #[test]
    fn arithmetic_and_units() {
        assert_relative_eq!(mm("2 mm * 3"), 6.0);
        assert_relative_eq!(mm("1in"), 25.4);
        assert_relative_eq!(mm("10 mm + 1 cm"), 20.0);
        assert_relative_eq!(mm("(1 m - 1 mm) / 3"), 333.0);
        assert_relative_eq!(mm("-2 mm"), -2.0);
        assert_relative_eq!(ev("1 + 2 * 3 ^ 2").base_value(), 19.0);
        assert_relative_eq!(ev("-2 ^ 2").base_value(), -4.0);
        assert_relative_eq!(ev("2 ^ -1").base_value(), 0.5);
        assert_relative_eq!(ev("2 ^ 0.5").base_value(), std::f64::consts::SQRT_2);
        assert_relative_eq!(ev("50%").base_value(), 0.5);
        assert_eq!(ev("(2 mm)^2").dimension(), Dimension::AREA);
        assert_relative_eq!(ev("2 mm^2").value_in("mm^2").expect("area"), 2.0);
        assert_relative_eq!(ev("2 mm ^ 2").value_in("mm^2").expect("area"), 4.0);
        assert_relative_eq!(ev("3 N*m").value_in("N*mm").expect("torque"), 3000.0);
        assert_relative_eq!(ev("2 N/mm^2").value_in("MPa").expect("stress"), 2.0);
        assert_relative_eq!(ev("45°").value_in("deg").expect("angle"), 45.0);
        assert_relative_eq!(ev("45 deg").base_value(), std::f64::consts::FRAC_PI_4);
        assert_relative_eq!(
            ev("100 N / (10 mm^2)").value_in("MPa").expect("stress"),
            10.0
        );
        assert_relative_eq!(ev("1 kg * 9.81 m/s^2").value_in("N").expect("force"), 9.81);
    }

    #[test]
    fn dimension_errors_have_spans() {
        let src = "10 mm + 45 deg";
        let err = ev_err(src);
        assert!(matches!(err, EvalError::IncompatibleDimensions { .. }));
        assert_eq!(err.span(), Span::new(0, 14));
        let msg = err.to_string();
        assert!(
            msg.contains("mm") && msg.contains("rad") && msg.contains("0..14"),
            "{msg}"
        );
        assert!(err.render(src).contains("^^^^^^^^^^^^^^"));

        let err = ev_err("1 + sin(3 mm)");
        assert!(matches!(err, EvalError::InvalidDimension { .. }));
        assert_eq!(err.span(), Span::new(8, 12));
        assert!(matches!(
            ev_err("2 mm ^ 1.5"),
            EvalError::NonIntegerExponent { .. }
        ));
        assert!(matches!(
            ev_err("2 ^ (1 mm)"),
            EvalError::InvalidDimension { .. }
        ));
        assert!(matches!(
            ev_err("1 mm < 1 s"),
            EvalError::IncompatibleDimensions { .. }
        ));
        assert!(matches!(
            ev_err("1 mm ? 1 : 2"),
            EvalError::InvalidDimension { .. }
        ));
        assert!(matches!(
            ev_err("1 mm and 1"),
            EvalError::InvalidDimension { .. }
        ));
        assert!(matches!(
            ev_err("max(1 mm, 2)"),
            EvalError::IncompatibleDimensions { .. }
        ));
        assert!(matches!(
            ev_err("sqrt(2 mm)"),
            EvalError::InvalidDimension { .. }
        ));
    }

    #[test]
    fn numeric_errors() {
        assert!(matches!(ev_err("1 / 0"), EvalError::DivisionByZero { .. }));
        assert!(matches!(
            ev_err("1 mm / (2 mm - 2 mm)"),
            EvalError::DivisionByZero { .. }
        ));
        assert!(matches!(ev_err("0 ^ -1"), EvalError::DivisionByZero { .. }));
        assert!(matches!(ev_err("sqrt(-1)"), EvalError::Domain { .. }));
        assert!(matches!(ev_err("asin(2)"), EvalError::Domain { .. }));
        assert!(matches!(ev_err("(-8) ^ 0.5"), EvalError::Domain { .. }));
        assert!(matches!(ev_err("10 ^ 400"), EvalError::NonFinite { .. }));
        assert!(matches!(
            ev_err("(1 mm)^100 * (1 mm)^100"),
            EvalError::DimensionOverflow { .. }
        ));
        assert!(matches!(
            ev_err("1 mm^200"),
            EvalError::DimensionOverflow { .. }
        ));
        assert!(matches!(
            ev_err("round(1 mm, 0 mm)"),
            EvalError::Domain { .. }
        ));
        assert!(matches!(ev_err("clamp(1, 3, 2)"), EvalError::Domain { .. }));
        assert!(matches!(
            ev_err("x + 1"),
            EvalError::UnresolvedReference { .. }
        ));
    }

    #[test]
    fn functions() {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
        assert_relative_eq!(ev("sin(30 deg)").base_value(), 0.5, epsilon = 1e-12);
        assert_relative_eq!(ev("cos(pi)").base_value(), -1.0);
        assert_relative_eq!(ev("tan(45°)").base_value(), 1.0, epsilon = 1e-12);
        assert_eq!(ev("asin(1)"), Quantity::rad(FRAC_PI_2));
        assert_relative_eq!(
            ev("acos(0.5)").value_in("deg").expect("angle"),
            60.0,
            epsilon = 1e-9
        );
        assert_eq!(ev("atan(1)"), Quantity::rad(FRAC_PI_4));
        assert_eq!(ev("atan2(1 mm, 1 mm)"), Quantity::rad(FRAC_PI_4));
        assert_eq!(ev("sqrt(16 mm^2)"), Quantity::mm(4.0));
        assert_eq!(ev("abs(-3 mm)"), Quantity::mm(3.0));
        assert_eq!(ev("min(3 mm, 1 cm, 2 mm)"), Quantity::mm(2.0));
        assert_eq!(ev("max(3 mm, 1 cm, 2 mm)"), Quantity::mm(10.0));
        assert_eq!(ev("round(2.5)"), Quantity::scalar(3.0));
        assert_eq!(ev("floor(2.7 mm)"), Quantity::mm(2.0));
        assert_eq!(ev("ceil(2.1 mm)"), Quantity::mm(3.0));
        assert_relative_eq!(mm("round(12.34 mm, 0.5 mm)"), 12.5);
        assert_relative_eq!(mm("floor(12.74 mm, 0.5 mm)"), 12.5);
        assert_relative_eq!(mm("ceil(12.1 mm, 0.5 mm)"), 12.5);
        assert_relative_eq!(
            ev("round(47 deg, 5 deg)").value_in("deg").expect("angle"),
            45.0,
            epsilon = 1e-9
        );
        assert_eq!(ev("clamp(15 mm, 0 mm, 10 mm)"), Quantity::mm(10.0));
        assert_eq!(ev("clamp(-5 mm, 0 mm, 10 mm)"), Quantity::mm(0.0));
        assert_eq!(ev("hypot(3 mm, 4 mm)"), Quantity::mm(5.0));
        assert_eq!(ev("if(1 < 2, 1 mm, 2 mm)"), Quantity::mm(1.0));
        assert_eq!(ev("pi"), Quantity::scalar(PI));
        assert_relative_eq!(mm("2 * pi * 10 mm"), 20.0 * PI);
    }

    #[test]
    fn logic_and_comparison() {
        assert_eq!(ev("1 mm < 2 mm"), Quantity::scalar(1.0));
        assert_eq!(ev("1 in == 25.4 mm"), Quantity::scalar(1.0));
        assert_eq!(ev("0.1 + 0.2 == 0.3"), Quantity::scalar(1.0));
        assert_eq!(ev("1 mm <= 1 mm"), Quantity::scalar(1.0));
        assert_eq!(ev("1 mm >= 2 mm"), Quantity::scalar(0.0));
        assert_eq!(ev("1 mm > 1 mm"), Quantity::scalar(0.0));
        assert_eq!(ev("1 != 2"), Quantity::scalar(1.0));
        assert_eq!(ev("true and not false"), Quantity::scalar(1.0));
        assert_eq!(ev("0 or 0"), Quantity::scalar(0.0));
        assert_eq!(ev("2 > 1 ? 5 mm : 6 mm"), Quantity::mm(5.0));
        assert_eq!(ev("2 < 1 ? 5 mm : 6 mm"), Quantity::mm(6.0));
        // Short-circuit: the failing branch is never evaluated.
        assert_eq!(ev("0 ? 1 / 0 : 3"), Quantity::scalar(3.0));
        assert_eq!(ev("if(1, 3, 1 / 0)"), Quantity::scalar(3.0));
        assert_eq!(ev("0 and 1 / 0"), Quantity::scalar(0.0));
        assert_eq!(ev("1 or 1 / 0"), Quantity::scalar(1.0));
    }

    #[test]
    fn resolvers() {
        let mut vars = HashMap::new();
        vars.insert("d1".to_string(), Quantity::mm(10.0));
        vars.insert("Sketch1.width".to_string(), Quantity::mm(40.0));
        let e = parse("d1 * 2 + 5 mm + Sketch1.width / 4").expect("parse");
        assert_eq!(e.evaluate(&vars).expect("eval"), Quantity::mm(35.0));

        let mut fallback = BTreeMap::new();
        fallback.insert("x".to_string(), Quantity::mm(1.0));
        fallback.insert("d1".to_string(), Quantity::mm(1000.0));
        let chained = (&vars, &fallback);
        let e = parse("d1 + x").expect("parse");
        assert_eq!(e.evaluate(&chained).expect("eval"), Quantity::mm(11.0));

        let err = parse("d1 + y")
            .expect("parse")
            .evaluate(&vars)
            .expect_err("missing y");
        assert_eq!(
            err,
            EvalError::UnresolvedReference {
                path: "y".into(),
                span: Span::new(5, 6)
            }
        );

        let dynr: &dyn Resolver = &vars;
        assert_eq!(
            parse("d1").expect("parse").evaluate(dynr).expect("eval"),
            Quantity::mm(10.0)
        );
    }

    #[test]
    fn evaluate_as_checks_dimension() {
        let e = parse("10 mm * 2").expect("parse");
        assert_eq!(
            evaluate_as(&e, &(), Dimension::LENGTH).expect("length"),
            Quantity::mm(20.0)
        );
        let err = evaluate_as(&e, &(), Dimension::ANGLE).expect_err("not angle");
        assert!(matches!(err, EvalError::UnexpectedDimension { .. }));
        assert_eq!(err.span(), Span::new(0, 9));
    }

    #[test]
    fn hand_built_wrong_arity_is_an_error() {
        let e = Expr::Call {
            function: Function::Sin,
            args: vec![],
            span: Span::default(),
        };
        assert!(matches!(e.evaluate(&()), Err(EvalError::WrongArity { .. })));
    }
}
