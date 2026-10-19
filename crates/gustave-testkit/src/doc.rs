//! Document builders for tests: short, deterministic (stable identifiers, so outputs can be
//! snapshotted) and covering every property type.

use gustave_document::{DocError, Document, Metadata, Object, ObjectId, SCHEMA_VERSION, Value};
use gustave_units::Quantity;
use uuid::{Builder, Uuid};

/// Fixed timestamp of deterministic identifiers (2026-01-01T00:00:00Z, in ms).
const EPOCH_MS: u64 = 1_767_225_600_000;

/// Identifier generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdGen {
    /// Fresh UUID v7 (as in production).
    Random,
    /// Deterministic UUID v7: fixed timestamp, `seed` and a counter in the random bits.
    /// Identifiers sort in creation order.
    Seeded(u64),
}

impl IdGen {
    /// The `n`-th identifier of this generator.
    pub fn uuid(&self, n: u64) -> Uuid {
        match self {
            IdGen::Random => Uuid::now_v7(),
            IdGen::Seeded(seed) => {
                let mut bytes = [0u8; 10];
                bytes[..2].copy_from_slice(&(*seed as u16).to_be_bytes());
                bytes[2..].copy_from_slice(&n.to_be_bytes());
                Builder::from_unix_timestamp_millis(EPOCH_MS + (seed >> 16), &bytes).into_uuid()
            }
        }
    }
}

/// Fluent document builder.
///
/// ```
/// use gustave_document::Value;
/// use gustave_testkit::DocBuilder;
///
/// let b = DocBuilder::new("Bracket").param("width", "80 mm");
/// let width = b.id("width");
/// let doc = b
///     .object("design.box", "Box1", [("width", Value::Ref(width))])
///     .build();
/// assert_eq!(doc.len(), 2);
/// ```
#[derive(Debug, Clone)]
pub struct DocBuilder {
    meta: Metadata,
    objects: Vec<Object>,
    ids: IdGen,
    next: u64,
}

impl DocBuilder {
    /// Empty document with deterministic identifiers (seed `0`), units `mm` / `deg`.
    pub fn new(title: impl Into<String>) -> Self {
        let ids = IdGen::Seeded(0);
        Self {
            meta: Metadata {
                id: ids.uuid(u64::MAX),
                title: title.into(),
                schema_version: SCHEMA_VERSION,
                length_unit: "mm".into(),
                angle_unit: "deg".into(),
                rollback: None,
            },
            objects: Vec::new(),
            ids,
            next: 0,
        }
    }

    /// Uses another identifier generator (document id included).
    pub fn ids(mut self, ids: IdGen) -> Self {
        self.ids = ids;
        self.meta.id = ids.uuid(u64::MAX);
        self
    }

    /// Sets the display units.
    pub fn units(mut self, length: &str, angle: &str) -> Self {
        self.meta.length_unit = length.into();
        self.meta.angle_unit = angle.into();
        self
    }

    fn fresh_id(&mut self) -> ObjectId {
        let id = ObjectId(self.ids.uuid(self.next));
        self.next += 1;
        id
    }

    /// Adds a `core.parameter` whose value is the expression `expr`.
    pub fn param(self, name: &str, expr: &str) -> Self {
        self.object(
            "core.parameter",
            name,
            [("value", Value::Expr(expr.into()))],
        )
    }

    /// Adds an object with properties (in the given order).
    pub fn object<'k>(
        mut self,
        kind: &str,
        name: &str,
        props: impl IntoIterator<Item = (&'k str, Value)>,
    ) -> Self {
        let mut o = Object::new(kind, name);
        o.id = self.fresh_id();
        for (k, v) in props {
            o.props.insert(k.to_string(), v);
        }
        self.objects.push(o);
        self
    }

    /// Adds an object built by `f` (its identifier is replaced by a generated one).
    pub fn with_object(mut self, f: impl FnOnce(&DocBuilder) -> Object) -> Self {
        let mut o = f(&self);
        o.id = self.fresh_id();
        self.objects.push(o);
        self
    }

    /// Identifier of the object called `name`.
    ///
    /// # Panics
    /// If no such object was added (a bug in the test).
    #[track_caller]
    pub fn id(&self, name: &str) -> ObjectId {
        match self.objects.iter().find(|o| o.name == name) {
            Some(o) => o.id,
            None => panic!("DocBuilder: no object named `{name}`"),
        }
    }

    /// Builds the document (no undo history, objects in insertion order).
    pub fn try_build(self) -> Result<Document, DocError> {
        Document::from_parts(self.meta, self.objects)
    }

    /// Builds the document.
    ///
    /// # Panics
    /// If the document is invalid (duplicate names…).
    #[track_caller]
    pub fn build(self) -> Document {
        match self.try_build() {
            Ok(d) => d,
            Err(e) => panic!("DocBuilder: invalid document: {e}"),
        }
    }
}

/// Deterministic document using **every** property type (`Bool`, `Int`, `Real`, `Quantity`,
/// `Text`, `Expr`, `Ref`, `Refs`, `List`, `Json` — native and text forms), explicit
/// inputs, a suppressed object and non-ASCII text.
pub fn sample_document() -> Document {
    let b = DocBuilder::new("Support moteur")
        .param("width", "80 mm")
        .param("height", "width / 2 + 3 mm");
    let (w, h) = (b.id("width"), b.id("height"));
    let b = b.object(
        "design.box",
        "Box1",
        [
            ("width", Value::Ref(w)),
            ("height", Value::Quantity(Quantity::mm(12.5))),
            ("depth", Value::Expr("height * 2".into())),
            ("visible", Value::Bool(true)),
            ("count", Value::Int(3)),
            ("ratio", Value::Real(0.5)),
            ("note", Value::Text("é – ünïcode \"quoted\"".into())),
            ("both", Value::Refs(vec![w, h])),
            (
                "list",
                Value::List(vec![
                    Value::Int(1),
                    Value::Real(0.25),
                    Value::Text("x".into()),
                ]),
            ),
            (
                "data",
                Value::Json(serde_json::json!({"points": [[0, 0], [1, 2]], "closed": false})),
            ),
            ("nulls", Value::Json(serde_json::json!({"a": null}))),
        ],
    );
    let b = b.with_object(|b| {
        let mut o = Object::new("design.fillet", "Fillet1")
            .with("radius", Value::Quantity(Quantity::mm(2.0)))
            .with("target", Value::Ref(b.id("Box1")));
        o.inputs = vec![b.id("height")];
        o.suppressed = true;
        o
    });
    b.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_ids_are_stable_and_ordered() {
        let g = IdGen::Seeded(7);
        assert_eq!(g.uuid(3), g.uuid(3));
        assert!(g.uuid(3) < g.uuid(4));
        assert_eq!(g.uuid(0).get_version_num(), 7);
        assert_ne!(IdGen::Seeded(8).uuid(0), g.uuid(0));
    }

    #[test]
    fn sample_is_deterministic_and_complete() {
        let (a, b) = (sample_document(), sample_document());
        assert_eq!(a, b);
        let kinds: std::collections::BTreeSet<&str> = a
            .objects()
            .flat_map(|o| o.props.values().map(Value::type_name))
            .collect();
        for k in [
            "bool", "int", "real", "quantity", "text", "expr", "ref", "refs", "list", "json",
        ] {
            assert!(kinds.contains(k), "missing {k}");
        }
    }

    #[test]
    fn duplicate_names_are_reported() {
        let r = DocBuilder::new("x")
            .param("a", "1")
            .param("a", "2")
            .try_build();
        assert!(r.is_err());
    }
}
