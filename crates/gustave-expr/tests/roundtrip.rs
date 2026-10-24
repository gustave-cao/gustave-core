//! Pretty-printer round-trip, renaming and robustness (property) tests.

use gustave_expr::{
    BinaryOp, Constant, Expr, Function, Path, Span, UnaryOp, UnitLiteral, eval_str, parse,
};
use proptest::prelude::*;

fn p(s: &str) -> Expr {
    parse(s).unwrap_or_else(|e| panic!("parse `{s}`: {e}"))
}

fn assert_roundtrip(src: &str) {
    let e = p(src);
    let printed = e.to_string();
    let back =
        parse(&printed).unwrap_or_else(|err| panic!("reparse `{printed}` (from `{src}`): {err}"));
    assert_eq!(back, e, "`{src}` printed as `{printed}`");
    // Printing is canonical: a second round gives the same text.
    assert_eq!(back.to_string(), printed);
}

#[test]
fn roundtrip_examples() {
    for src in [
        "d1 * 2 + 5 mm",
        "1 - (2 - 3)",
        "(1 - 2) - 3",
        "2 ^ 3 ^ 2",
        "(2 ^ 3) ^ 2",
        "-2 ^ 2",
        "(-2) ^ 2",
        "2 ^ -x",
        "a * -b",
        "--x",
        "- -x",
        "-(a + b)",
        "a / (b * c)",
        "a / b * c",
        "not a < b",
        "(not a) < b",
        "not (a and b)",
        "a + (not b)",
        "a and b or c and d",
        "a and (b or c)",
        "(a < b) == (c < d)",
        "a ? b : c ? d : e",
        "(a ? b : c) ? d : e",
        "a ? (b ? c : d) : e",
        "(a ? b : c) + 1",
        "45°",
        "45 °",
        "50%",
        "3 N*m",
        "2 N/mm^2",
        "9.81 m/s²",
        "2 mm^-1",
        "2 mm ^ 2",
        "(2 mm) ^ 2",
        "1in + 1 ft",
        "2 * mm",
        "x * s",
        "Sketch1.width / 2 + Bolt.length",
        "sin(30 deg) + cos(pi / 3) * tan(x)",
        "atan2(y, x)",
        "round(x, 0.5 mm) + floor(y) + ceil(z, 1 deg)",
        "min(a, b, c) - max(1 mm, d)",
        "clamp(x, 0 mm, 10 mm)",
        "if(a > b, a, b)",
        "true or false",
        "1e300 * 1e-300 + 1.5e-7 + 0.000001 + 123456789012345.6",
        "0.1 + .5",
        "a || b && !c",
        "a != b",
        "1 mm <= 2 mm",
        "hypot(3 mm, 4 mm)",
        "µm_value * 2 µm",
    ] {
        assert_roundtrip(src);
    }
}

#[test]
fn display_is_canonical() {
    assert_eq!(p("a||b&&!c").to_string(), "a or b and not c");
    assert_eq!(p("((1+2))*3").to_string(), "(1 + 2) * 3");
    assert_eq!(p("2·mm").to_string(), "2 * mm");
    assert_eq!(p("9.81 m/s²").to_string(), "9.81 m/s^2");
    assert_eq!(p("45 °").to_string(), "45°");
    assert_eq!(p("max( a ,b )").to_string(), "max(a, b)");
}

#[test]
fn equality_ignores_spans() {
    assert_eq!(p("a+1"), p("  a   +   1 "));
    assert_ne!(p("a + 1"), p("a + 2"));
    assert_ne!(p("1 mm"), p("1 in"));
    assert_ne!(p("1 mm"), p("1"));
}

#[test]
fn rename_reference_rewrites_ast() {
    let mut e = p("d1 * 2 + Sketch1.width - d1 / d10 + d1.x");
    assert_eq!(e.rename_reference("d1", "length").expect("valid"), 2);
    assert_eq!(
        e.to_string(),
        "length * 2 + Sketch1.width - length / d10 + d1.x"
    );
    assert!(e.references().contains("length"));
    assert!(!e.references().contains("d1"));

    assert_eq!(
        e.rename_reference("Sketch1.width", "Profile.w")
            .expect("valid"),
        1
    );
    assert!(e.references().contains("Profile.w"));
    assert_eq!(e.rename_reference("nothing", "else").expect("valid"), 0);

    // Invalid names are rejected and the tree is unchanged.
    let before = e.clone();
    assert!(e.rename_reference("length", "pi").is_err());
    assert!(e.rename_reference("length", "a b").is_err());
    assert!(e.rename_reference("length", "1x").is_err());
    assert_eq!(e, before);

    // The renamed tree still round-trips.
    assert_eq!(p(&e.to_string()), e);
}

#[test]
fn rename_prefix_rewrites_object_paths() {
    let mut e = p("Sketch1.width + Sketch1.height * Sketch10.width + Sketch1");
    assert_eq!(e.rename_prefix("Sketch1", "Profile").expect("valid"), 3);
    assert_eq!(
        e.to_string(),
        "Profile.width + Profile.height * Sketch10.width + Profile"
    );
    let mut e = p("A.b.c + A.b");
    assert_eq!(e.rename_prefix("A.b", "Z").expect("valid"), 2);
    assert_eq!(e.to_string(), "Z.c + Z");
}

#[test]
fn replace_references_inlines_values() {
    let mut e = p("a * L + L.value / 2");
    let n = e.replace_references(&mut |path| (path.segments()[0] == "L").then(|| p("(x + 1)")));
    assert_eq!(n, 2);
    assert_eq!(e.to_string(), "a * (x + 1) + (x + 1) / 2");
    let mut v = p("-L");
    v.replace_references(&mut |_| Some(p("-12.5 mm")));
    assert_eq!(p(&v.to_string()), v, "{v}");
}

#[test]
fn references_skip_constants_and_functions() {
    let e = p("pi * sin(a) + max(b, b, c.d) + true");
    let refs: Vec<String> = e.references().into_iter().collect();
    assert_eq!(refs, ["a", "b", "c.d"]);
    let mut seen = Vec::new();
    e.visit_references(&mut |path: &Path| seen.push(path.span()));
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[0], Span::new(9, 10));
}

#[test]
fn errors_render_with_caret() {
    let src = "d + 10 mm + 45 deg";
    let err = eval_str(
        src,
        &gustave_expr::FnResolver(|_: &str| Some(gustave_units::Quantity::mm(1.0))),
    )
    .expect_err("dimension mismatch");
    let rendered = err.render(src);
    assert!(rendered.contains("incompatible dimensions"), "{rendered}");
    assert!(
        rendered.ends_with(&format!("  | {}", "^".repeat(src.len()))),
        "{rendered}"
    );

    let src = "1 + * 2";
    let err = parse(src).expect_err("syntax");
    assert_eq!(err.span, Span::new(4, 5));
    assert!(err.render(src).ends_with("  |     ^"));
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

fn arb_name() -> impl Strategy<Value = String> {
    "[a-zA-Z_][a-zA-Z0-9_]{0,6}".prop_filter("not reserved", |s| {
        !gustave_expr::is_reserved(s) && Function::from_name(s).is_none()
    })
}

fn arb_leaf() -> impl Strategy<Value = Expr> {
    let span = Span::default();
    prop_oneof![
        (0.0..1e6f64).prop_map(move |value| Expr::Number {
            value,
            unit: None,
            span
        }),
        (
            0u32..1000,
            prop::sample::select(vec![
                "mm", "in", "°", "deg", "N*m", "N/mm^2", "m/s^2", "%", "mm^-1"
            ])
        )
            .prop_map(move |(v, u)| Expr::Number {
                value: f64::from(v) / 8.0,
                unit: Some(UnitLiteral::parse(u).expect("valid unit")),
                span,
            }),
        prop::collection::vec(arb_name(), 1..3)
            .prop_map(|segs| { Expr::Ref(Path::parse(&segs.join(".")).expect("valid path")) }),
        prop::sample::select(vec![Constant::Pi, Constant::True, Constant::False])
            .prop_map(move |constant| Expr::Constant { constant, span }),
    ]
}

fn arb_expr() -> impl Strategy<Value = Expr> {
    let span = Span::default();
    arb_leaf().prop_recursive(6, 64, 4, move |inner| {
        let ops = vec![
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Pow,
            BinaryOp::Lt,
            BinaryOp::Le,
            BinaryOp::Gt,
            BinaryOp::Ge,
            BinaryOp::Eq,
            BinaryOp::Ne,
            BinaryOp::And,
            BinaryOp::Or,
        ];
        prop_oneof![
            (
                prop::sample::select(vec![UnaryOp::Neg, UnaryOp::Not]),
                inner.clone()
            )
                .prop_map(move |(op, e)| Expr::Unary {
                    op,
                    operand: Box::new(e),
                    span
                }),
            (prop::sample::select(ops), inner.clone(), inner.clone()).prop_map(
                move |(op, l, r)| Expr::Binary {
                    op,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                    span
                }
            ),
            (inner.clone(), inner.clone(), inner.clone()).prop_map(move |(c, t, o)| {
                Expr::Ternary {
                    cond: Box::new(c),
                    then: Box::new(t),
                    otherwise: Box::new(o),
                    span,
                }
            }),
            (
                prop::sample::select(Function::ALL.to_vec()),
                prop::collection::vec(inner, 1..4)
            )
                .prop_filter_map("arity", move |(function, args)| {
                    function.accepts(args.len()).then_some(Expr::Call {
                        function,
                        args,
                        span,
                    })
                }),
        ]
    })
}

fn arb_token() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "1", "2.5", ".5", "1e3", "mm", "in", "deg", "°", "%", "N", "*", "/", "^", "+", "-", "(",
        ")", ",", ".", "?", ":", "<", "<=", "==", "!=", "!", "&&", "||", "and", "or", "not", "pi",
        "true", "sin", "max", "round", "if", "x", "a.b", " ", "²", "e", "s", "m",
    ])
    .prop_map(str::to_string)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Arbitrary strings never make the parser or evaluator panic.
    #[test]
    fn random_strings_never_panic(s in "\\PC{0,64}") {
        if let Ok(e) = parse(&s) {
            let _ = e.evaluate(&());
            let _ = e.to_string();
            let _ = e.references();
        }
    }

    /// Token soups (much more likely to be almost-valid) never panic, and whatever
    /// parses round-trips through the pretty-printer.
    #[test]
    fn token_soup_never_panics(tokens in prop::collection::vec(arb_token(), 0..24)) {
        let s = tokens.concat();
        if let Ok(e) = parse(&s) {
            let resolver = gustave_expr::FnResolver(|_: &str| Some(gustave_units::Quantity::mm(3.0)));
            let _ = e.evaluate(&resolver);
            let printed = e.to_string();
            let back = parse(&printed);
            prop_assert!(back.is_ok(), "`{}` printed as `{}`: {:?}", s, printed, back);
            prop_assert_eq!(back.ok(), Some(e));
        }
        let spaced = tokens.join(" ");
        if let Ok(e) = parse(&spaced) {
            let _ = e.evaluate(&());
            prop_assert_eq!(parse(&e.to_string()).ok(), Some(e));
        }
    }

    /// parse(print(e)) == e for arbitrary syntax trees.
    #[test]
    fn print_parse_roundtrip(e in arb_expr()) {
        let printed = e.to_string();
        let back = parse(&printed);
        prop_assert!(back.is_ok(), "`{}`: {:?}", printed, back);
        prop_assert_eq!(back.ok(), Some(e.clone()));
        // Evaluation of arbitrary trees never panics.
        let resolver = gustave_expr::FnResolver(|_: &str| Some(gustave_units::Quantity::mm(2.0)));
        let _ = e.evaluate(&resolver);
    }

    /// Integer arithmetic agrees with Rust.
    #[test]
    fn integer_arithmetic(a in -1000i32..1000, b in -1000i32..1000, c in 1i32..100) {
        let src = format!("{a} + {b} * {c} - ({a} - {b}) / {c}");
        let expected = f64::from(a) + f64::from(b) * f64::from(c)
            - (f64::from(a) - f64::from(b)) / f64::from(c);
        let got = eval_str(&src, &()).expect("valid").base_value();
        prop_assert!((got - expected).abs() <= 1e-9 * expected.abs().max(1.0));
    }
}

/// Revue doc 19, R-301 : virgule décimale et `;` entre les arguments.
#[test]
fn decimal_comma_and_semicolon_separator() {
    let mm = |s: &str| {
        eval_str(s, &())
            .unwrap_or_else(|e| panic!("`{s}`: {e}"))
            .value_in("mm")
            .expect("mm")
    };
    assert!((mm("12,5 mm") - 12.5).abs() < 1e-12);
    assert!((mm("25,4mm") - 25.4).abs() < 1e-12);
    assert!((mm("1,5 * 2 mm") - 3.0).abs() < 1e-12);
    assert!((mm("max(1 mm; 2,5 mm)") - 2.5).abs() < 1e-12);
    assert!((mm("max(1 mm, 2,5 mm)") - 2.5).abs() < 1e-12);
    assert!((mm("round(12,34 mm; 0,5 mm)") - 12.5).abs() < 1e-12);
    // Entre deux chiffres sans espace, la virgule est décimale : un seul argument.
    assert!(parse("atan2(1,2)").is_err());
    assert!(parse("atan2(1, 2)").is_ok());
    // Le texte réimprimé se relit à l'identique.
    assert_roundtrip("max(1,5; 2)");
    assert_eq!(p("max(1,5; 2)").to_string(), "max(1.5, 2)");
}
