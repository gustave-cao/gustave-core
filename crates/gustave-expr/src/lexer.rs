//! Tokeniser.
//!
//! Identifiers are made of Unicode letters, ASCII digits and `_` (so `µm` and `Ω` are
//! identifiers). `°`, `%`, `²` and `³` are separate tokens that are only meaningful in
//! unit literals.

use crate::error::{ParseError, ParseErrorKind};
use crate::span::Span;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokenKind {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Dot,
    Question,
    Colon,
    Lt,
    Le,
    Gt,
    Ge,
    EqEq,
    NotEq,
    AndAnd,
    OrOr,
    Bang,
    Degree,
    Percent,
    Sup2,
    Sup3,
    Eof,
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            TokenKind::Number(v) => return write!(f, "number `{v}`"),
            TokenKind::Ident(s) => return write!(f, "identifier `{s}`"),
            TokenKind::Plus => "`+`",
            TokenKind::Minus => "`-`",
            TokenKind::Star => "`*`",
            TokenKind::Slash => "`/`",
            TokenKind::Caret => "`^`",
            TokenKind::LParen => "`(`",
            TokenKind::RParen => "`)`",
            TokenKind::Comma => "`,`",
            TokenKind::Dot => "`.`",
            TokenKind::Question => "`?`",
            TokenKind::Colon => "`:`",
            TokenKind::Lt => "`<`",
            TokenKind::Le => "`<=`",
            TokenKind::Gt => "`>`",
            TokenKind::Ge => "`>=`",
            TokenKind::EqEq => "`==`",
            TokenKind::NotEq => "`!=`",
            TokenKind::AndAnd => "`&&`",
            TokenKind::OrOr => "`||`",
            TokenKind::Bang => "`!`",
            TokenKind::Degree => "`°`",
            TokenKind::Percent => "`%`",
            TokenKind::Sup2 => "`²`",
            TokenKind::Sup3 => "`³`",
            TokenKind::Eof => "end of expression",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// Returns `true` if `c` may start an identifier.
pub(crate) fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Returns `true` if `c` may continue an identifier.
pub(crate) fn is_ident_continue(c: char) -> bool {
    c.is_alphabetic() || c.is_ascii_digit() || c == '_'
}

/// Splits `src` into tokens; the last token is always [`TokenKind::Eof`].
pub(crate) fn lex(src: &str) -> Result<Vec<Token>, ParseError> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let Some(c) = src[i..].chars().next() else {
            break;
        };
        let start = i;
        let clen = c.len_utf8();
        if c.is_whitespace() {
            i += clen;
            continue;
        }
        let next_byte = bytes.get(i + 1).copied();
        let next_is_digit = next_byte.is_some_and(|b| b.is_ascii_digit());
        // Virgule décimale en tête (`,5`, lot J, J1, R-1905) : seulement là où une valeur
        // est attendue (début, après un opérateur ou une parenthèse ouvrante) ; ailleurs,
        // elle sépare des arguments (`max(a,5)`).
        let lead_comma = c == ',' && next_is_digit && expects_value(tokens.last());
        if c.is_ascii_digit() || (c == '.' && next_is_digit) || lead_comma {
            i = scan_number(bytes, i);
            let text = &src[start..i];
            let span = Span::new(start, i);
            // Virgule décimale (`12,5`) : même valeur que `12.5`.
            let value: f64 = text.replace(',', ".").parse().map_err(|_| {
                ParseError::new(ParseErrorKind::InvalidNumber(text.to_string()), span)
            })?;
            if !value.is_finite() {
                return Err(ParseError::new(
                    ParseErrorKind::InvalidNumber(text.to_string()),
                    span,
                ));
            }
            tokens.push(Token {
                kind: TokenKind::Number(value),
                span,
            });
            continue;
        }
        if is_ident_start(c) {
            i += clen;
            while let Some(c) = src[i..].chars().next() {
                if !is_ident_continue(c) {
                    break;
                }
                i += c.len_utf8();
            }
            tokens.push(Token {
                kind: TokenKind::Ident(src[start..i].to_string()),
                span: Span::new(start, i),
            });
            continue;
        }
        let two = |b: u8| next_byte == Some(b);
        let (kind, len) = match c {
            '+' => (TokenKind::Plus, 1),
            '-' => (TokenKind::Minus, 1),
            '*' | '·' => (TokenKind::Star, clen),
            '/' => (TokenKind::Slash, 1),
            '^' => (TokenKind::Caret, 1),
            '(' => (TokenKind::LParen, 1),
            ')' => (TokenKind::RParen, 1),
            // `;` sépare aussi les arguments (la virgule entre deux chiffres est décimale).
            ',' | ';' => (TokenKind::Comma, 1),
            '.' => (TokenKind::Dot, 1),
            '?' => (TokenKind::Question, 1),
            ':' => (TokenKind::Colon, 1),
            '<' if two(b'=') => (TokenKind::Le, 2),
            '<' => (TokenKind::Lt, 1),
            '>' if two(b'=') => (TokenKind::Ge, 2),
            '>' => (TokenKind::Gt, 1),
            '=' if two(b'=') => (TokenKind::EqEq, 2),
            '!' if two(b'=') => (TokenKind::NotEq, 2),
            '!' => (TokenKind::Bang, 1),
            '&' if two(b'&') => (TokenKind::AndAnd, 2),
            '|' if two(b'|') => (TokenKind::OrOr, 2),
            '°' => (TokenKind::Degree, clen),
            '%' => (TokenKind::Percent, 1),
            '²' => (TokenKind::Sup2, clen),
            '³' => (TokenKind::Sup3, clen),
            _ => {
                return Err(ParseError::new(
                    ParseErrorKind::UnexpectedChar(c),
                    Span::new(start, start + clen),
                ));
            }
        };
        i += len;
        tokens.push(Token {
            kind,
            span: Span::new(start, i),
        });
    }
    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span::new(src.len(), src.len()),
    });
    Ok(tokens)
}

/// `true` when a value (operand) is expected after `last`: at the start, after an
/// operator, an opening parenthesis or an argument separator.
fn expects_value(last: Option<&Token>) -> bool {
    !matches!(
        last.map(|t| &t.kind),
        Some(
            TokenKind::Number(_)
                | TokenKind::Ident(_)
                | TokenKind::RParen
                | TokenKind::Degree
                | TokenKind::Percent
                | TokenKind::Sup2
                | TokenKind::Sup3
        )
    )
}

/// Scans `digits [('.'|',') digits] [('e'|'E') ['+'|'-'] digits]` (or `'.' digits ...`).
///
/// A comma directly between two digits of a number is a decimal comma (`12,5`); a comma
/// anywhere else separates function arguments.
fn scan_number(b: &[u8], mut i: usize) -> usize {
    let digit = |j: usize| b.get(j).is_some_and(|c| c.is_ascii_digit());
    // Virgule en tête : décimale (l'appelant l'a vérifié).
    let had_int = digit(i) || b.get(i) == Some(&b',');
    while digit(i) {
        i += 1;
    }
    let sep = match b.get(i) {
        Some(b'.') => true,
        Some(b',') => had_int,
        _ => false,
    };
    if sep && digit(i + 1) {
        i += 1;
        while digit(i) {
            i += 1;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if digit(j) {
            while digit(j) {
                j += 1;
            }
            i = j;
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<TokenKind> {
        lex(s).expect("lex").into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(kinds("12.5"), vec![TokenKind::Number(12.5), TokenKind::Eof]);
        assert_eq!(kinds(".5"), vec![TokenKind::Number(0.5), TokenKind::Eof]);
        assert_eq!(
            kinds("2e3"),
            vec![TokenKind::Number(2000.0), TokenKind::Eof]
        );
        assert_eq!(
            kinds("1.5E-1"),
            vec![TokenKind::Number(0.15), TokenKind::Eof]
        );
        assert_eq!(
            kinds("2em"),
            vec![
                TokenKind::Number(2.0),
                TokenKind::Ident("em".into()),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("1."),
            vec![TokenKind::Number(1.0), TokenKind::Dot, TokenKind::Eof]
        );
        assert!(lex("1e999").is_err());
    }

    #[test]
    fn decimal_comma() {
        assert_eq!(kinds("12,5"), vec![TokenKind::Number(12.5), TokenKind::Eof]);
        // Lot J, J1 (R-1905) : en tête de valeur, comme le point.
        assert_eq!(kinds(",5"), vec![TokenKind::Number(0.5), TokenKind::Eof]);
        assert_eq!(
            kinds("2*,5"),
            vec![
                TokenKind::Number(2.0),
                TokenKind::Star,
                TokenKind::Number(0.5),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("a,5"),
            vec![
                TokenKind::Ident("a".into()),
                TokenKind::Comma,
                TokenKind::Number(5.0),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("1,5e3"),
            vec![TokenKind::Number(1500.0), TokenKind::Eof]
        );
        // Une virgule suivie d'une espace, ou après un nom, sépare des arguments.
        assert_eq!(
            kinds("1, 5"),
            vec![
                TokenKind::Number(1.0),
                TokenKind::Comma,
                TokenKind::Number(5.0),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("a,5"),
            vec![
                TokenKind::Ident("a".into()),
                TokenKind::Comma,
                TokenKind::Number(5.0),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("1;5"),
            vec![
                TokenKind::Number(1.0),
                TokenKind::Comma,
                TokenKind::Number(5.0),
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("1,"),
            vec![TokenKind::Number(1.0), TokenKind::Comma, TokenKind::Eof]
        );
    }

    #[test]
    fn identifiers_and_symbols() {
        assert_eq!(
            kinds("µm Ω_2 45° 3%"),
            vec![
                TokenKind::Ident("µm".into()),
                TokenKind::Ident("Ω_2".into()),
                TokenKind::Number(45.0),
                TokenKind::Degree,
                TokenKind::Number(3.0),
                TokenKind::Percent,
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("m²"),
            vec![
                TokenKind::Ident("m".into()),
                TokenKind::Sup2,
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("<= >= == != && || ! < >"),
            vec![
                TokenKind::Le,
                TokenKind::Ge,
                TokenKind::EqEq,
                TokenKind::NotEq,
                TokenKind::AndAnd,
                TokenKind::OrOr,
                TokenKind::Bang,
                TokenKind::Lt,
                TokenKind::Gt,
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn spans_are_byte_offsets() {
        let t = lex("a + 45°").expect("lex");
        assert_eq!(t[2].span, Span::new(4, 6));
        assert_eq!(t[3].span, Span::new(6, 8));
        assert_eq!(t[4].span, Span::new(8, 8));
    }

    #[test]
    fn bad_chars() {
        let e = lex("1 # 2").expect_err("bad");
        assert_eq!(e.kind, ParseErrorKind::UnexpectedChar('#'));
        assert_eq!(e.span, Span::new(2, 3));
        assert!(lex("a = b").is_err());
        assert!(lex("a & b").is_err());
    }
}
