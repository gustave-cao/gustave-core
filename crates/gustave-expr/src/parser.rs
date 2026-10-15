//! Recursive-descent parser.
//!
//! Grammar, from loosest to tightest binding:
//!
//! ```text
//! ternary    := or ('?' ternary ':' ternary)?
//! or         := and (('or' | '||') and)*
//! and        := not (('and' | '&&') not)*
//! not        := ('not' | '!') not | comparison
//! comparison := additive (('<' | '<=' | '>' | '>=' | '==' | '!=') additive)?
//! additive   := term (('+' | '-') term)*
//! term       := unary (('*' | '/') unary)*
//! unary      := ('-' | '+') unary | power
//! power      := primary ('^' unary)?
//! primary    := number unit? | constant | path | call | '(' ternary ')'
//! ```
//!
//! A unit suffix is only recognised directly after a numeric literal, and only if the
//! following identifier (or `°` / `%`) is a known unit. Compound units (`N*m`,
//! `N/mm^2`, `m/s²`) must be written **without spaces** around `*`, `/` and `^`:
//! `2 mm * 3` is `(2 mm) * 3`, while `3 N*m` is a torque literal.

use crate::ast::{BinaryOp, Constant, Expr, Function, Path, UnaryOp, UnitLiteral, is_reserved};
use crate::error::{ParseError, ParseErrorKind};
use crate::lexer::{Token, TokenKind, lex};
use crate::span::Span;
use gustave_units::{Dimension, lookup_unit};

/// Maximum accepted source length in bytes.
pub const MAX_SOURCE_LEN: usize = 8 * 1024;
/// Maximum nesting of parentheses, prefix operators and ternaries while parsing.
pub const MAX_NESTING: usize = 64;
/// Maximum depth of the resulting syntax tree.
pub const MAX_DEPTH: usize = 256;

/// Parses an expression such as `d1 * 2 + 5 mm`.
///
/// Never panics; malformed input yields a [`ParseError`] with the offending span.
pub fn parse(source: &str) -> Result<Expr, ParseError> {
    let mut p = Parser::new(source)?;
    if p.peek().kind == TokenKind::Eof {
        return Err(ParseError::new(
            ParseErrorKind::Empty,
            Span::new(0, source.len()),
        ));
    }
    let e = p.ternary()?;
    p.expect_eof("an operator or end of expression")?;
    if e.depth() > MAX_DEPTH {
        return Err(ParseError::new(
            ParseErrorKind::TooDeep(MAX_DEPTH),
            e.span(),
        ));
    }
    Ok(e)
}

/// Parses and validates a dotted path.
pub(crate) fn parse_path(source: &str) -> Result<Path, ParseError> {
    let mut p = Parser::new(source)?;
    let tok = p.peek().clone();
    let TokenKind::Ident(name) = &tok.kind else {
        return Err(p.unexpected("a name"));
    };
    if is_reserved(name) {
        return Err(ParseError::new(
            ParseErrorKind::ReservedWord(name.clone()),
            tok.span,
        ));
    }
    p.bump();
    let path = p.path_rest(name.clone(), tok.span)?;
    p.expect_eof("`.` or end of name")?;
    Ok(path)
}

/// Parses a standalone unit expression such as `N/mm^2`.
pub(crate) fn parse_unit_literal(source: &str) -> Result<UnitLiteral, ParseError> {
    let mut p = Parser::new(source)?;
    let tok = p.peek().clone();
    if !p.is_unit_start(0) {
        return Err(match tok.kind {
            TokenKind::Ident(name) => ParseError::new(ParseErrorKind::UnknownUnit(name), tok.span),
            _ => p.unexpected("a unit"),
        });
    }
    let unit = p.unit_suffix()?;
    p.expect_eof("end of unit")?;
    Ok(unit)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    nesting: usize,
}

impl Parser {
    fn new(source: &str) -> Result<Parser, ParseError> {
        if source.len() > MAX_SOURCE_LEN {
            return Err(ParseError::new(
                ParseErrorKind::TooLong(MAX_SOURCE_LEN),
                Span::new(0, source.len()),
            ));
        }
        Ok(Parser {
            tokens: lex(source)?,
            pos: 0,
            nesting: 0,
        })
    }

    fn peek(&self) -> &Token {
        self.peek_at(0)
    }

    /// Token `n` positions ahead (the final `Eof` token is repeated).
    fn peek_at(&self, n: usize) -> &Token {
        let i = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[i]
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn prev_end(&self) -> usize {
        if self.pos == 0 {
            0
        } else {
            self.tokens[self.pos - 1].span.end
        }
    }

    fn is_ident(&self, word: &str) -> bool {
        matches!(&self.peek().kind, TokenKind::Ident(s) if s == word)
    }

    fn unexpected(&self, expected: &str) -> ParseError {
        let tok = self.peek();
        let kind = if tok.kind == TokenKind::Eof {
            ParseErrorKind::UnexpectedEnd {
                expected: expected.to_string(),
            }
        } else {
            ParseErrorKind::UnexpectedToken {
                found: tok.kind.to_string(),
                expected: expected.to_string(),
            }
        };
        ParseError::new(kind, tok.span)
    }

    fn expect(&mut self, kind: TokenKind, expected: &str) -> Result<Token, ParseError> {
        if self.peek().kind == kind {
            Ok(self.bump())
        } else {
            Err(self.unexpected(expected))
        }
    }

    fn expect_eof(&self, expected: &str) -> Result<(), ParseError> {
        if self.peek().kind == TokenKind::Eof {
            Ok(())
        } else {
            Err(self.unexpected(expected))
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.nesting += 1;
        if self.nesting > MAX_NESTING {
            return Err(ParseError::new(
                ParseErrorKind::TooDeep(MAX_NESTING),
                self.peek().span,
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.nesting = self.nesting.saturating_sub(1);
    }

    fn ternary(&mut self) -> Result<Expr, ParseError> {
        self.enter()?;
        let cond = self.or()?;
        let result = if self.peek().kind == TokenKind::Question {
            self.bump();
            let then = self.ternary()?;
            self.expect(TokenKind::Colon, "`:` of the conditional expression")?;
            let otherwise = self.ternary()?;
            let span = cond.span().to(otherwise.span());
            Expr::Ternary {
                cond: Box::new(cond),
                then: Box::new(then),
                otherwise: Box::new(otherwise),
                span,
            }
        } else {
            cond
        };
        self.leave();
        Ok(result)
    }

    fn binary(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
        let span = lhs.span().to(rhs.span());
        Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            span,
        }
    }

    fn or(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.and()?;
        while self.is_ident("or") || self.peek().kind == TokenKind::OrOr {
            self.bump();
            let rhs = self.and()?;
            lhs = Self::binary(BinaryOp::Or, lhs, rhs);
        }
        Ok(lhs)
    }

    fn and(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.not()?;
        while self.is_ident("and") || self.peek().kind == TokenKind::AndAnd {
            self.bump();
            let rhs = self.not()?;
            lhs = Self::binary(BinaryOp::And, lhs, rhs);
        }
        Ok(lhs)
    }

    fn not(&mut self) -> Result<Expr, ParseError> {
        if self.is_ident("not") || self.peek().kind == TokenKind::Bang {
            let op = self.bump();
            self.enter()?;
            let operand = self.not()?;
            self.leave();
            let span = op.span.to(operand.span());
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                operand: Box::new(operand),
                span,
            });
        }
        self.comparison()
    }

    fn comparison_op(&self) -> Option<BinaryOp> {
        Some(match self.peek().kind {
            TokenKind::Lt => BinaryOp::Lt,
            TokenKind::Le => BinaryOp::Le,
            TokenKind::Gt => BinaryOp::Gt,
            TokenKind::Ge => BinaryOp::Ge,
            TokenKind::EqEq => BinaryOp::Eq,
            TokenKind::NotEq => BinaryOp::Ne,
            _ => return None,
        })
    }

    fn comparison(&mut self) -> Result<Expr, ParseError> {
        let lhs = self.additive()?;
        let Some(op) = self.comparison_op() else {
            return Ok(lhs);
        };
        self.bump();
        let rhs = self.additive()?;
        if self.comparison_op().is_some() {
            return Err(ParseError::new(
                ParseErrorKind::ChainedComparison,
                self.peek().span,
            ));
        }
        Ok(Self::binary(op, lhs, rhs))
    }

    fn additive(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.term()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.term()?;
            lhs = Self::binary(op, lhs, rhs);
        }
    }

    fn term(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.unary()?;
            lhs = Self::binary(op, lhs, rhs);
        }
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        let kind = self.peek().kind.clone();
        if matches!(kind, TokenKind::Minus | TokenKind::Plus) {
            let op = self.bump();
            self.enter()?;
            let operand = self.unary()?;
            self.leave();
            if kind == TokenKind::Plus {
                return Ok(operand);
            }
            let span = op.span.to(operand.span());
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                operand: Box::new(operand),
                span,
            });
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, ParseError> {
        let base = self.primary()?;
        if self.peek().kind != TokenKind::Caret {
            return Ok(base);
        }
        self.bump();
        self.enter()?;
        let exponent = self.unary()?;
        self.leave();
        Ok(Self::binary(BinaryOp::Pow, base, exponent))
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Number(value) => {
                self.bump();
                let mut span = tok.span;
                let unit = if self.is_unit_start(0) {
                    let u = self.unit_suffix()?;
                    span = span.to(Span::new(span.start, self.prev_end()));
                    Some(u)
                } else if let TokenKind::Ident(name) = &self.peek().kind {
                    if self.peek().span.start == tok.span.end {
                        // `5mmm`, `2x`: an identifier glued to a number must be a unit.
                        return Err(ParseError::new(
                            ParseErrorKind::UnknownUnit(name.clone()),
                            self.peek().span,
                        ));
                    }
                    None
                } else {
                    None
                };
                Ok(Expr::Number { value, unit, span })
            }
            TokenKind::Ident(name) => {
                if let Some(constant) = Constant::from_name(&name) {
                    self.bump();
                    return Ok(Expr::Constant {
                        constant,
                        span: tok.span,
                    });
                }
                if is_reserved(&name) {
                    return Err(self.unexpected("an operand"));
                }
                self.bump();
                if self.peek().kind == TokenKind::LParen {
                    return self.call(name, tok.span);
                }
                Ok(Expr::Ref(self.path_rest(name, tok.span)?))
            }
            TokenKind::LParen => {
                self.bump();
                let e = self.ternary()?;
                self.expect(TokenKind::RParen, "`)`")?;
                Ok(e)
            }
            _ => Err(self.unexpected("an operand")),
        }
    }

    /// Parses `('.' ident)*` after the first segment of a path.
    fn path_rest(&mut self, first: String, first_span: Span) -> Result<Path, ParseError> {
        let mut segments = vec![first];
        let mut span = first_span;
        while self.peek().kind == TokenKind::Dot {
            self.bump();
            let tok = self.peek().clone();
            let TokenKind::Ident(seg) = tok.kind else {
                return Err(self.unexpected("a name after `.`"));
            };
            self.bump();
            segments.push(seg);
            span = span.to(tok.span);
        }
        Ok(Path::from_parts(segments, span))
    }

    fn call(&mut self, name: String, name_span: Span) -> Result<Expr, ParseError> {
        let function = Function::from_name(&name).ok_or_else(|| {
            ParseError::new(ParseErrorKind::UnknownFunction(name.clone()), name_span)
        })?;
        self.bump(); // '('
        let mut args = Vec::new();
        if self.peek().kind != TokenKind::RParen {
            loop {
                args.push(self.ternary()?);
                if self.peek().kind == TokenKind::Comma {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        let close = self.expect(TokenKind::RParen, "`,` or `)`")?;
        let span = name_span.to(close.span);
        if !function.accepts(args.len()) {
            return Err(ParseError::new(
                ParseErrorKind::WrongArity {
                    name,
                    expected: function.arity_text(),
                    found: args.len(),
                },
                span,
            ));
        }
        Ok(Expr::Call {
            function,
            args,
            span,
        })
    }

    /// Is the token `n` ahead a unit symbol (`°`, `%` or a known unit identifier)?
    fn is_unit_start(&self, n: usize) -> bool {
        match &self.peek_at(n).kind {
            TokenKind::Degree | TokenKind::Percent => true,
            TokenKind::Ident(name) => lookup_unit(name).is_some(),
            _ => false,
        }
    }

    /// Is the token `n` ahead glued to the token before it (no whitespace)?
    fn adjacent(&self, n: usize) -> bool {
        let prev_end = if n == 0 {
            self.prev_end()
        } else {
            self.peek_at(n - 1).span.end
        };
        self.peek_at(n).span.start == prev_end
    }

    /// Parses a unit suffix; the current token must satisfy [`Self::is_unit_start`].
    fn unit_suffix(&mut self) -> Result<UnitLiteral, ParseError> {
        let start = self.peek().span.start;
        let mut text = String::new();
        let mut factor = 1.0_f64;
        let mut dimension = Dimension::NONE;
        let mut divide = false;
        loop {
            let tok = self.bump();
            let symbol = match &tok.kind {
                TokenKind::Degree => "°".to_string(),
                TokenKind::Percent => "%".to_string(),
                TokenKind::Ident(s) => s.clone(),
                _ => {
                    return Err(ParseError::new(
                        ParseErrorKind::UnknownUnit(tok.kind.to_string()),
                        tok.span,
                    ));
                }
            };
            let unit = lookup_unit(&symbol).ok_or_else(|| {
                ParseError::new(ParseErrorKind::UnknownUnit(symbol.clone()), tok.span)
            })?;
            let power = self.unit_power();
            text.push_str(&symbol);
            if power != 1 {
                text.push('^');
                text.push_str(&power.to_string());
            }
            let signed = if divide {
                -i32::from(power)
            } else {
                i32::from(power)
            };
            factor *= unit.factor.powi(signed);
            let scaled = crate::dim::powi(unit.dimension, signed);
            dimension = match scaled.and_then(|d| crate::dim::mul(dimension, d)) {
                Some(d) => d,
                None => {
                    let span = Span::new(start, self.prev_end());
                    return Err(ParseError::new(ParseErrorKind::UnitOutOfRange(text), span));
                }
            };
            // Continue with `*unit` or `/unit`, glued on both sides.
            let op = match self.peek().kind {
                TokenKind::Star => '*',
                TokenKind::Slash => '/',
                _ => break,
            };
            if !(self.adjacent(0) && self.adjacent(1) && self.is_unit_start(1)) {
                break;
            }
            self.bump();
            text.push(op);
            divide = op == '/';
        }
        if !factor.is_finite() || factor == 0.0 {
            let span = Span::new(start, self.prev_end());
            return Err(ParseError::new(ParseErrorKind::UnitOutOfRange(text), span));
        }
        Ok(UnitLiteral::from_parts(text, factor, dimension))
    }

    /// Parses an optional glued power after a unit symbol: `²`, `³`, `^n` or `^-n`.
    fn unit_power(&mut self) -> i8 {
        if !self.adjacent(0) {
            return 1;
        }
        match self.peek().kind {
            TokenKind::Sup2 => {
                self.bump();
                return 2;
            }
            TokenKind::Sup3 => {
                self.bump();
                return 3;
            }
            TokenKind::Caret => {}
            _ => return 1,
        }
        let (negative, num_at) = if self.peek_at(1).kind == TokenKind::Minus {
            (true, 2)
        } else {
            (false, 1)
        };
        if !(1..=num_at).all(|n| self.adjacent(n)) {
            return 1;
        }
        let TokenKind::Number(v) = self.peek_at(num_at).kind else {
            return 1;
        };
        if v.fract() != 0.0 || v > 127.0 {
            return 1;
        }
        // `v` is an integer in 0..=127, so the cast is exact.
        let n = v as i8;
        for _ in 0..=num_at {
            self.bump();
        }
        if negative { -n } else { n }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Expr {
        parse(s).unwrap_or_else(|e| panic!("parse `{s}`: {e}"))
    }

    fn err(s: &str) -> ParseErrorKind {
        parse(s).expect_err(s).kind
    }

    #[test]
    fn precedence() {
        assert_eq!(p("1 + 2 * 3").to_string(), "1 + 2 * 3");
        assert_eq!(p("(1 + 2) * 3").to_string(), "(1 + 2) * 3");
        assert_eq!(p("1 - 2 - 3"), p("(1 - 2) - 3"));
        assert_ne!(p("1 - 2 - 3"), p("1 - (2 - 3)"));
        assert_eq!(p("2 ^ 3 ^ 2"), p("2 ^ (3 ^ 2)"));
        assert_eq!(p("-2 ^ 2"), p("-(2 ^ 2)"));
        assert_eq!(p("2 ^ -1").to_string(), "2 ^ -1");
        assert_eq!(p("a < b and c or d"), p("((a < b) and c) or d"));
        assert_eq!(p("not a == b"), p("not (a == b)"));
        assert_eq!(p("a ? b : c ? d : e"), p("a ? b : (c ? d : e)"));
        assert_eq!(p("a || b && !c"), p("a or (b and not c)"));
        assert_eq!(p("+x"), p("x"));
    }

    #[test]
    fn units_bind_to_literals() {
        let e = p("2 mm * 3");
        let Expr::Binary {
            op: BinaryOp::Mul,
            lhs,
            ..
        } = &e
        else {
            panic!("{e:?}")
        };
        assert!(matches!(&**lhs, Expr::Number { unit: Some(u), .. } if u.text() == "mm"));

        let e = p("3 N*m");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "N*m"));
        let e = p("2 N/mm^2");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "N/mm^2"));
        let e = p("9.81 m/s²");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "m/s^2"));
        let e = p("45°");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "°"));
        let e = p("1in");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "in"));
        let e = p("2 mm^-1");
        assert!(matches!(&e, Expr::Number { unit: Some(u), .. } if u.text() == "mm^-1"));

        // Spaces around `*`, `/` or `^` end the unit.
        assert!(matches!(
            p("10mm / 2"),
            Expr::Binary {
                op: BinaryOp::Div,
                ..
            }
        ));
        assert!(matches!(
            p("2 mm ^ 2"),
            Expr::Binary {
                op: BinaryOp::Pow,
                ..
            }
        ));
        assert!(matches!(
            p("10 mm*d1"),
            Expr::Binary {
                op: BinaryOp::Mul,
                ..
            }
        ));
        // A unit name not after a number is a reference.
        assert_eq!(
            p("2 * mm").references().into_iter().collect::<Vec<_>>(),
            ["mm"]
        );
    }

    #[test]
    fn references_and_calls() {
        let e = p("Sketch1.width * 2 + d1 - Bolt.length + sin(30 deg) * pi");
        let refs: Vec<_> = e.references().into_iter().collect();
        assert_eq!(refs, ["Bolt.length", "Sketch1.width", "d1"]);
        assert!(matches!(
            p("max(1, 2, 3)"),
            Expr::Call {
                function: Function::Max,
                ..
            }
        ));
        assert!(matches!(
            p("round (x, 0.5 mm)"),
            Expr::Call {
                function: Function::Round,
                ..
            }
        ));
    }

    #[test]
    fn errors() {
        assert_eq!(err(""), ParseErrorKind::Empty);
        assert_eq!(err("   "), ParseErrorKind::Empty);
        assert_eq!(err("foo(1)"), ParseErrorKind::UnknownFunction("foo".into()));
        assert!(matches!(
            err("sin(1, 2)"),
            ParseErrorKind::WrongArity { found: 2, .. }
        ));
        assert!(matches!(
            err("min()"),
            ParseErrorKind::WrongArity { found: 0, .. }
        ));
        assert_eq!(err("1 < 2 < 3"), ParseErrorKind::ChainedComparison);
        assert_eq!(err("5mmm"), ParseErrorKind::UnknownUnit("mmm".into()));
        assert!(matches!(err("2 x"), ParseErrorKind::UnexpectedToken { .. }));
        assert!(matches!(
            err("(1 + 2"),
            ParseErrorKind::UnexpectedEnd { .. }
        ));
        assert!(matches!(err("1 +"), ParseErrorKind::UnexpectedEnd { .. }));
        assert!(matches!(err("a ? b"), ParseErrorKind::UnexpectedEnd { .. }));
        assert!(matches!(err("a."), ParseErrorKind::UnexpectedEnd { .. }));
        assert!(matches!(err("and"), ParseErrorKind::UnexpectedToken { .. }));
        assert!(matches!(err("f(1,)"), ParseErrorKind::UnknownFunction(_)));
        assert!(matches!(
            err("max(1,)"),
            ParseErrorKind::UnexpectedToken { .. }
        ));
        // Out-of-range unit powers are not part of the unit: `(1 mm) ^ 200`.
        assert!(matches!(
            p("1 mm^200"),
            Expr::Binary {
                op: BinaryOp::Pow,
                ..
            }
        ));
        assert!(matches!(
            err("1 mm^100*km^100"),
            ParseErrorKind::UnitOutOfRange(_)
        ));
        let e = parse("1 + foo(2)").expect_err("unknown");
        assert_eq!(e.span, Span::new(4, 7));
    }

    #[test]
    fn limits() {
        let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert!(matches!(err(&deep), ParseErrorKind::TooDeep(_)));
        let neg = format!("{}1", "-".repeat(500));
        assert!(matches!(err(&neg), ParseErrorKind::TooDeep(_)));
        let long_sum = vec!["1"; 1000].join("+");
        assert!(matches!(err(&long_sum), ParseErrorKind::TooDeep(_)));
        let ok_sum = vec!["1"; 250].join("+");
        let e = parse(&ok_sum).expect("within depth limit");
        assert_eq!(e.evaluate(&()).expect("eval").base_value(), 250.0);
        let ok_nest = format!("{}x{}", "(-".repeat(30), ")".repeat(30));
        assert!(parse(&ok_nest).is_ok());
        let ok_parens = format!("{}1{}", "(".repeat(60), ")".repeat(60));
        assert!(parse(&ok_parens).is_ok());
        let huge = "1".repeat(MAX_SOURCE_LEN + 1);
        assert!(matches!(err(&huge), ParseErrorKind::TooLong(_)));
    }

    #[test]
    fn paths_and_units_standalone() {
        let path = Path::parse("Sketch1.width").expect("valid");
        assert_eq!(path.segments(), ["Sketch1", "width"]);
        assert!(Path::parse("pi").is_err());
        assert!(Path::parse("a.").is_err());
        assert!(Path::parse("1a").is_err());
        assert!(Path::parse("a b").is_err());
        let u = UnitLiteral::parse("kg*m/s^2").expect("valid");
        assert_eq!(u.dimension(), Dimension::FORCE);
        assert!(UnitLiteral::parse("furlong").is_err());
        assert!(UnitLiteral::parse("N * m").is_err());
    }
}
