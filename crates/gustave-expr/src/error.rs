//! Error types for parsing and evaluation.

use crate::span::{Span, render_diagnostic};
use gustave_units::Dimension;
use thiserror::Error;

/// What went wrong while lexing or parsing an expression.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ParseErrorKind {
    /// A character that cannot start any token.
    #[error("unexpected character `{0}`")]
    UnexpectedChar(char),
    /// A numeric literal that is malformed or out of range.
    #[error("invalid number `{0}`")]
    InvalidNumber(String),
    /// A token that does not fit the grammar at this point.
    #[error("unexpected {found}, expected {expected}")]
    UnexpectedToken {
        /// Description of the token found.
        found: String,
        /// Description of what was expected.
        expected: String,
    },
    /// The input ended too early.
    #[error("unexpected end of expression, expected {expected}")]
    UnexpectedEnd {
        /// Description of what was expected.
        expected: String,
    },
    /// An empty expression.
    #[error("empty expression")]
    Empty,
    /// A call to a function that does not exist.
    #[error("unknown function `{0}`")]
    UnknownFunction(String),
    /// A function called with the wrong number of arguments.
    #[error("function `{name}` expects {expected} argument(s), found {found}")]
    WrongArity {
        /// Function name.
        name: String,
        /// Human-readable expected arity (e.g. `"1 or 2"`).
        expected: String,
        /// Number of arguments given.
        found: usize,
    },
    /// An unknown unit symbol in a unit literal.
    #[error("unknown unit `{0}`")]
    UnknownUnit(String),
    /// A unit expression whose factor or exponents are out of range.
    #[error("unit `{0}` is out of range")]
    UnitOutOfRange(String),
    /// Comparisons such as `a < b < c` are not associative.
    #[error("comparison operators cannot be chained; use `and`")]
    ChainedComparison,
    /// A reserved word used where a name is expected.
    #[error("`{0}` is a reserved word and cannot be used as a name")]
    ReservedWord(String),
    /// The expression nests too deeply.
    #[error("expression nests too deeply (limit {0})")]
    TooDeep(usize),
    /// The source text is too long.
    #[error("expression is too long (limit {0} bytes)")]
    TooLong(usize),
}

/// A parse error with the location of the offending text.
#[derive(Debug, Clone, PartialEq, Error)]
#[error("{kind} (at {span})")]
pub struct ParseError {
    /// What went wrong.
    pub kind: ParseErrorKind,
    /// Where it went wrong, as a byte range into the source.
    pub span: Span,
}

impl ParseError {
    /// Creates a parse error.
    pub fn new(kind: ParseErrorKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Renders a human-readable diagnostic with the source line and a caret underline.
    pub fn render(&self, source: &str) -> String {
        render_diagnostic(source, self.span, &self.kind.to_string())
    }
}

/// An error raised while evaluating a parsed expression.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum EvalError {
    /// A reference that the resolver does not know.
    #[error("unresolved reference `{path}` (at {span})")]
    UnresolvedReference {
        /// The dotted path.
        path: String,
        /// Location of the reference.
        span: Span,
    },
    /// Two operands with different dimensions (e.g. `10 mm + 45 deg`).
    #[error("incompatible dimensions in `{operation}`: {left} vs {right} (at {span})")]
    IncompatibleDimensions {
        /// Operator or function name.
        operation: String,
        /// Dimension of the left / first operand.
        left: Dimension,
        /// Dimension of the right / offending operand.
        right: Dimension,
        /// Location of the operation.
        span: Span,
    },
    /// An operand whose dimension is not allowed in this position.
    #[error("{context} must be {expected}, found dimension {found} (at {span})")]
    InvalidDimension {
        /// What the operand is (e.g. ``"argument of `sin`"``).
        context: String,
        /// What was expected (e.g. `"an angle or dimensionless"`).
        expected: String,
        /// The dimension found.
        found: Dimension,
        /// Location of the operand.
        span: Span,
    },
    /// A non-integer exponent applied to a dimensioned base.
    #[error("exponent of a dimensioned value must be an integer, found {exponent} (at {span})")]
    NonIntegerExponent {
        /// The exponent value.
        exponent: f64,
        /// Location of the exponent.
        span: Span,
    },
    /// Division by zero.
    #[error("division by zero (at {span})")]
    DivisionByZero {
        /// Location of the division.
        span: Span,
    },
    /// A mathematical domain error (e.g. `sqrt(-1)`, `asin(2)`).
    #[error("{message} (at {span})")]
    Domain {
        /// Description of the problem.
        message: String,
        /// Location of the call or operation.
        span: Span,
    },
    /// The result overflowed or is not a finite number.
    #[error("result is not a finite number (at {span})")]
    NonFinite {
        /// Location of the operation.
        span: Span,
    },
    /// A dimension exponent overflowed (e.g. `(1 mm)^100 * (1 mm)^100`).
    #[error("dimension exponent out of range (at {span})")]
    DimensionOverflow {
        /// Location of the operation.
        span: Span,
    },
    /// A function called with the wrong number of arguments (only possible for
    /// hand-built syntax trees; the parser rejects these).
    #[error("function `{function}` expects {expected} argument(s), found {found} (at {span})")]
    WrongArity {
        /// Function name.
        function: String,
        /// Human-readable expected arity.
        expected: String,
        /// Number of arguments given.
        found: usize,
        /// Location of the call.
        span: Span,
    },
    /// The result does not have the dimension required by the caller
    /// (see [`evaluate_as`](crate::evaluate_as)).
    #[error("expected a value of dimension {expected}, found {found} (at {span})")]
    UnexpectedDimension {
        /// Required dimension.
        expected: Dimension,
        /// Dimension of the result.
        found: Dimension,
        /// Location of the whole expression.
        span: Span,
    },
}

impl EvalError {
    /// Location of the error in the expression source.
    pub fn span(&self) -> Span {
        match self {
            EvalError::UnresolvedReference { span, .. }
            | EvalError::IncompatibleDimensions { span, .. }
            | EvalError::InvalidDimension { span, .. }
            | EvalError::NonIntegerExponent { span, .. }
            | EvalError::DivisionByZero { span }
            | EvalError::Domain { span, .. }
            | EvalError::NonFinite { span }
            | EvalError::DimensionOverflow { span }
            | EvalError::WrongArity { span, .. }
            | EvalError::UnexpectedDimension { span, .. } => *span,
        }
    }

    /// Renders a human-readable diagnostic with the source line and a caret underline.
    pub fn render(&self, source: &str) -> String {
        render_diagnostic(source, self.span(), &self.to_string())
    }
}

/// Either a parse or an evaluation error, for one-shot helpers such as
/// [`eval_str`](crate::eval_str).
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ExprError {
    /// The source could not be parsed.
    #[error(transparent)]
    Parse(#[from] ParseError),
    /// The expression could not be evaluated.
    #[error(transparent)]
    Eval(#[from] EvalError),
}

impl ExprError {
    /// Location of the error in the expression source.
    pub fn span(&self) -> Span {
        match self {
            ExprError::Parse(e) => e.span,
            ExprError::Eval(e) => e.span(),
        }
    }

    /// Renders a human-readable diagnostic with the source line and a caret underline.
    pub fn render(&self, source: &str) -> String {
        match self {
            ExprError::Parse(e) => e.render(source),
            ExprError::Eval(e) => e.render(source),
        }
    }
}
