//! Syntax tree, reference utilities and pretty-printer.

use crate::error::ParseError;
use crate::span::Span;
use gustave_units::Dimension;
use std::collections::BTreeSet;
use std::fmt;

/// Words that cannot be used as (the first segment of) a reference.
pub const RESERVED_WORDS: &[&str] = &["and", "or", "not", "pi", "true", "false"];

/// Returns `true` if `word` is reserved by the language.
pub fn is_reserved(word: &str) -> bool {
    RESERVED_WORDS.contains(&word)
}

/// A dotted reference path such as `d1`, `Sketch1.width` or `Bolt.length`.
///
/// Equality and hashing ignore the span.
#[derive(Debug, Clone)]
pub struct Path {
    segments: Vec<String>,
    span: Span,
}

impl Path {
    /// Parses and validates a dotted path (e.g. `"Sketch1.width"`).
    ///
    /// Each segment must be an identifier and the first one must not be a reserved word.
    pub fn parse(text: &str) -> Result<Path, ParseError> {
        crate::parser::parse_path(text)
    }

    pub(crate) fn from_parts(segments: Vec<String>, span: Span) -> Path {
        Path { segments, span }
    }

    /// The path segments, e.g. `["Sketch1", "width"]`.
    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    /// Location of the path in the source.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Returns `true` if `prefix` is a segment-wise prefix of (or equal to) this path.
    pub fn starts_with(&self, prefix: &Path) -> bool {
        self.segments.starts_with(&prefix.segments)
    }
}

impl PartialEq for Path {
    fn eq(&self, other: &Self) -> bool {
        self.segments == other.segments
    }
}

impl Eq for Path {}

impl std::hash::Hash for Path {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.segments.hash(state);
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.segments.join("."))
    }
}

/// A unit suffix attached to a numeric literal, such as `mm`, `°` or `N/mm^2`.
///
/// The text is stored in canonical form (`*` and `/` separators, `^n` powers);
/// equality compares the canonical text only.
#[derive(Debug, Clone)]
pub struct UnitLiteral {
    text: String,
    factor: f64,
    dimension: Dimension,
}

impl UnitLiteral {
    /// Parses a unit expression with the same rules as a literal suffix
    /// (e.g. `"N*m"`, `"N/mm^2"`, `"m/s²"`, `"°"`).
    pub fn parse(text: &str) -> Result<UnitLiteral, ParseError> {
        crate::parser::parse_unit_literal(text)
    }

    pub(crate) fn from_parts(text: String, factor: f64, dimension: Dimension) -> UnitLiteral {
        UnitLiteral {
            text,
            factor,
            dimension,
        }
    }

    /// Canonical text of the unit.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Multiplicative factor to internal base units.
    pub fn factor(&self) -> f64 {
        self.factor
    }

    /// Dimension of the unit.
    pub fn dimension(&self) -> Dimension {
        self.dimension
    }
}

impl PartialEq for UnitLiteral {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl fmt::Display for UnitLiteral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Built-in constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Constant {
    /// π (dimensionless).
    Pi,
    /// Boolean true, i.e. dimensionless `1`.
    True,
    /// Boolean false, i.e. dimensionless `0`.
    False,
}

impl Constant {
    /// Keyword spelling.
    pub fn name(self) -> &'static str {
        match self {
            Constant::Pi => "pi",
            Constant::True => "true",
            Constant::False => "false",
        }
    }

    /// Looks up a constant by keyword.
    pub fn from_name(name: &str) -> Option<Constant> {
        match name {
            "pi" => Some(Constant::Pi),
            "true" => Some(Constant::True),
            "false" => Some(Constant::False),
            _ => None,
        }
    }

    /// Dimensionless value.
    pub fn value(self) -> f64 {
        match self {
            Constant::Pi => std::f64::consts::PI,
            Constant::True => 1.0,
            Constant::False => 0.0,
        }
    }
}

/// Prefix operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// Arithmetic negation `-x`.
    Neg,
    /// Logical negation `not x` (also written `!x`).
    Not,
}

/// Infix operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `^` (right-associative)
    Pow,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `==` (relative tolerance 1e-9)
    Eq,
    /// `!=`
    Ne,
    /// `and` (also `&&`), short-circuiting
    And,
    /// `or` (also `||`), short-circuiting
    Or,
}

impl BinaryOp {
    /// Canonical spelling.
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Pow => "^",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
        }
    }

    /// Binding power (higher binds tighter).
    pub fn precedence(self) -> u8 {
        match self {
            BinaryOp::Or => PREC_OR,
            BinaryOp::And => PREC_AND,
            BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::Eq
            | BinaryOp::Ne => PREC_CMP,
            BinaryOp::Add | BinaryOp::Sub => PREC_ADD,
            BinaryOp::Mul | BinaryOp::Div => PREC_MUL,
            BinaryOp::Pow => PREC_POW,
        }
    }

    /// Returns `true` for comparison operators.
    pub fn is_comparison(self) -> bool {
        self.precedence() == PREC_CMP
    }
}

const PREC_TERNARY: u8 = 1;
const PREC_OR: u8 = 2;
const PREC_AND: u8 = 3;
const PREC_NOT: u8 = 4;
const PREC_CMP: u8 = 5;
const PREC_ADD: u8 = 6;
const PREC_MUL: u8 = 7;
const PREC_NEG: u8 = 8;
const PREC_POW: u8 = 9;
const PREC_ATOM: u8 = 10;

/// Built-in functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Function {
    /// `sin(angle)`
    Sin,
    /// `cos(angle)`
    Cos,
    /// `tan(angle)`
    Tan,
    /// `asin(x)` → angle
    Asin,
    /// `acos(x)` → angle
    Acos,
    /// `atan(x)` → angle
    Atan,
    /// `atan2(y, x)` → angle
    Atan2,
    /// `sqrt(x)`
    Sqrt,
    /// `abs(x)`
    Abs,
    /// `min(a, b, ...)`
    Min,
    /// `max(a, b, ...)`
    Max,
    /// `round(x)` or `round(x, step)`
    Round,
    /// `floor(x)` or `floor(x, step)`
    Floor,
    /// `ceil(x)` or `ceil(x, step)`
    Ceil,
    /// `clamp(x, lo, hi)`
    Clamp,
    /// `if(cond, a, b)` (short-circuiting)
    If,
    /// `hypot(a, b)` = `sqrt(a^2 + b^2)`
    Hypot,
}

impl Function {
    /// All built-in functions.
    pub const ALL: [Function; 17] = [
        Function::Sin,
        Function::Cos,
        Function::Tan,
        Function::Asin,
        Function::Acos,
        Function::Atan,
        Function::Atan2,
        Function::Sqrt,
        Function::Abs,
        Function::Min,
        Function::Max,
        Function::Round,
        Function::Floor,
        Function::Ceil,
        Function::Clamp,
        Function::If,
        Function::Hypot,
    ];

    /// Name as written in expressions.
    pub fn name(self) -> &'static str {
        match self {
            Function::Sin => "sin",
            Function::Cos => "cos",
            Function::Tan => "tan",
            Function::Asin => "asin",
            Function::Acos => "acos",
            Function::Atan => "atan",
            Function::Atan2 => "atan2",
            Function::Sqrt => "sqrt",
            Function::Abs => "abs",
            Function::Min => "min",
            Function::Max => "max",
            Function::Round => "round",
            Function::Floor => "floor",
            Function::Ceil => "ceil",
            Function::Clamp => "clamp",
            Function::If => "if",
            Function::Hypot => "hypot",
        }
    }

    /// Looks up a function by name.
    pub fn from_name(name: &str) -> Option<Function> {
        Function::ALL.into_iter().find(|f| f.name() == name)
    }

    /// Minimum and maximum (`None` = unbounded) number of arguments.
    pub fn arity(self) -> (usize, Option<usize>) {
        match self {
            Function::Sin
            | Function::Cos
            | Function::Tan
            | Function::Asin
            | Function::Acos
            | Function::Atan
            | Function::Sqrt
            | Function::Abs => (1, Some(1)),
            Function::Atan2 | Function::Hypot => (2, Some(2)),
            Function::Min | Function::Max => (1, None),
            Function::Round | Function::Floor | Function::Ceil => (1, Some(2)),
            Function::Clamp | Function::If => (3, Some(3)),
        }
    }

    /// Returns `true` if `n` arguments are accepted.
    pub fn accepts(self, n: usize) -> bool {
        let (min, max) = self.arity();
        n >= min && max.is_none_or(|m| n <= m)
    }

    /// Human-readable arity, e.g. `"1 or 2"`.
    pub fn arity_text(self) -> String {
        match self.arity() {
            (a, Some(b)) if a == b => a.to_string(),
            (a, Some(b)) if b == a + 1 => format!("{a} or {b}"),
            (a, Some(b)) => format!("{a} to {b}"),
            (a, None) => format!("at least {a}"),
        }
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An expression syntax tree node.
///
/// Every node carries the [`Span`] of the source text it was parsed from.
/// **Equality ignores spans**, so `parse(&e.to_string())? == e` holds for every
/// expression produced by the parser.
#[derive(Debug, Clone)]
pub enum Expr {
    /// A numeric literal with an optional unit, e.g. `12.5 mm`, `45°`, `3`.
    Number {
        /// Value as written (in the literal's unit, not in base units).
        value: f64,
        /// Optional unit suffix.
        unit: Option<UnitLiteral>,
        /// Source location.
        span: Span,
    },
    /// A built-in constant (`pi`, `true`, `false`).
    Constant {
        /// Which constant.
        constant: Constant,
        /// Source location.
        span: Span,
    },
    /// A reference to a parameter or object property, e.g. `Sketch1.width`.
    Ref(Path),
    /// A prefix operation.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        operand: Box<Expr>,
        /// Source location.
        span: Span,
    },
    /// An infix operation.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<Expr>,
        /// Right operand.
        rhs: Box<Expr>,
        /// Source location.
        span: Span,
    },
    /// `cond ? then : otherwise` (short-circuiting).
    Ternary {
        /// Condition (dimensionless; non-zero is true).
        cond: Box<Expr>,
        /// Value when the condition holds.
        then: Box<Expr>,
        /// Value otherwise.
        otherwise: Box<Expr>,
        /// Source location.
        span: Span,
    },
    /// A call to a built-in function.
    Call {
        /// Function.
        function: Function,
        /// Arguments.
        args: Vec<Expr>,
        /// Source location.
        span: Span,
    },
}

impl PartialEq for Expr {
    fn eq(&self, other: &Self) -> bool {
        use Expr::*;
        match (self, other) {
            (
                Number {
                    value: a, unit: ua, ..
                },
                Number {
                    value: b, unit: ub, ..
                },
            ) => a == b && ua == ub,
            (Constant { constant: a, .. }, Constant { constant: b, .. }) => a == b,
            (Ref(a), Ref(b)) => a == b,
            (
                Unary {
                    op: a, operand: x, ..
                },
                Unary {
                    op: b, operand: y, ..
                },
            ) => a == b && x == y,
            (
                Binary {
                    op: a,
                    lhs: l1,
                    rhs: r1,
                    ..
                },
                Binary {
                    op: b,
                    lhs: l2,
                    rhs: r2,
                    ..
                },
            ) => a == b && l1 == l2 && r1 == r2,
            (
                Ternary {
                    cond: c1,
                    then: t1,
                    otherwise: o1,
                    ..
                },
                Ternary {
                    cond: c2,
                    then: t2,
                    otherwise: o2,
                    ..
                },
            ) => c1 == c2 && t1 == t2 && o1 == o2,
            (
                Call {
                    function: a,
                    args: x,
                    ..
                },
                Call {
                    function: b,
                    args: y,
                    ..
                },
            ) => a == b && x == y,
            _ => false,
        }
    }
}

impl Expr {
    /// Source location of this node.
    pub fn span(&self) -> Span {
        match self {
            Expr::Number { span, .. }
            | Expr::Constant { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Ternary { span, .. }
            | Expr::Call { span, .. } => *span,
            Expr::Ref(p) => p.span(),
        }
    }

    /// Direct children of this node, in source order.
    pub fn children(&self) -> Vec<&Expr> {
        match self {
            Expr::Number { .. } | Expr::Constant { .. } | Expr::Ref(_) => Vec::new(),
            Expr::Unary { operand, .. } => vec![operand],
            Expr::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Expr::Ternary {
                cond,
                then,
                otherwise,
                ..
            } => vec![cond, then, otherwise],
            Expr::Call { args, .. } => args.iter().collect(),
        }
    }

    fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Number { .. } | Expr::Constant { .. } | Expr::Ref(_) => Vec::new(),
            Expr::Unary { operand, .. } => vec![operand],
            Expr::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Expr::Ternary {
                cond,
                then,
                otherwise,
                ..
            } => vec![cond, then, otherwise],
            Expr::Call { args, .. } => args.iter_mut().collect(),
        }
    }

    /// Nesting depth of the tree (a leaf has depth 1).
    ///
    /// Computed iteratively, so it is safe on arbitrarily deep trees.
    pub fn depth(&self) -> usize {
        let mut max = 0;
        let mut stack = vec![(self, 1)];
        while let Some((node, d)) = stack.pop() {
            max = max.max(d);
            stack.extend(node.children().into_iter().map(|c| (c, d + 1)));
        }
        max
    }

    /// Calls `f` on every reference path, in source order (duplicates included).
    pub fn visit_references<'a>(&'a self, f: &mut impl FnMut(&'a Path)) {
        if let Expr::Ref(p) = self {
            f(p);
        }
        for c in self.children() {
            c.visit_references(f);
        }
    }

    fn visit_references_mut(&mut self, f: &mut impl FnMut(&mut Path)) {
        if let Expr::Ref(p) = self {
            f(p);
        }
        for c in self.children_mut() {
            c.visit_references_mut(f);
        }
    }

    /// All referenced paths (deduplicated, sorted), e.g. `{"Sketch1.width", "d1"}`.
    ///
    /// Constants such as `pi` are not references.
    pub fn references(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.visit_references(&mut |p| {
            out.insert(p.to_string());
        });
        out
    }

    /// Renames every reference exactly equal to `old` into `new`.
    ///
    /// Returns the number of rewritten references. Both names are validated as paths;
    /// an invalid name yields an error and leaves the tree unchanged.
    pub fn rename_reference(&mut self, old: &str, new: &str) -> Result<usize, ParseError> {
        let old = Path::parse(old)?;
        let new = Path::parse(new)?;
        let mut count = 0;
        self.visit_references_mut(&mut |p| {
            if *p == old {
                p.segments.clone_from(&new.segments);
                count += 1;
            }
        });
        Ok(count)
    }

    /// Renames every reference that starts with the segments of `old_prefix`, e.g.
    /// renaming `Sketch1` to `Profile` rewrites `Sketch1.width` into `Profile.width`
    /// (but leaves `Sketch10.width` alone).
    ///
    /// Returns the number of rewritten references.
    pub fn rename_prefix(
        &mut self,
        old_prefix: &str,
        new_prefix: &str,
    ) -> Result<usize, ParseError> {
        let old = Path::parse(old_prefix)?;
        let new = Path::parse(new_prefix)?;
        let mut count = 0;
        self.visit_references_mut(&mut |p| {
            if p.starts_with(&old) {
                let mut segs = new.segments.clone();
                segs.extend_from_slice(&p.segments[old.segments.len()..]);
                p.segments = segs;
                count += 1;
            }
        });
        Ok(count)
    }

    /// Replaces references by other expressions: `f` is called on every reference path
    /// and returns its replacement (or `None` to keep it), e.g. a literal holding the
    /// current value of a parameter about to be deleted.
    ///
    /// Returns the number of replaced references. Replacements are printed with the
    /// parentheses they need (`a * L` with `L` → `x + 1` prints `a * (x + 1)`).
    pub fn replace_references(&mut self, f: &mut impl FnMut(&Path) -> Option<Expr>) -> usize {
        if let Expr::Ref(p) = self {
            return match f(p) {
                Some(e) => {
                    *self = e;
                    1
                }
                None => 0,
            };
        }
        let mut count = 0;
        for c in self.children_mut() {
            count += c.replace_references(f);
        }
        count
    }

    /// Binding power of this node when printed.
    fn print_precedence(&self) -> u8 {
        match self {
            Expr::Number { value, .. } if value.is_sign_negative() => PREC_NEG,
            Expr::Number { .. } | Expr::Constant { .. } | Expr::Ref(_) | Expr::Call { .. } => {
                PREC_ATOM
            }
            Expr::Unary {
                op: UnaryOp::Neg, ..
            } => PREC_NEG,
            Expr::Unary {
                op: UnaryOp::Not, ..
            } => PREC_NOT,
            Expr::Binary { op, .. } => op.precedence(),
            Expr::Ternary { .. } => PREC_TERNARY,
        }
    }
}

/// Writes `e`, wrapped in parentheses if it binds looser than `min`.
fn write_child(f: &mut fmt::Formatter<'_>, e: &Expr, min: u8) -> fmt::Result {
    if e.print_precedence() < min {
        write!(f, "({e})")
    } else {
        write!(f, "{e}")
    }
}

/// Formats a finite number so that the lexer reads back exactly the same value.
pub(crate) fn format_number(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && !(1e-6..1e15).contains(&a) {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

impl fmt::Display for Expr {
    /// Prints the expression in canonical form with minimal parentheses.
    ///
    /// For trees produced by the parser, re-parsing the output yields an equal tree.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Expr::Number { value, unit, .. } => {
                f.write_str(&format_number(*value))?;
                match unit {
                    Some(u) if u.text().starts_with(['°', '%']) => write!(f, "{u}"),
                    Some(u) => write!(f, " {u}"),
                    None => Ok(()),
                }
            }
            Expr::Constant { constant, .. } => f.write_str(constant.name()),
            Expr::Ref(p) => write!(f, "{p}"),
            Expr::Unary {
                op: UnaryOp::Neg,
                operand,
                ..
            } => {
                f.write_str("-")?;
                write_child(f, operand, PREC_NEG)
            }
            Expr::Unary {
                op: UnaryOp::Not,
                operand,
                ..
            } => {
                f.write_str("not ")?;
                write_child(f, operand, PREC_NOT)
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let p = op.precedence();
                let (lmin, rmin) = match op {
                    BinaryOp::Pow => (PREC_ATOM, PREC_NEG),
                    _ if op.is_comparison() => (p + 1, p + 1),
                    _ => (p, p + 1),
                };
                write_child(f, lhs, lmin)?;
                write!(f, " {} ", op.symbol())?;
                write_child(f, rhs, rmin)
            }
            Expr::Ternary {
                cond,
                then,
                otherwise,
                ..
            } => {
                write_child(f, cond, PREC_OR)?;
                f.write_str(" ? ")?;
                write!(f, "{then}")?;
                f.write_str(" : ")?;
                write_child(f, otherwise, PREC_TERNARY)
            }
            Expr::Call { function, args, .. } => {
                write!(f, "{function}(")?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{a}")?;
                }
                f.write_str(")")
            }
        }
    }
}
