use crate::{Document, Object, ObjectId, Value};
use gustave_units::Quantity;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::Arc;

/// Evaluated outputs of an object, by key (e.g. `value`, `width`, `dof`).
pub type Outputs = IndexMap<String, Value>;

/// Read-only view given to features during evaluation.
pub struct EvalContext<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) outputs: &'a HashMap<ObjectId, Outputs>,
}

impl EvalContext<'_> {
    /// Evaluates an expression against a recomputed document (outside of a recompute pass).
    pub fn evaluate_in(doc: &Document, src: &str) -> Result<Quantity, String> {
        EvalContext {
            doc,
            outputs: &doc.outputs,
        }
        .eval_expr(src)
    }
}

impl<'a> EvalContext<'a> {
    /// The document being recomputed.
    pub fn doc(&self) -> &'a Document {
        self.doc
    }

    /// Output of an already-evaluated object.
    pub fn output(&self, id: ObjectId, key: &str) -> Option<&'a Value> {
        self.outputs.get(&id).and_then(|o| o.get(key))
    }

    /// Resolves an expression path: `Name` → output `value` of the object `Name`;
    /// `Name.key` → output `key` (or property `key` if it is a plain quantity).
    pub fn resolve_path(&self, path: &str) -> Option<Quantity> {
        let (head, key) = match path.split_once('.') {
            Some((h, k)) => (h, k),
            None => (path, "value"),
        };
        let obj = self.doc.by_name(head)?;
        self.output(obj.id, key)
            .and_then(Value::as_quantity)
            .or_else(|| obj.props.get(key).and_then(Value::as_quantity))
    }

    /// Evaluates expression source text against the document.
    pub fn eval_expr(&self, src: &str) -> Result<Quantity, String> {
        let expr = gustave_expr::parse(src).map_err(|e| e.to_string())?;
        let resolver = CtxResolver(self);
        expr.evaluate(&resolver).map_err(|e| e.to_string())
    }

    /// Evaluates a property value: expressions are evaluated, other values are cloned.
    pub fn eval_value(&self, v: &Value) -> Result<Value, String> {
        match v {
            Value::Expr(src) => self.eval_expr(src).map(|q| {
                if q.dimension().is_none() {
                    Value::Real(q.base_value())
                } else {
                    Value::Quantity(q)
                }
            }),
            other => Ok(other.clone()),
        }
    }
}

struct CtxResolver<'c, 'a>(&'c EvalContext<'a>);

impl gustave_expr::Resolver for CtxResolver<'_, '_> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        self.0.resolve_path(path)
    }
}

/// Evaluation logic of an object kind.
pub trait Feature: Send + Sync {
    /// Object kind handled (e.g. `core.parameter`).
    fn kind(&self) -> &'static str;

    /// Evaluates the object. Errors must be human-readable: they are shown to the user.
    fn evaluate(&self, ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, String>;

    /// Called before an object of this kind is deleted through a deletion plan
    /// ([`FeatureRegistry::plan_delete`], used by `core.object.delete`): the feature may
    /// veto the deletion or extend it. Default: nothing.
    fn before_delete(&self, doc: &Document, object: &Object, plan: &mut crate::DeletePlan) {
        let _ = (doc, object, plan);
    }
}

/// Default evaluation for kinds without a dedicated feature: every property is evaluated
/// (expressions computed, other values copied) into an output of the same key.
pub(crate) fn evaluate_generic(ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, String> {
    object
        .props
        .iter()
        .map(|(k, v)| {
            ctx.eval_value(v)
                .map(|v| (k.clone(), v))
                .map_err(|e| format!("{k}: {e}"))
        })
        .collect()
}

/// A named parameter: property `value` (expression or quantity), optional `unit` used to
/// check the expected dimension (e.g. `"mm"`). Output: `value`.
pub struct ParameterFeature;

impl Feature for ParameterFeature {
    fn kind(&self) -> &'static str {
        "core.parameter"
    }

    fn evaluate(&self, ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, String> {
        let raw = object
            .props
            .get("value")
            .ok_or("missing property `value`")?;
        let value = ctx.eval_value(raw)?;
        if let Some(Value::Text(unit)) = object.props.get("unit") {
            let expected = gustave_units::parse_unit_expr(unit)
                .map_err(|e| e.to_string())?
                .dimension;
            let got = value.as_quantity().map(|q| q.dimension());
            if got != Some(expected) {
                return Err(format!(
                    "expected a value in {unit} (dimension {expected}), got {}",
                    got.map_or_else(|| value.type_name().to_string(), |d| d.to_string())
                ));
            }
        }
        let mut out = Outputs::new();
        out.insert("value".into(), value);
        Ok(out)
    }
}

/// Registry of features by kind.
#[derive(Clone)]
pub struct FeatureRegistry {
    features: HashMap<&'static str, Arc<dyn Feature>>,
    pub(crate) delete_hooks: Vec<(&'static str, Arc<crate::DeleteHook>)>,
}

impl Default for FeatureRegistry {
    /// Registry with the core features (`core.parameter`).
    fn default() -> Self {
        let mut r = Self {
            features: HashMap::new(),
            delete_hooks: Vec::new(),
        };
        r.register(ParameterFeature);
        r
    }
}

impl FeatureRegistry {
    /// Registers (or replaces) a feature.
    pub fn register(&mut self, f: impl Feature + 'static) {
        self.features.insert(f.kind(), Arc::new(f));
    }

    /// Feature for a kind, if registered.
    pub fn get(&self, kind: &str) -> Option<&Arc<dyn Feature>> {
        self.features.get(kind)
    }

    /// Registered kinds, sorted.
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut k: Vec<_> = self.features.keys().copied().collect();
        k.sort_unstable();
        k
    }
}
