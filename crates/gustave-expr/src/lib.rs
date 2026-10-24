//! Parametric expression language with units for the Gustave CAD suite.
//!
//! Document properties can be expressions such as `= d1 * 2 + 5 mm`. This crate parses
//! them into a syntax tree ([`Expr`]) with source spans, evaluates them with full
//! dimensional analysis (on top of [`gustave_units`]), and provides the tooling needed
//! by a parametric document: reference extraction, renaming, pretty-printing and
//! dependency-ordered evaluation of parameter tables ([`graph`]).
//!
//! ```
//! use gustave_expr::{parse, eval_str};
//! use gustave_units::Quantity;
//! use std::collections::HashMap;
//!
//! let mut params = HashMap::new();
//! params.insert("d1".to_string(), Quantity::mm(10.0));
//! params.insert("Sketch1.width".to_string(), Quantity::mm(40.0));
//!
//! let e = parse("d1 * 2 + 5 mm + Sketch1.width / 4").unwrap();
//! assert_eq!(e.evaluate(&params).unwrap(), Quantity::mm(35.0));
//! assert_eq!(e.references().len(), 2);
//!
//! // Dimensional errors carry the offending span.
//! let err = eval_str("10 mm + 45 deg", &()).unwrap_err();
//! assert!(err.to_string().contains("incompatible dimensions"));
//! ```
//!
//! # Syntax
//!
//! * Literals: `12.5`, `.5`, `2e-3`, with optional unit: `12.5 mm`, `1in`, `45°`,
//!   `3 N*m`, `2 N/mm^2`, `9.81 m/s²`, `50%`. A unit is only recognised directly after a
//!   numeric literal and only if it is a known unit symbol; compound units must be
//!   written without spaces (`2 mm * 3` is `(2 mm) * 3`, `2 mm^2` is two square
//!   millimetres while `2 mm ^ 2` is four).
//! * Decimal comma: a comma directly between two digits of a number is a decimal
//!   separator, so `12,5 mm` is `12.5 mm` and `1,5*L` is `1.5 * L`. Function arguments are
//!   separated by `;` or by a comma that is not between two digits: `max(a, 2)`,
//!   `max(1; 2)` and `max(1, 2)` take two arguments, `max(1,2)` takes one (`1.2`).
//!   The pretty-printer writes `, ` between arguments, which reads back unchanged.
//! * References: `d1`, `Sketch1.width`, `Bolt.length` (a unit name used elsewhere than
//!   after a number is a reference: `2 * mm`).
//! * Operators, loosest first: `c ? a : b`, `or`/`||`, `and`/`&&`, `not`/`!`,
//!   comparisons (`<`, `<=`, `>`, `>=`, `==`, `!=`, not chainable), `+ -`, `* /`,
//!   unary `-`, `^` (right-associative; integer exponent for dimensioned bases).
//!   Booleans are dimensionless `1`/`0`; `==` uses a relative tolerance of `1e-9`.
//! * Constants: `pi`, `true`, `false`.
//! * Functions: `sin cos tan` (angle or dimensionless radians), `asin acos atan atan2`
//!   (return angles), `sqrt abs min max hypot`, `round floor ceil` (optional step:
//!   `round(x, 0.5 mm)`), `clamp(x, lo, hi)`, `if(c, a, b)`; `round(x; 0,5 mm)` is the
//!   same call written with the French conventions.
//!
//! Reserved words: `and or not pi true false`.
//!
//! # Robustness
//!
//! No input string can make the parser or evaluator panic. Inputs are limited to
//! [`MAX_SOURCE_LEN`] bytes, [`MAX_NESTING`] levels of nesting and syntax trees of
//! [`MAX_DEPTH`] levels; non-finite results are reported as errors.

mod ast;
mod dim;
mod error;
mod eval;
pub mod graph;
mod lexer;
mod parser;
mod span;

pub use ast::{
    BinaryOp, Constant, Expr, Function, Path, RESERVED_WORDS, UnaryOp, UnitLiteral, is_reserved,
};
pub use error::{EvalError, ExprError, ParseError, ParseErrorKind};
pub use eval::{EQ_TOLERANCE, FnResolver, Resolver, evaluate_as};
pub use parser::{MAX_DEPTH, MAX_NESTING, MAX_SOURCE_LEN, parse};
pub use span::{Span, render_diagnostic};

use gustave_units::{Dimension, Quantity};

impl std::str::FromStr for Expr {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse(s)
    }
}

/// Parses and evaluates `source` in one step.
pub fn eval_str<R: Resolver + ?Sized>(source: &str, resolver: &R) -> Result<Quantity, ExprError> {
    Ok(parse(source)?.evaluate(resolver)?)
}

/// Parses and evaluates `source`, requiring the result to have dimension `expected`.
pub fn eval_str_as<R: Resolver + ?Sized>(
    source: &str,
    resolver: &R,
    expected: Dimension,
) -> Result<Quantity, ExprError> {
    Ok(evaluate_as(&parse(source)?, resolver, expected)?)
}
