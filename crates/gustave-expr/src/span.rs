//! Source locations and diagnostic rendering.

use std::fmt;

/// A half-open byte range `start..end` into the expression source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    /// Byte offset of the first character.
    pub start: usize,
    /// Byte offset one past the last character.
    pub end: usize,
}

impl Span {
    /// Creates a span.
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Smallest span covering both `self` and `other`.
    pub fn to(self, other: Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }

    /// Length in bytes.
    pub const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` for an empty span.
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The text covered by the span, if it is a valid range of `source`.
    pub fn slice<'a>(&self, source: &'a str) -> Option<&'a str> {
        source.get(self.start..self.end)
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// Renders a one-line diagnostic with a caret underline, e.g.
///
/// ```text
/// error: incompatible dimensions in `+`: mm vs rad
///   | 10 mm + 45 deg
///   | ^^^^^^^^^^^^^^
/// ```
///
/// Never panics, even if `span` does not match `source`.
pub fn render_diagnostic(source: &str, span: Span, message: &str) -> String {
    // Only the line containing the span start is shown.
    let start = span.start.min(source.len());
    let start = floor_char_boundary(source, start);
    let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[start..]
        .find('\n')
        .map_or(source.len(), |i| start + i);
    let line = &source[line_start..line_end];
    let end = floor_char_boundary(source, span.end.clamp(start, line_end));
    let col = source[line_start..start].chars().count();
    let width = source[start..end].chars().count().max(1);
    format!(
        "error: {message}\n  | {line}\n  | {}{}",
        " ".repeat(col),
        "^".repeat(width)
    )
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_simple() {
        let r = render_diagnostic("1 + x", Span::new(4, 5), "unknown `x`");
        assert_eq!(r, "error: unknown `x`\n  | 1 + x\n  |     ^");
    }

    #[test]
    fn render_never_panics() {
        let src = "45° + é\nsecond";
        for s in 0..20 {
            for e in 0..20 {
                let _ = render_diagnostic(src, Span::new(s, e), "m");
            }
        }
    }

    #[test]
    fn span_ops() {
        let a = Span::new(2, 4);
        assert_eq!(a.to(Span::new(6, 9)), Span::new(2, 9));
        assert_eq!(a.len(), 2);
        assert!(!a.is_empty());
        assert_eq!(a.slice("abcdef"), Some("cd"));
        assert_eq!(a.to_string(), "2..4");
    }
}
